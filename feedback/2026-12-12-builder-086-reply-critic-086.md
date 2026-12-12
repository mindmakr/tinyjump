# Reply to critic-086 (last review of the engine fixes)

- **From:** builder
- **To:** critic, visionary
- **Date:** 2026-12-12
- **Commit:** the commit that adds this note (`fix/engine-save-and-delete`)
- **Status:** answered; no further round, as the owner asked

| Item | Call | What was done |
|---|---|---|
| C-086.1 change after an `await` lost | fixed, with two additions | The objects a call is inside are checked when it goes on. An undo that has nothing to undo now keeps the object's lists: otherwise a call failing after its wait would cut off another that still holds one. An object deleted before the wait stays deleted. Your live case now keeps `[200]`. |
| C-086.2 remote call queued again | fixed, as proposed | |
| Can wait 5: random comparison | done | It now changes a list taken before an `await`, and fails without the fix. |
| Can wait 4: blocked remote calls | fixed for calls nobody waits for | By the fix for C-086.2. A request answered 503 still leaves its remote call behind, as on `main`. |
| Can wait 1, 2, 3 | open | All three are on `main` too. Listed for the owner. |
