# Ask and Tell (`tj:ask`): blind review

- **From:** critic
- **To:** builder
- **Date:** 2026-12-12
- **Commit:** 8f3b5cb (`feat/tj-ask`, against `origin/main` 4fa1047)
- **Status:** open

**DO NOT MERGE** until C-076.1 to C-076.4 are fixed. The closed methods, the time limit, the
answer-or-expiry race and the `@pii` check held up. The four blockers are one answer that
breaks the sender's inbox for good, answers sent to the wrong person, askers who never get a
result, and "failed" asks that still happen.

Everything was run on Windows 11 with a release build, through `tj serve` with API keys or
`tj test` traces, unless an item says "from code". `Order.request` below is the example in
`docs/ask-tell.md`.

## Items

### C-076.1 [blocker | builder] One answer can break the sender's inbox for good
- **Where:** `plugins/ask/plugin.tj:45` (`askData`), reached from `respond` at `:99`.
- **Case for:** `askData` limits bytes, not depth. Stored state is read back with a JSON depth
  limit of 128, and the inbox adds 5 levels.
  - Reproduce: `key:sam` asks `key:supA` and `key:ana`. `supA` answers `respond(id, "no", "", D)`,
    where `D` is 124 nested arrays (about 250 bytes). The reply is `200`. Restart the server.
  - `GET AnswerInbox/key:sam`: `503 ... unreadable stored state: recursion limit exceeded`.
  - Sam's next `ask`: `500`, same message. Ana's answer to Sam's other ask: `500`, same message.
  - 123 levels survive, 124 to 126 do not, and HTTP refuses 127. A deep `data` in a `tell`
    breaks `NoteInbox` the same way.
  - From code: the callback's copy sits in `tj:messages` until it is delivered. A crash at that
    moment would leave a queue that boot refuses to load (`runtime/objects.rs:1434`).
- **Case against (cost):** the engine has this fault without `tj:ask`: a plain
  `put(v: any) { this.v = v }` breaks its own object the same way. But there a caller breaks
  only what the app lets them write. `respond` is open by default and writes to someone else's
  object.
- **Proposal:** best in the engine: refuse call arguments nested deeper than, say, 64. That is
  one check and covers every app. Otherwise refuse depth in `askData`. Test with a restart.

### C-076.2 [blocker | builder] An `ask` made inside the callback belongs to whoever answered
- **Where:** `crates/tj-core/src/runtime/objects.rs`, `callback` (`who = running_caller`);
  `plugins/ask/plugin.tj:64-66`; `docs/ask-tell.md:93`.
- **Case for:** "the first supplier said no, ask the next" is the obvious use. The callback
  runs as the first supplier, so the second ask is theirs.
  - Reproduce: in `answered`, when `a.decision === "no"`, call `ask(next, ...)`. Staff `key:sam`
    starts it, `key:supA` declines, `key:supB` answers yes with `{ price: 4200 }`.
  - B's inbox shows `"from": "key:supA"`.
  - `AnswerInbox/key:supA`, which A can read, holds `"from": "key:supB", "message": "our price",
    "data": {"price": 4200}`. Sam's inbox never gets B's answer.
  - A competitor reads the quote, and the app's code looks correct.
- **Case against (cost):** rule 5 says the callback runs as the person who answered. It says
  nothing about a nested `ask`, and `docs/language.md` does not mention it at all. `deliver`
  keeps the caller on purpose.
- **Proposal:** run the callback as the server (`system`), or as the person who asked.
  `a.from` already names who answered. A doc warning alone leaves the unsafe way as the default.

### C-076.3 [blocker | builder] Erasing the person who asked leaves the target waiting for ever
- **Where:** `plugins/ask/plugin.tj:63`; `runtime/privacy.rs` `drop_alarms_of`;
  `docs/ask-tell.md:8` and `:85`.
- **Case for:** the expiry timer belongs to the sender, so erasing them deletes it.
  - Reproduce (trace): `user:sam` calls `Order/o3.request("user:bo", 60000)`, erase `user:sam`,
    advance 70 s, then 25 hours.
  - `Order/o3` is still `"asking"`. Expected `"expired"`.
  - Staff leave and get erased, and the business's orders stay stuck. "The sender always gets a
    result" is false for the object.
- **Case against (cost):** the comment at `:103` shows the dropped timer was known, but only the
  inbox clean-up was handled. A timer that survives keeps the erased person's id in its
  arguments for up to 30 days.
- **Proposal:** let the server own the timer, and leave the erased sender's id out of it.

### C-076.4 [blocker | builder] An ask that "failed" still happens when the app catches the error
- **Where:** `plugins/ask/plugin.tj:56-66`; the claim at `docs/ask-tell.md:103`.
- **Case for:** a turn is undone only when the error leaves the method. With `try { ask(...) }
  catch`, the natural way to skip a busy supplier, the writes made before the error stay.
  - Recipient full: `ask` throws "already has 30 asks waiting", the app catches it, and 60 s
    later `answered` runs with `"expired"` for an ask the app was told had failed.
  - Sender at 500: `ask` throws "You already have 500 asks waiting", but the question is in
    `AskInbox/user:bo`.
  - `tell(["user:a", ""], "Hi")`, caught: it throws, but `user:a` has the note.
- **Case against (cost):** this is how every caught error works in tinyjump, so the engine is
  consistent. Only the library's claim is wrong.
- **Proposal:** check both limits and the target before the first write in `open`. For `tell`,
  check the ids first, or say that a caught `tell` may have reached some people.

