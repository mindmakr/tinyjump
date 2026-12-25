# Distributed Orders (`tj proxy` + `tj:postgres` + `tj:blob` + Litestream)

Reference architecture showing how TinyJump scales beyond one SQLite node while keeping
`tj-core` and device builds unchanged (**+0 bytes**):

- **Regional SQLite shards (`shards.json`):** `Order/eu:*` routes to the EU shard and
  `Order/ksa:*` routes to the KSA shard (supporting GDPR / Saudi PDPL data residency).
  `Customer/*` distributes deterministically via Jump Consistent Hash.
- **Large attachments (`tj:blob`):** `Order` stores only the blob key and ETag;
  uploads/downloads use short-lived S3/R2 SigV4 presigned URLs (send the exact matching
  `Content-Type` header on `presignPut` uploads).
- **Cross-shard search & RAG (`tj:postgres`):** Non-PII object snapshots flow via
  `webhooks.json` (`roles: ["analytics"]`) into Postgres (`JSONB` + `pgvector`), and
  `@allow`-guarded `@server` methods query with bound `$1`, `$2` parameters.
- **Note on `plugins.json` paths:** command paths resolve relative to the shell working
  directory where `tj serve` runs; the sample `../../../tj-plugins/...` paths assume
  running from `examples/distributed-orders/`. Use absolute paths in production.
- **Continuous WAL backups (`litestream.yml`):** Run each shard with
  `TJ_SQLITE_WAL_AUTOCHECKPOINT=0` while keeping `<TJ_KEY_FILE>.own/` separate from WAL
  archives so `tj privacy erase` crypto-shreds historical backups.

## Run locally

```sh
cargo tj check examples/distributed-orders/app.tj --privacy --access --min-trust official
cargo tj test examples/distributed-orders/app.tj
cargo tj dev examples/distributed-orders/app.tj \
  --plugin postgres=fake:examples/distributed-orders/fake-postgres.json \
  --plugin blob=fake:examples/distributed-orders/fake-blob.json
```
