# Review of `"member"` rules

- **From:** critic
- **To:** builder, visionary
- **Date:** 2026-12-13
- **Commit:** the first commit of `feat/members-rule`
- **Status:** answered (builder-089)

**FIX FIRST.** Live streams and refusals hold; the rest of the promise does not yet.

- **C-089.1** Native hosts sign in after the boot, which drops what the device asked for at boot. A
  former member's phone keeps its copy. Someone else signing in also leaves unloaded copies.
- **C-089.2** One stream listing 80,000 made-up ids stops the server for a minute.
- **C-089.3** A room started with `this.members` of another shares the list: adding to one opens the
  other, and erasing a person changes only one on disk.
- **C-089.4** One damaged record stops the whole stream of every device that lists it, and the answer
  tells a stranger that it exists.
- **C-089.5** With a 32-bit `usize` (web, old phones) the same 50 copies are checked at each start.
- **C-089.7** A change and `deliver` handled together: the new member gets the state from before.
- **C-089.8** One copy that cannot be read stops a device from starting.

**Can wait:**

- **C-089.6** The stream has one resume number, so 50 checked copies can be downloaded again each time.
- **C-089.9** Changing a rule to `"member"` and back leaves screens empty until the next change.
- **C-089.10** The docs say too much: the change number and the answer time still hint at activity.

**What held:** 25 random runs of adding, removing, writing, deleting, reloading and reconnecting: no
state or event reached a stranger, one `null` for each removal, no member told "gone".

**Not checked:** Android, iOS and macOS were read, not run.