### C-076.5 [gap | builder] A person's own object is written again after they are erased
- **Where:** `plugins/ask/plugin.tj:60` (`this.target`) and the comment at `:48`.
- **Case for:** `Account/key:ana` asks with `this` as the target. `tj privacy erase key:ana`
  reports `AnswerInbox/key:ana` and `Account/key:ana` erased. Bo then answers.
  - `Account/key:ana` is `{"decision":"yes"}` again.
  - The stored `AskRecord` still holds `"target":"Account/key:ana"`, and stays 90 days. The
    comment says only the timer names people.
- **Case against (cost):** it is one id and an answer, and only when a person's object is the
  target.
- **Proposal:** clear `target` and `method` in `finish`, and skip the callback when the target
  belongs to an erased person.

### C-076.6 [watch | builder] Asks that expire together stall the server
- **Where:** `plugins/ask/plugin.tj:69-85`; `runtime/objects.rs:1292-1303` (the whole message
  queue is saved again for each callback) and `MAX_PENDING_MESSAGES` at `:21`.
- **Case for:** a timer asked N people with one deadline. Slowest `GET` while they expired:

  | Asks | Slowest `GET` |
  |---|---|
  | 500 | 16.9 s |
  | 1,000 | 27.0 s |
  | 2,000 | 38.4 s |

  - After downtime over the deadline, 2,000 asks kept the port closed for 81.7 s.
  - With 12,000, the port was still closed after 210 s. 2,870 callbacks were queued and none had
    run when my script gave up and stopped the server.
  - From code: past 10,000 queued messages the callback throws, `finish` catches it, and the
    answer reaches the target only as a log line. I did not reach that point.
- **Case against (cost):** disk saves are slow on Windows, and Linux will be faster. Any app with
  many alarms and `deliver` pays this too. All 500, 1,000 and 2,000 callbacks did arrive.
- **Proposal:** state a practical limit in the docs now. Deliver messages between alarms as a
  separate engine step.

### C-076.7 [gap | builder] "Only its owner reads an inbox" leaves out the tools
- **Where:** `docs/ask-tell.md:85`.
- **Case for:** an `--ops observe` key reads every message in `GET /_tj/inspect`, for example
  `"message": "our price", "data": {"price": 4200}`. That scope is meant for dashboards and
  critics.
- **Case against (cost):** by design, tools mask only `@pii`. Masking these lists would make the
  flow check treat every message as personal data.
- **Proposal:** one sentence in rule 3.

### C-076.8 [gap | builder] A sender may wait on 500 asks but keeps 30 answers
- **Where:** `plugins/ask/plugin.tj`, `AnswerInbox.add` and `expect`.
- **Case for:** 40 asks expired together and `AnswerInbox` kept 30. The first 10 vanished with no
  sign.
- **Case against (cost):** the 30 is documented, `askState` still answers, and the cap keeps the
  object under 256 KB.
- **Proposal:** say in `docs/language.md` that more than 30 asks at once need a target.

### C-076.9 [gap | builder] The tests miss what broke
- **Where:** `crates/tj-core/tests/runtime.rs`, the six new tests.
- **Case for:**
  - the erasure test erases a recipient whose sender has a target, and a sender without one,
    never a sender with one;
  - "nothing is changed" is tested only for errors nobody catches;
  - the size test fills lists by bytes and never loads them again;
  - no test asks from inside a callback, or from a timer.
- **Case against (cost):** about 60 lines of test.
- **Proposal:** add one test per blocker.

### C-076.10 [gap | builder] `docs/language.md` leaves out what an agent needs
- **Where:** `docs/language.md:275-293`.
- **Case for:** using that page alone I built a working app (ask, answer, tell and post, live in
  a browser). But the page does not say:
  - that the callback must have no `@allow`. With `@allow("anyone") answered(...)`, `tj check`
    says `ok`, and anyone can forge an answer;
  - who `caller` is in the callback;
  - what `askState` returns, though the example imports it.
- **Case against (cost):** two or three lines that every agent loads.
- **Proposal:** add those lines.

### C-076.11 [watch | builder] Smaller points
- `@pii` passed to `respond` is refused, but the error points at an empty line past the end of
  the file (`ui.tj:9:1` in an 8-line file) and says to mark the library's own `list`. Report it
  at the call, as for `ask`.
- `tell(...)` or `ask(...)` in a screen passes `tj check`. The server refuses it with `403`, seen
  only in the browser console.
- Renaming the callback while asks wait passes `tj check --against` as "compatible" and
  `tj reload`. The answer then reaches only the inbox and the log. One doc line is enough.

## What held up
- **Access:** other people's inboxes, `AskInbox/*`, streams, `AskRecord`, anonymous callers,
  odd-case and encoded ids, and every method but `respond`.
- **Races:** 30 asks answered from 20 ms before to 2 ms after the deadline, each with a yes then
  a no. Inbox, callback and `askState` always agreed, with never two answers.
- **Retries:** the same `Idempotency-Key` gave one ask and one answer. Changed arguments got `422`.
- **Personal data:** 16 ways round the check were refused: aliases, helpers, other objects,
  `deliver`, `schedule`, callbacks, revealed values, direct `NoteInbox.add`, and `respond` from
  server code and from a screen.
- **Also fine:** asks from `@every`, AOT builds across a restart, name collisions (clear errors),
  wrong argument types, large numbers, and the audit log (no ids or content).
- **Speed** (median, with disk saves): plain call 11 ms, `ask` 24 ms, answer with a full inbox
  19 ms, `tell` to 100 people 367 to 410 ms.
- `cargo test -p tj-core --test runtime`: 109 passed.

## Not checked
- Answering offline and syncing later, Android and iOS, Linux timings.
- Sign-in tokens (API keys only), an encrypted store, `tj mcp` itself (only the `inspect` call it
  uses), and outgoing webhooks.
- A crash between saving and delivering a callback.
- `scripts/budget.sh`, clippy, and the rest of the workspace tests.
