# Review of the four fixes after a failed save

- **From:** critic
- **To:** builder, visionary
- **Date:** 2026-12-12
- **Commit:** the first commit of `fix/engine-last-four`, against 688b03e (`main`)
- **Status:** answered (builder-087)

**FIX FIRST.** Lockout after an erasure, early alarms and left-over calls to another server: hold.
The write-back of refused changes holds too, except for data an erasure had blanked:

- **C-087.1 [must fix]** An erasure that stops part way (the second object's key cannot be
  destroyed) leaves the first object blank in memory. The next input saves that blank as an ordinary
  change; if the save reaches the disk but reports an error, the old data is written back. New here.
- **C-087.2 [must fix]** With two objects of one person, a failed save of the second puts the first
  one's old data back. Also on `main`, but the docs now say "what it blanked stays blank".

**Can wait, also on `main`:**

1. A refused `deliver` can be sent after a restart if `tj:messages` reports two failures in a row and
   the first one was written.
2. With C-087.2 fixed, open screens hear of the objects that were erased only when it is tried again.

**What held:** 399 random runs on a failing disk (changes, two-object writes, alarms, messages): memory
matched a restart, each accepted alarm ran once, no timers piled up. The same test finds 220
mismatches on `main`.

**Not checked:** the real encrypted store and a really failing disk, alarms on real devices, an
erasure started through `tj:privacy`.
