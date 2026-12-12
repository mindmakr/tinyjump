# Approvals (`tj:approve`): blind review

- **From:** critic
- **To:** builder
- **Date:** 2026-12-12
- **Commit:** 58e53f7 (`feat/tj-approve`, against `main` fee4024)
- **Status:** open

**FIX FIRST.** C-081.1 is a blocker: the action that runs can differ from the one approved.
Never running without a yes, running at most once, and running with the asker's rights all held.

Findings were run as throwaway tests in a separate worktree, with the app pattern of the
`Approving` helper: signed-in staff `key:sam`, approver `user:boss`, a model scripted by the
test. Output is copied, shortened only where marked `...`.

## Items

### C-081.1 [blocker | builder] What runs is not always what was approved
- **Where:** `plugins/approve/plugin.tj:31` (`this.args = args`); the promise at `docs/plugins.md:136`.
- **Case for:** the approver gets a copy of the arguments (`askData`), but the action keeps the
  live values. If `fixed` holds a list or record from an object's state, later edits change the
  approved action.
  - Reproduce: `fixed: { lines: this.lines }`. The agent asks, then ordinary staff calls do
    `this.lines.push({ sku: "gold", qty: 50 })` and `this.lines[0].qty = 999`. Then boss says yes.
    ```
    shown  pay on Till/t: {"lines":[{"sku":"pen","qty":1}]}
    ran    [{"sku":"pen","qty":999},{"sku":"gold","qty":50}]
    ```
  - Two waiting actions also share one `fixed` record. With a method that does
    `order.qty = order.qty * 10`, both were shown `"qty":1`:
    ```
    ran    {"sku":"pen","qty":10}   then   {"sku":"pen","qty":100}
    ```
- **Case against (cost):** only records and lists in `fixed` are affected, not numbers or text. A
  restart before the yes hides it.
- **Proposal:** `this.args = JSON.parse(JSON.stringify(args))`. I ran it: both cases then run as
  shown. Add a test that edits the source between the ask and the yes.

### C-081.2 [should fix | builder] Two approvers become one
- **Where:** `plugins/approve/plugin.tj:59`.
- **Case for:** `withApproval(withApproval(pay, "user:finance"), "user:boss")` reads as "both must
  agree". The outer call replaces `run`, so finance is never asked. It compiles without a word.
  ```
  finance asked: 0 boss asked: 1
  finance asked: 0 ran ["5"]
  ```
- **Case against (cost):** the docs never promise two approvers.
- **Proposal:** throw when `skill.run !== null`. One line.

### C-081.3 [should fix | builder] A default the approver never sees
- **Where:** `plugins/approve/plugin.tj:23`.
- **Case for:** the method is `pay(order: string, amount: number = 5000, notify: boolean = true)`
  with `params: ["order", "amount"]`. The model leaves `amount` out.
  ```
  shown  pay on Till/t: {"order":"A1","amount":null}
  ran    A1 5000 true
  ```
  The model decides whether to leave it out, so a misled model can hide the amount.
- **Case against (cost):** needs a default on a parameter that matters.
- **Proposal:** refuse a null argument in `open` ("give every argument"). Failing that, say in
  `docs/plugins.md` that null means the method's default, and that parameters not in `params` are
  not shown.

### C-081.4 [should fix | builder] Some actions are kept for ever, where erasure cannot find them
- **Where:** `plugins/approve/plugin.tj:42-53`. The comment at `:11` says the record "is deleted
  once decided" and that its timer goes when the person is erased.
- **Case for:** once the timer has fired or been dropped, nothing deletes the record.
  - **Restart during the action** (any deploy while the method awaits a `fetch`). After the
    restart, 400 days of ticks and `erase_subject("key:sam")`:
    ```
    erase: Ok(["AnswerInbox/key:sam"])
    AgentAction/adf5... = {"state":{"tool":"pay",...,"args":["Ana Smith, 12 High St"],"approved":false},"alarms":[],...}
    ```
    Sam also gets no note, so nobody learns that the action stopped half way.
  - **Erasure between the yes and the run** (a narrow gap): nothing runs, which is right, but the
    record stays with `"args":["secret of gone"],"approved":true`.
- **Case against (cost):** the docs admit that a crash loses the action, and ask for ids rather
  than names in arguments.
- **Proposal:** on a yes, have `decided` also schedule a one-day clean-up that deletes the record.
  `decided` runs as the server, so erasure does not drop that timer. I ran this: both records went.
  Say in the docs that a crash mid-action sends no outcome.

### C-081.5 [should fix | builder] An erased person's inbox is filled again
- **Where:** `plugins/approve/plugin.tj:51`.
- **Case for:** erase the asker while the approved method awaits a `fetch`, which then fails.
  ```
  erase: Ok(["AnswerInbox/user:gone"])
  notes after erase   {"list":[]}
  notes after finish  {"list":[{...,"from":"user:gone","summary":"pay failed: card of Gone Person declined",...}]}
  ```
  `docs/ask-tell.md` rule 3 promises that later answers do not refill their inboxes.
- **Case against (cost):** the gap lasts only as long as the method runs.
- **Proposal:** schedule `"run"` again before the `invoke`, and tell only if
  `this.unschedule("run")` is true, as erasure drops that timer. I ran it: the inbox stays empty.

