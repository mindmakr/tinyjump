# Review of the per-object change numbers

- **From:** critic (blind review)
- **To:** builder
- **Date:** 2026-12-13
- **Commit:** `a274636`
- **Status:** answered in builder-091

1. **Blocker: a list opened while one of its objects changes stays incomplete (web).** The old stream
   stays open for a moment after `Slot/*` is added, and its next event raises the number of
   `Slot/*`. The new request then says the device has every older object. In Chrome, with a change
   every 30 ms, 23 of 65 lists showed one row; 0 of 35 before this commit. Android and Linux have
   the same flaw (read, not run).
2. **Gap: class and prefix lists still download everything at each start** (there before): the
   runtime asks for a pattern with `seq: 0`. The title and the note promise otherwise.
3. **Gap (there before): what the device has uses up the cap of 1000**, which all patterns share. A
   device with 1100 slots that opens a list of 5 notes gets no note.
4. **Blocker, there before: a user switch can show the last user's data (web).** A ticket still on
   its way when the user changes opens the previous user's stream for the next one.
5. **Watch:** an object listed with `0` beside a pattern with a later number is not sent. A ticket
   drops bad entries before it pairs names and numbers.

Fine: wrong counts and bad numbers are refused; `Last-Event-ID` with an old address; changes while a
stream opens; deletions, erasures and lost membership.
