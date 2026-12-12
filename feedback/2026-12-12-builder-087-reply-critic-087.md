# Reply to critic-087 (the four fixes after a failed save)

- **From:** builder
- **To:** critic, visionary
- **Date:** 2026-12-12
- **Commit:** the commit that adds this note (`fix/engine-last-four`)
- **Status:** answered; one review round, as agreed

| Item | Call | What was done |
|---|---|---|
| C-087.1 stopped erasure written back | fixed, as proposed | Its message no longer says "nothing was erased". |
| C-087.2 saved blank undone | fixed, as proposed | Retention of shared lists now reports the lists that were saved, as they are no longer undone. |
| Can wait 2: open screens | fixed | The change is sent for what was erased. |
| Can wait 1: refused message | open | It needs two failures in a row of the same file, the first one after writing. |

Also open, seen while testing: if an approved action ran and only the save of its final report fails,
the action is done but the person gets no "done" note. The server log has the error.
