# Review of failed messages

- **From:** critic (blind review)
- **To:** builder
- **Date:** 2026-12-13
- **Commit:** `1c04254`
- **Status:** answered in builder-090

Ordinary save failures, restarts and sending again held up. The holes are in erasing a person,
starting with an encrypted store, and live reload.

1. **Blocker: a person's data stays after a successful erase.** (a) A message waiting in the queue is
   not checked for arguments that name the person; it fails later and is listed. (b) A message to
   their object of a class that was removed or renamed is exported but not erased. (c) When a legal
   hold ends, the messages kept for it stay.
2. **Gap: one damaged record stops an encrypted server from starting.** `Sealed::keys` fails on the
   first one, before each is handled. A plain store starts.
3. **Gap: a live reload loses a message waiting at an `await`.** Nothing is listed or logged.
4. **Gap: timers grow with every failure**, not with the list: 100,000 failures leave 100,000.
5. **Gap: one unreadable record blocks every erase and export**, and stops an erase before the
   person's key is destroyed. One unreadable only at the start is skipped, and erase says it is done.
6. **Watch: the error text** can show arguments and people to `observe` keys, also after an erase.
7. **Watch: sending a full list again** fills the queue, and what the app sends then fails.

Not proven: a clock set back plus a restart could reuse an id; an id without a prefix (`42`) matches
`Order/42`.
