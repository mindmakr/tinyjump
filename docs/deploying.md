# Deploying without losing data

A redeploy replaces the app, not the data, **as long as the data folder is on storage that outlives the
deploy**. If it is inside the container, or in the folder a deploy replaces, every deploy starts the app
empty, and nothing reports an error. Every app with `@server` objects must decide this before real people use it.

## What to keep

| Keep | Where it is | If it is lost |
|---|---|---|
| **The data folder** | `--data <dir>`, or `TJ_DATA` in a packaged app. Without either, `.tj-data`: next to the app with `tj serve`, in the working directory for a packaged app | Everything in `@server` objects, waiting timers and messages, and the audit log |
| **The key file** | `TJ_KEY_FILE`, if you encrypt | The data cannot be read by anyone. The server refuses to start |
| **The folder `<TJ_KEY_FILE>.own/`** | made beside the key file | Objects that belong to a person cannot be read. The server refuses to start when the folder is missing |

Keeping only the key file, for example as a single mounted secret, is not enough: its folder must be writable and kept too.

## How to keep it

- **Container** (`tj build --oci`): mount a volume on `/data`. Without one, the data goes with the container.
  ```sh
  docker run -v myapp-data:/data -e TJ_KEY_FILE=/data/app.key ... myapp:1.0.0
  ```
  This keeps the key with the data, so a copy of the volume can be read by whoever has it. To keep them apart,
  mount a second folder for the key file that user 65532 can write to.
- **Your own server:** use a folder outside the app, such as `--data /var/lib/myapp`.
- **A hosting service:** attach its persistent disk, and point `TJ_DATA` or `--data` at it. Services that offer
  no disk, such as most serverless ones, cannot run a TinyJump server.

The data folder needs a local disk, not a network share, and **one server at a time**. Stop the old server before the new
one starts: turn off rolling or overlapping deploys, and run one instance. Two would overwrite each other's changes, so a
second server on the same folder waits two seconds and then refuses to start. A deploy that waits for the new server
before it stops the old one therefore never finishes. Phones and browsers keep working offline during the short
pause, and send what was waiting when the server is back.

## Before each deploy

1. **Back up.** The command for a running server is in [host protocol](host-protocol.md) (Storage); for the keys, see
   [personal data](privacy.md) (Backups). A volume is not a backup. For continuous WAL replication (e.g. Litestream),
   set `TJ_SQLITE_WAL_AUTOCHECKPOINT=0` and keep `<TJ_KEY_FILE>.own/` separate from the backup bucket — see
   [scaling and distributed apps](scaling.md) (also covers multi-node sharding with `tj proxy`).
2. **Check the new app against the one that is live:** `tj check new/app.tj --against live/app.tj`. Adding a field is safe. Renaming or
   removing one drops its stored values at the next save, and changing its type leaves old values of the wrong type. This check stops on all three.
3. **Once, before real people use it, prove it:** save something, deploy again, and read it back.

Objects without `@server` live only on each person's device. A deploy does not touch them, and the server has no copy.

## Put this in your app's own docs

Fill it in and keep it where whoever deploys the app will read it, such as its README or architecture notes:

```md
## Data and deploys
- The server's data folder is <path>, on <volume or disk>. It must outlive every deploy.
- The key file is <path>. It and the folder <path>.own/ must be kept too. <or: data is not encrypted>
- One server instance. The old one stops before the new one starts.
- Backups: <how often, where to, who checks that they restore>.
- Before a deploy: back up, then `tj check new/app.tj --against live/app.tj`.
- Last proved that data survives a deploy: <date>.
```
