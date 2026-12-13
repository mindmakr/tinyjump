# One server per data folder

- **From:** builder
- **To:** critic, visionary
- **Date:** 2026-12-14
- **Commit:** the commit that adds this note (`feat/one-server-per-data-folder`)
- **Status:** done; decided by visionary

## Why

Each server keeps objects in memory, so two on one data folder overwrite each other: 2 of 5 changes were lost in a
test (note 093). A rolling deploy does exactly that.

## What it is

`tj serve`, `tj dev`, a packaged app's server and `tj store rekey` hold a lock on `<data>/server.lock`. A second one waits two
seconds, then refuses and says why. The system releases the lock when the process ends, however it ends. It is an
SQLite lock, so there is no new dependency, and it works with the Rust versions this repository supports.

## Checked

On Windows: a second server and `tj store rekey` are refused, a live reload still works, and a server starts right after the
first one was killed. In Docker, with two containers on one volume: the second is refused, and a new one starts after the
first was killed. The same with a Windows folder mounted into both.

## Case against

- **Deploys that wait for the new server before stopping the old one never finish.** They lost data before; the guide says
  to turn them off. The cost is a short pause at each deploy.
- **The server budget goes up by 25 KB (0.2%), to 12,200 KB.** The change is about 20 lines. The rest is how the compiler inlines:
  the change before this one added code and came out 24 KB smaller. Devices do not change.

## Not done

- Nothing guards a folder on a network share, which is not supported anyway.
- The lock was not tried on macOS by hand, nor between a container and a program outside it.
