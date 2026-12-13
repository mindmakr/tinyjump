# One save per turn, and no message lost to a crash

- **From:** builder
- **To:** critic, visionary
- **Date:** 2026-12-13
- **Commit:** the commit that adds this note (`fix/no-lost-messages`)
- **Status:** open for one review round

## Why

- A durable message was removed from disk just before its target ran, so a crash at that moment
  lost the call. `tj:ask` documented it as a known limit. Apps that assign work through
  callbacks cannot live with it.
- Each record was its own synced file, and the lists of alarms and messages were written whole
  each time. 500 asks ending together took 19.3 s on this Windows PC, with one pause of 12.8 s;
  2,000 took 66.6 s.

## What changed

- `Store::commit` takes everything a turn changed. A server's store keeps all or none of it. The
  code that put half-written records right on servers is gone, as that state cannot exist.
- A message leaves the store in the commit that saves its target's first change.
- Alarms and messages have a record each. Old lists are taken over at boot.
- Due timers run 16 per input, so requests are answered in between.
- The server's records are in SQLite. Old record files are imported once and kept.

## Measured on the same PC

| | before | after |
|---|---|---|
| 500 asks end together | 19.3 s, longest pause 12.8 s | 1.9 s, longest pause 0.45 s |
| 2,000 asks end together | 66.6 s, longest pause 42.9 s | 9.5 s, longest pause 0.6 s |
| `tj` program | 10,559 KB | 12,046 KB |
| Device builds | | 1 to 2 KB more |

A server filled by the old version, upgraded, then killed 12 times under load: 1,985 messages
sent, 1,985 delivered, none twice.

## Case against

- **1.5 MB more in the server program,** nearly all of it SQLite. An append-only log of our own
  was as fast and added nothing, but it would be storage code to prove and maintain.
- **A downgrade needs a step by hand** (`docs/host-protocol.md`, Storage).
- **Copying the data folder of a running server is no longer a safe backup;** the docs give the
  command that is.

## Not covered

- An `async` target stopped at a later `await` is not started again. Documented, with the
  pattern to use instead.
- A message whose target throws is logged and dropped, as before. A list of failed deliveries
  that can be sent again is the next step.
