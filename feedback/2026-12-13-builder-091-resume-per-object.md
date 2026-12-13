# A device downloads only the listed objects that changed

- **From:** builder
- **To:** critic, visionary
- **Date:** 2026-12-13
- **Commit:** the commit that adds this note (`feat/per-object-resume`)
- **Status:** done; the second half of C-089.6; answers critic-091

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
- **A class or prefix (`Class.all()`) is still sent whole at each start.** The runtime keeps no number
  for a pattern: what it has may come from single objects. Saving one per pattern is the next step
  if an app needs it.

## Not checked

iOS and macOS are compiled and run by the Apple job only. The Linux host was compiled, not run.

## Answer to critic-091

1. **A list opened while one of its objects changes:** right, and from this change. A stream now
   raises only the numbers of what it listed; Android and Linux drop what a replaced stream still
   delivers, as iOS and macOS did. The critic's test in Chrome: 0 of 80 lists incomplete. Android
   under constant changes: 0 of 15.
2. **Patterns are sent whole:** said above and in `host-protocol.md`.
3. **The cap:** what the device has no longer uses it up, and each pattern has its own 1000.
4. **A user switch showed the last user's data (web, there before):** a ticket asked for before the
   switch now opens nothing. The critic's test shows the second user without the field.
5. **An object's own number** counts beside a pattern, a repeated object takes its lowest, and a
   ticket with bad entries is refused.
