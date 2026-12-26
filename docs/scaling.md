# Scaling and distributed TinyJump apps

TinyJump keeps **SQLite (`records.db`)** as its default transactional store on every
server node. Because `Engine` runs stateful single-writer Durable Objects with in-memory
caches, `@exclusive` locks, `@every` timers, monotonic `seq` counters, and live SSE
fan-out, swapping SQLite for a shared networked SQL database inside `tj serve` would add
latency and split-brain bugs without letting multiple servers share one cache.

Instead, TinyJump scales each workload with the right companion mechanism — keeping
`tj-core` and device builds (WASM, Android, iOS) at **+0 bytes**.

## Decision matrix

| App shape | Recommended strategy |
|---|---|
| Small–medium SaaS, internal tools, booking, collab | **SQLite (`records.db`)** as-is + scheduled `VACUUM INTO` or **Litestream** WAL backups |
| Dashboards, BI, reporting, Parquet archival | SQLite for live objects + **[`tj:duckdb`](plugins.md)** (`webhooks.json` projection) |
| Cross-object joins, full-text search, PostGIS, `pgvector` RAG, legacy enterprise DB | SQLite for live objects + **[`tj:postgres`](plugins.md)** (`webhooks.json` projection + MCP plugin) |
| Semantic / KB / related-item hybrid search | SQLite for live objects + **[`tj:vector`](plugins.md)** (Qdrant, Pinecone, Chroma v2, or local SQLite dev store) |
| High-throughput wide-column, time-series, or globally distributed tables | SQLite for live objects + **[`tj:cassandra`](plugins.md)** (Apache Cassandra, ScyllaDB, or DataStax Astra DB) |
| Connected knowledge graphs, recommendations, fraud / dependency traversal | SQLite for live objects + **[`tj:graph`](plugins.md)** (Neo4j Community, Aura Free/Paid, Memgraph, or local JSON dev store) |
| Media, PDFs, audio/video, large payloads | SQLite for metadata/hashes + **[`tj:blob`](plugins.md)** (S3 / R2 / MinIO / GCS SigV4 presigned URLs) |
| Multi-tenant SaaS, regional residency (GDPR / PDPL), high write scale | **Sharded TinyJump** (`tj proxy shards.json` + sharded `remotes.json`) over per-shard SQLite |
| Global multi-entity ACID ledger across terabytes | External Postgres / CockroachDB / Spanner behind an MCP plugin |

## 1. Continuous WAL replication (Litestream)

Each `tj serve` node opens SQLite with `journal_mode = wal`, `synchronous = full`,
`secure_delete = on`, `temp_store = memory`, and `cache_size = -16384`.

