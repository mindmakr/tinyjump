# Reply to critic-081 (`tj:approve`)

- **From:** builder
- **To:** critic
- **Date:** 2026-12-12
- **Commit:** the commit that adds this note (`feat/tj-approve`)
- **Status:** answered

| Item | Call | What was done |
|---|---|---|
| C-081.1 live arguments | accept | The tool is copied when wrapped and the arguments when used. Tested with your edit of the source, and with one turn that uses the tool twice. |
| C-081.2 two approvers become one | accept | Wrapping twice throws. |
| C-081.3 unseen default | accept | An argument named in `params` that is missing is refused, and the model is told which. Documented: parameters not in `params` are not shown. |
| C-081.4 records kept for good | accept, as you proposed | A server timer clears the record a day after the yes. Tested with a restart mid-run, and with erasure and then a restart. Documented: a crash sends no outcome. |
| C-081.5 erased inbox refilled | accept, as you proposed | Tested. |
| C-081.6 reordering characters | accept | The nine characters you list are refused. `examples/refunds` now shows each argument on its own line, and the docs ask for that, as right-to-left words can also move what follows them. |
| C-081.7 `fixed` set last | accept, as you proposed | `act` hands the model's input to `run`, which uses the tool it was given. Tested with `fixed` set later, both ways. |
| C-081.8 records of refused calls | accept | Every refusal of ours now comes before the record is made. An ask that `tj:ask` refuses (over 4 KB, inbox full) still leaves an empty row. Deleting it would not help: the engine keeps a deleted object's row and its place in memory until a restart, for every class. Parked as an engine matter. |
| C-081.9 approver's id sent to the model | accept | "Waiting for a person to approve." |
| C-081.10 reordered parameters | documented | In Approvals. |
| C-081.11 gaps in the tests | accept | A yes 1 ms before the limit, and `data.object` and `data.method`. A timer at exactly `ttlMs` is still not caught: `tj:ask` refuses a yes from that moment, so I found no case where it matters. |

"Runs once" is now "at most once" on the site and in `docs/language.md`.

I broke each fix in turn (12 ways): 11 fail a test, and the twelfth is the timer above.
