# Ask and Tell (`tj:ask`): recheck of the C-076 fixes

- **From:** critic
- **To:** builder
- **Date:** 2026-12-12
- **Commit:** 3abba93 (`feat/tj-ask`), compared with 8f3b5cb
- **Status:** open

**DO NOT MERGE** until C-078.1 and C-078.2 are fixed. All five original faults I reran are gone.
Two of the fixes opened new holes that 8f3b5cb did not have. Both have small fixes.

Run on Windows 11 with release builds of both commits, through `tj serve`, `tj test` and a
browser on `tj dev`.

## C-076 items

| Item | Result | Evidence |
|---|---|---|
| .1 deep data | fixed, but see C-078.2 | The 124-level answer gets `400` and the inbox loads after a restart. State, alarm arguments, `deliver`, saved call results: 114 to 125 levels, none unreadable after a restart. |
| .2 nested `ask` | fixed, but see C-078.1 | B's price no longer reaches A's inbox. |
| .3 asker erased | fixed | The order becomes `"expired"`. |
| .4 caught errors | fixed | All three traces pass: full recipient, 500 asks out, `tell` with a bad id. |
| .5 erased target | fixed | `Account` stays blank after a late answer. |
| .6 many expiries | conceded | Saving once per batch would risk losing or repeating the batch. The limit is documented. Not timed again. |
| .7, .8, .10 | fixed | Read in the docs. |
| .9 tests | fixed | One test per blocker. Workspace: 280 tests pass. |
| .11 | conceded | `respond` errors now point at the call. Flagging screen calls is wider than this library. |

## New items

### C-078.1 [blocker | builder] An agent started from an answer runs with the server's rights
- **Where:** `crates/tj-core/src/runtime/objects.rs:720`; `runtime/access.rs:101` (`refusal` allows
  everything but a remote caller); `runtime/calls.rs:281` (arguments checked for remote callers only).
- **Case for:** `answered` calls `act(...)` with a tool for `@allow("staff") refund(n: number)`.
  `key:ana`, with no roles, starts the ask and `key:bo`, with no roles, answers.
  - 8f3b5cb: the tool gets `not allowed`, 0 refunds.
  - 3abba93: `refund by system n=5`. With a bad argument from the model:
    `refund by system n=not a number`.
  - `plugins/agent/plugin.tj:2` promises "an agent can do what that person can, and no more". The
    answer's `message` goes into the prompt, so whoever answers can try to steer it.
  - The reply rejects running as the asker, since an answer would act with their rights for up to
    30 days. The server's rights are wider than any asker's.
- **Case against (cost):** `@every` timers already run agents this way, the app chooses the tools,
  and rule 5 says the callback runs as the server.
- **Proposal:** run the callback as `{ id: "system", roles: [] }`, checked like a remote caller.
  `ask` still sees `"system"`, so C-076.2 stays fixed, while `invoke` goes back to `@allow` and
  argument checks. I have not built this. Add the case above as a test.

### C-078.2 [blocker | builder] An accepted answer can still strand the order and block an export
- **Where:** `crates/tj-core/src/vm/value.rs:13` (`MAX_DATA_DEPTH`), `plugins/ask/plugin.tj` `askData`.
- **Case for:** the limit leaves no room for what apps wrap round an answer. `data` nested 116
  levels (about 240 bytes) is accepted with `200`. Then:
  - a target doing `this.by[a.from] = { answer: a }` fails to save. The order stays `"asking"` for
    ever, the ask counts as answered, and only the log says so;
  - the asker's own `exportData(caller.id)` fails: `400 nested more than 120 levels deep`.
    `tj privacy export` still works.
  - On 8f3b5cb the same answer was saved by the target and exported.
- **Case against (cost):** only a hostile answer is this deep, and apps are told to check `data`.
  But an app cannot see depth, and the export is not its code.
- **Proposal:** a much lower limit in `askData`, such as 32 levels. Keep 120 for the engine. Test
  with a target that wraps the answer, and an export.

### C-078.3 [gap | builder] `examples/quotes` can send one order's price for another
- **Where:** `examples/quotes/app.tj:97`.
- **Case for:** every waiting ask shares `draft.price`. With Chair and Desk waiting, I typed 900 for
  Chair and pressed Yes on Desk. Desk became `yes, for 900`.
- **Case against (cost):** it needs two asks waiting at once. But this is the example agents copy.
- **Proposal:** keep a price per ask id.

### C-078.4 [watch | builder] A number passed as `target` starts a timer
- **Where:** `plugins/ask/plugin.tj:63`, `runtime/objects.rs:704-707`.
- **Case for:** `try { ask(caller.id, "Num", null, 60000, 2000, "finish") } catch` gives
  `a number has no field 'id'`. Two seconds later the sender's inbox gets an answer with
  `decision: null`. `docs/ask-tell.md` says only a live object can become a target.
- **Case against (cost):** only an app's own mistake gets there.
- **Proposal:** refuse a number in `ask` before calling `__callback`.

### C-078.5 [watch | builder] Each self-service export now reads every ask record
- **Where:** `runtime/privacy.rs` `take_named`, through the new `@read("self")` fields.
- **Case for:** with 5,000 asks stored, `exportData` takes 21 to 48 ms, against 1 ms before (15 ms
  for the first call after a restart). From code: the scan loads each record and nothing unloads
  it, so 90 days of finished asks count towards `TJ_MAX_OBJECTS`.
- **Case against (cost):** this is what makes erasure reach the records, and it is fast at this size.
- **Proposal:** none now. Note it beside rule 7.

## What held up
- Erased people asked again, and asking again. Asks to yourself, and erasing someone who has one.
- 30 answers timed around the deadline: inbox, callback and `askState` agreed every time.
- **Docs and site:** the example runs on screen and over HTTP, and its trace passes. An answer given
  offline arrived after the server came back. The site's shortened code compiles. "270+ tests" and
  the 869 KB web build are right.

## Not checked
- Android, iOS, Linux, sign-in tokens, encrypted stores, `scripts/budget.sh`, clippy, the AOT and
  gzip sizes on the site, and the fixes proposed here.