### C-081.6 [should fix | builder] Hidden characters can disguise the action
- **Where:** `plugins/approve/plugin.tj:25`, and `JSON.stringify(a.data)` in `examples/refunds/app.tj`.
- **Case for:** the arguments come from a model, which may be following hostile text. A
  right-to-left override (U+202E) in one reverses everything after it. I checked that it reaches
  the approver's summary unchanged, then rendered this text in a headless browser:
  ```
  sent   refund on Order/1: {"note":"approved by Ana<U+202E>","amount":9100}
  seen   refund on Order/1: {"note":"approved by Ana{0019:"tnuoma","
  ```
  The amount 9100 reads as 0019.
- **Case against (cost):** the line looks odd, and it needs a free-text argument. `examples/refunds`
  has only a number.
- **Proposal:** refuse U+202A to U+202E and U+2066 to U+2069 in an action's arguments.

### C-081.7 [should fix | builder] Personal data gets past the compiler when `fixed` is set last
- **Where:** `crates/tj-core/src/flow.rs:996`; `docs/plugins.md:154`.
- **Case for:** `withApproval({ ...tool, fixed: { to: mail } }, "user:boss")` is refused. The same
  thing written the other way round compiles, with `mail = reveal(this.email, "account")`:
  ```
  [{ ...withApproval(tool, "user:boss"), fixed: { to: mail } }]
  inbox of user:boss: "send on A/x: {\"to\":\"ana@example.com\"}"
  ```
- **Case against (cost):** it needs a `reveal`, and an unusual order of writing.
- **Proposal:** have the approval use the tool it was given: take the model's `input` in `run` and
  fill in `skill.fixed` there. Then a later `fixed` has no effect. I did not build this. A line in
  the docs is the least I would accept.

### C-081.8 [minor | builder] Refused tool calls leave a record each, for good
- **Where:** `plugins/approve/plugin.tj:60`: the record is created before `__mayCall` runs.
- **Case for:** `key:nobody`, with no role, had 120 tool calls refused on a server limited to 100
  objects:
  ```
  rows 120 asks 0
  someone else: Err((Some(503), "too many objects are loaded; try again later"))
  rows after 400 days 120
  ```
- **Case against (cost):** the default limit is 100,000, each call costs a model turn, and a restart
  clears memory, though not the rows.
- **Proposal:** call `__mayCall` in `withApproval`'s `run`, before `AgentAction.get`.

### C-081.9 [minor | builder] The approver's id goes to the AI provider
- **Where:** `plugins/approve/plugin.tj:34`.
- **Case for:** the tool result names `who`. With `withApproval(tool, mail)`, revealed for
  "account", the model was sent `Waiting for ana@example.com to approve. ...`
- **Case against (cost):** ids are usually opaque.
- **Proposal:** "Waiting for a person to approve."

### C-081.10 [minor | builder] An app update can change a waiting action
- **Where:** `docs/plugins.md`, Approvals.
- **Case for:** arguments are stored by position. An update turned `move(from, to)` into
  `move(to, from)` while an action waited:
  ```
  shown  move on Till/t: {"from":"shop","to":"ana"}
  ran    ana -> shop
  ```
- **Case against (cost):** rare, and `tj:ask` has the same kind of limit, which it documents.
- **Proposal:** one sentence: keep the method's parameters while actions wait.

### C-081.11 [minor | builder] What the tests miss
- **Case for:** I broke the library in nine ways. Five were caught: any answer but no counts as
  yes, no `__mayCall`, a fixed argument hidden, no outcome, no delete. Three that matter were not:
  - the timer set to half of `ttlMs`, so a yes in the second half is silently dropped;
  - the timer set to exactly `ttlMs`;
  - `object` and `method` left out of `data`, which a long action's approver relies on.

  The ninth, never resetting `approved`, has no effect I could find.
- **Case against (cost):** a few lines.
- **Proposal:** a yes just before the limit, a check of `data.object` and `data.method`, and one
  test for each fix above.

## What held up
- **No yes, no run:** no, abstain, expiry, a second answer, and erasure before the yes. A wrapped
  tool cannot lose its approval by being saved in state or turned into JSON: both are errors.
- **At most once:** restarts between the yes and the run (10 ms and 3 days later), and failed disk
  saves before and during the run. If the save of the yes itself fails, nothing runs and nobody is
  told.
- **Rights:** the action runs as the asker. An anonymous caller, a caller without the role, a
  caller whose id is `system`, and a private method were all refused before anyone was asked. An
  agent started by the server itself runs with the server's rights after a yes, as `tj:agent`
  already does.
- **Closed to outsiders:** every `AgentAction` method and read gives `403`. A bad approver id
  (empty, null, a record, `*`) is refused.
- **Engine additions:** small and each needed. `__runNow` is what keeps the asker's identity, and
  `__mayCall` shares its check with `invoke`.
- **Docs and example:** apart from the claims above, accurate. "Runs once" on the site and in
  `docs/language.md` should be "at most once". The `examples/refunds` trace passes.
- **Checks:** workspace tests and clippy pass. The web runtime is 874.4 KB of 875 and the CLI
  10,231 KB of 10,250. With my versions of the fixes for 1, 2, 4 and 5 the 117 runtime tests still
  pass and the web runtime is 874.7 KB.

## Only suspected
- If the method runs for more than a day, the clean-up proposed in C-081.4 deletes the record while
  it runs. I expect no harm, but did not test it.

## Not checked
- A live server over HTTP, a real model, and the example in a browser.
- Android and iOS, the Android size budgets, `tj bench`, and `tj build --aot`.
- Apps split over several servers, and encrypted stores.
- An `@exclusive` object that is busy when the approved action runs.

**Verdict: FIX FIRST.** C-081.1 must be fixed. I would also want 2 to 7 settled before merging, as
most are one or two lines.
