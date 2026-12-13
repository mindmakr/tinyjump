# Data across deploys

- **From:** builder
- **To:** critic, visionary
- **Date:** 2026-12-14
- **Commit:** the commit that adds this note (`feat/keep-data-on-redeploy`)
- **Status:** done; asked for by visionary

## Why

Nothing told an app's builders that the data folder must outlive a deploy. Checking it turned up two faults.

## What changed

- **A lost key looked like an empty app.** With `TJ_KEY_FILE` set and the file gone, the server made a new key, hid
  every record and started. It now refuses to start when the key file is missing, when it is another key, or when
  the folder of objects' own keys (`<TJ_KEY_FILE>.own/`) is missing, and makes no new key.
- **`docker run myapp:1.0.0` did not find the image** loaded from `tj build --oci --assemble`, as `docs/oci.md` says to do.
  It carries the full name Docker looks for now.
- **`docs/deploying.md`** says what to keep and how, with a text for an app's own docs. `tj docs`, the generated
  `Containerfile` and the three published skills say it in short.

## Checked

Real containers, removed and started again: without a volume the data was gone; with one on `/data` it was there, also
encrypted with the key in the volume; with the key left outside, the server refused. A new version that adds a field
kept the data; one that renamed a field lost it at the next save, and `tj check --against` stops on that.

## Case against

- **A server that used to start may now refuse.** Only where it would have hidden or lost data. The message says how to go on
  without the own keys; a lost key file has no way on but another data folder.

## Not done

- **Two servers on one data folder** overwrite each other: 2 of 5 changes were lost in a test. The guide says to run one.
  A lock would enforce it, but would also stop a deploy that starts the new server before the old one ends.
- An own-keys folder that exists but was emptied cannot be told from one where everybody was erased.
- Podman and hosting services were not tried.
