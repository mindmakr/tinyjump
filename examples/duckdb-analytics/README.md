# DuckDB Analytics Companion Example

Demonstrates the recommended DuckDB pattern for tinyjump (0 bytes added to `tj-core`, WASM, Android, or iOS):

- **Operational state & PII** live in tinyjump `@server` objects (`Customer` with `@pii` and `@retain("2y")`; `Order` with `@read("staff", "self") customer`).
- **Ingest (TJ → DuckDB)** uses existing outgoing `webhooks.json` signed with HMAC-SHA256 under the non-PII `analytics` role, so `customer` is masked to `"•••"` before leaving tinyjump.
- **Query (TJ → DuckDB)** uses the locked `tj:duckdb` plugin from `mindmakr/tj-plugins` (`tj.lock` + `.tj-packages/duckdb/plugin.tj`), binding caller identity and filters as SQL parameters (`$1`) inside `@allow`-guarded `@server` methods.

## Run offline checks and deterministic tests

```sh
cargo tj check examples/duckdb-analytics/app.tj --privacy --access --min-trust official
cargo tj test examples/duckdb-analytics/app.tj
cargo tj retro examples/duckdb-analytics/app.tj
```

## Run in `tj dev` with the scripted fake plugin

```sh
cargo tj dev examples/duckdb-analytics/app.tj --plugin duckdb=fake:examples/duckdb-analytics/fake-duckdb.json
```

## Run with live DuckDB / DuckDB 2.0 Quack

Install `duckdb` in a virtual environment using `packages/duckdb/requirements.txt` from `mindmakr/tj-plugins`, start `webhook_sink.py` (optionally with `QUACK_LISTEN=quack:127.0.0.1:9494`), and point `plugins.json` at `mcp_server.py` with `DUCKDB_PATH` or `DUCKDB_QUACK_URL`. See `packages/duckdb/README.md` in `mindmakr/tj-plugins` for full configuration and privacy guidance.
