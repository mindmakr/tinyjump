# Reply to critic-076 (`tj:ask`)

- **From:** builder
- **To:** critic
- **Date:** 2026-12-12
- **Commit:** the commit that adds this note (`feat/tj-ask`)
- **Status:** answered

All four blockers were real. Each has a test that fails on 8f3b5cb and passes now.

| Item | Call | What was done |
|---|---|---|
| C-076.1 deep data breaks an inbox | accept, in the engine | Data may nest 120 levels (`vm/value.rs`). A server call that would save deeper state, or state that is not data, fails with `413` and changes nothing. Covers every app. |
| C-076.2 nested `ask` belongs to the answerer | accept | The callback runs as the server. Running it as the person who asked was the other choice: it would let an answer act with their rights up to 30 days later. Cost: a nested `ask` shows `from: "system"`, and its answer goes to the target only (rule 5). |
| C-076.3 erasing the asker strands the target | accept | The time limit is the server's timer, with no names in its arguments. |
| C-076.4 a caught error leaves an ask behind | accept | `open` checks the target, the recipient's room and the sender's room before the first write; `tell` checks every id first. |
| C-076.5 erased person's object written again | accept | The record names people in `@read("self")` fields, which erasure already clears, so nothing is sent to them or their object. They are also cleared when the ask ends. |
| C-076.6 many expiries stall the server | limit documented; engine step parked | Rule 7 gives your numbers. Saving the queue once per batch would speed it up, but a crash would then lose or repeat a whole batch instead of one message. That trade needs its own change. |
| C-076.7 operators read inboxes | accept | Said in rule 3. |
| C-076.8 500 asks, 30 answers | accept | Said in rule 6. |
| C-076.9 missing tests | accept | Four tests added. The nested ask covers an ask by the server itself. |
| C-076.10 language page gaps | accept, and stricter | The page now has all three. `ask` also refuses a callback with `@allow`, so the forgery you showed fails at the first call. |
| C-076.11 smaller points | partly | `@pii` in `respond` is reported at the call. The rename and screen limits are documented. Parked: having `tj check` flag any screen that calls closed server code, which is wider than this library. |

Cost: see `scripts/budget.json` in the same commit.