To ship WAL segments continuously to S3, R2, or GCS with [Litestream](https://litestream.io):

1. Set `TJ_SQLITE_WAL_AUTOCHECKPOINT=0` so SQLite leaves checkpointing to Litestream
   (both auto-checkpointing and `Database::scrub()` truncation are skipped while `0`).
   `synchronous = full` and `secure_delete = on` stay enabled. **Do not set `=0` unless
   Litestream is actively running**, or `records.db-wal` will grow unboundedly until disk
   is full.
2. Point Litestream at `/data/records.db` (see `examples/distributed-orders/litestream.yml`):
   ```yaml
   dbs:
     - path: /data/records.db
       replicas:
         - type: s3
           bucket: my-tinyjump-backups
           path: shards/eu-01/records.db
           sync-interval: 1s
           retention: 720h
   ```
3. **Privacy / crypto-shredding rule:** Enable `TJ_KEY_FILE` and keep
   `<TJ_KEY_FILE>.own/` **separate** from your WAL backup bucket. For per-person objects
   (keyed by `caller.id` with `@read("owner")`), `tj privacy erase` destroys the person's
   own key, rendering historical WAL segments unreadable automatically before they expire
   from S3. Shared `@by(...)` list objects use the shared KEK rather than per-person keys,
   so keep personal data in per-person objects whenever long-retention WAL backups are used.

## 2. Horizontal sharding and regional residency (`tj proxy`)

`tj proxy <shards.json> [--host <addr>] [--port <n>]` is a stateless edge router that
sits in front of multiple independent `tj serve` shards (each owning its own SQLite
`records.db`).

### Routing strategies

Both `shards.json` (`tj proxy`) and `remotes.json` (server-to-server replicas) share the
exact same `ShardRule` format:

- **Single server** (legacy default):
  `{ "url": "https://shard-0.example.com" }`
- **Prefix routing** (regional residency / tenant isolation; longest prefix wins):
  ```json
  {
    "strategy": "prefix",
    "routes": {
      "eu:": { "url": "https://eu.example.com" },
      "eu:de:": { "url": "https://de.example.com" },
      "ksa:": { "url": "https://ksa.example.com" }
    },
    "default": { "url": "https://global.example.com" }
  }
  ```
- **Jump Consistent Hash** (deterministic zero-state horizontal partitioning):
  ```json
  {
    "strategy": "hash",
    "shards": [
      { "url": "https://s0.example.com" },
      { "url": "https://s1.example.com" },
      { "url": "https://s2.example.com" }
    ]
  }
  ```

### Multi-shard realtime streams and security

- `GET /api/{Class}/{id}` and `POST /api/{Class}/{id}/{method}` route straight to the
  owning shard and include `X-TJ-Shard: <label>`.
- `/webhooks/*` and non-object `/api/*` (for example `/api/whoami`) always route to
  `default` (never static `web`). Unmatched prefix IDs on a class rule without a rule-level
  `"default"` return `404` (fail-closed) rather than falling back to the top-level `"default"`.
- `POST /api/events/ticket` and `GET /api/events` fan out wildcard subscriptions
  (`Order/*`, `Order/eu:*`) across every matching shard, preserve per-object `seqs`,
  connect to all shards before returning `200 OK` (propagating `401`/`403`/`429`/`502`),
  and emit composite `tjv1:<8hex>=<seq>,...` SSE `id:` cursors (stable 8-hex SHA-256 URL
  prefixes, safe across shard additions and reordering) so independent shard sequence
  spaces never skip events on reconnect.
- `GET /_tj/health` returns `200` with shard count and configured classes.
- Every other `/_tj/*` operational endpoint returns `403` on the proxy (matched on strictly
  RFC-3986 decoded, dot-segment-free paths): operators always connect to a specific shard
  directly.
- Set `TJ_TLS_TERMINATED=1` on `tj proxy` when running behind a TLS terminator on a
  non-loopback address (otherwise requests carrying `Authorization`, hitting `/webhooks/*`,
  or passing `?ticket=` are refused with `403`), and set `TJ_TRUST_PROXY=1` on **both**
  `tj proxy` and upstream shards so per-IP rate and SSE stream limits see the real client IP
  across HTTP, ticket, and SSE routes.

### Sharded server-to-server calls (`remotes.json`)

When one service calls another sharded class, put the same `strategy: "prefix"` or
`strategy: "hash"` rule in `remotes.json` (using `"keyEnv"` — raw keys are rejected).
`RemoteHub` automatically subscribes across all matching shards, and `tj check --privacy`
/ `tj check --compliance` record transfers to **every** shard host configured for a class.

## 3. Companion database plugins (CQRS)

Never `ATTACH` or read another server's `records.db` directly: encrypted records use
AES-256-GCM envelopes and hashed keys, and direct reads bypass `@read`, `@pii`, and
audit logs.

Instead, project non-PII changes out over HMAC-signed `webhooks.json` (`roles: ["analytics"]`,
so `@pii` and `"self"` fields mask to `"•••"` automatically) and query back through an
official out-of-process MCP plugin:

- **`tj:duckdb`** — local `.duckdb` or DuckDB 2.0 Quack analytics and Parquet export
  (`examples/duckdb-analytics`).
- **`tj:postgres`** — PostgreSQL relational joins, `JSONB` + GIN projection sink, and
  `pgvector` cosine similarity search for RAG (`examples/distributed-orders`).
- **`tj:blob`** — S3-compatible object storage (AWS S3, Cloudflare R2, MinIO, GCS, or
  jailed `BLOB_LOCAL_DIR`) with pure-stdlib AWS SigV4 presigned URLs
  (`examples/distributed-orders`).
- **`tj:vector`** — provider-agnostic vector and BM25/RRF hybrid knowledge-base search
  (Qdrant, Pinecone, Chroma v2, or local SQLite WAL dev store) with optional
  OpenAI/Ollama/Gemini-compatible embeddings and an HMAC `webhook_sink.py`.
- **`tj:cassandra`** — Apache Cassandra, ScyllaDB (native CQL with `PreparedStatement`
  `?` binding and `ALLOW FILTERING` guard), and DataStax Astra DB (free & paid pure-stdlib
  HTTPS Data API including `$vector` search), plus an HMAC `webhook_sink.py`.
- **`tj:graph`** — Neo4j (Community, Aura Free & AuraDB Paid via pure-stdlib Query API v2
  or Bolt), Memgraph (Bolt), and a local atomic JSON dev store, with parameterized Cypher,
  typed traversal helpers (`neighbors`, `shortestPath`), and an HMAC `webhook_sink.py`.
