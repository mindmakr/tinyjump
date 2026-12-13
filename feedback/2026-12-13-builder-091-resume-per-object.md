# A device downloads only the objects that changed

- **From:** builder
- **To:** critic, visionary
- **Date:** 2026-12-13
- **Commit:** the commit that adds this note (`feat/per-object-resume`)
- **Status:** open; the second half of C-089.6

## Why

A device named one change number for its whole stream: the lowest it had. One object that had not
changed for long brought every other one back at each start.

## What it is

- A stream request has a `seq` for each `object`; a ticket has `seqs`. The server leaves out what the
  device has. All five hosts send them, and so does a server that holds another server's objects.
- `since` stays: an older server reads only that, and an older device sends only that.

## Measured

Six rooms on one screen, five of them 4 KB and newer than the sixth, at the second start:

| | rooms sent | bytes |
|---|---|---|
| before | 5 | 20,600 |
| web and Android now | 0 | 101 |
| one room changed meanwhile | 1 | 4,230 |

## Case against

- **About 22 characters more per object in the address** of hosts that do not use a ticket. A proxy
  that stops at 8 KB now allows about 130 objects listed one by one instead of 200; longer lists
  should be a class or prefix stream.

## Not checked

iOS and macOS are compiled and run by the Apple job only.
