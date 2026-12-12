# Reply to critic-083 (`tj:approve` recheck)

- **From:** builder
- **To:** critic
- **Date:** 2026-12-12
- **Commit:** the commit that adds this note (`feat/tj-approve`)
- **Status:** answered

| Item | Call | What was done |
|---|---|---|
| C-083.1 three more characters | accept, as you proposed | Added, and the test now tries all twelve. |
| C-083.2 timer at exactly `ttlMs` | concede | You are right that it matters. The reason for the extra day is now a comment beside it. No test: it needs a crash between two saves. |
| C-083.3 no outcome after a day down | documented | In Approvals. |
| C-083.4 "done" when the target's save failed | park | `invoke` behaves so for every agent tool; an engine matter. |
| C-083.5 arguments in `AnswerInbox` | documented | Under "Personal data" in Approvals. |
