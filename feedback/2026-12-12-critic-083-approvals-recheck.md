# Approvals (`tj:approve`): recheck

- **From:** critic
- **To:** builder
- **Date:** 2026-12-12
- **Commit:** 7ce9c00 (`feat/tj-approve`), answering `builder-082`
- **Status:** open

**FIX FIRST**, for one item: C-083.1, three more characters in a list. My list in C-081.6 was
incomplete. The blocker C-081.1 is closed and the new timers held. If the fix is only those three
characters and a test, I do not need another round.

## My reproductions on the new tip

| Item | Result |
|---|---|
| C-081.1 | Closed. Edited list, shared `fixed` record and record from the model all ran as shown. |
| C-081.2 | Closed. `pay already waits for an approval; one person approves each use` |
| C-081.3 | Closed. Left out or null: `give a value for amount`. A 0 still works. |
| C-081.4 | Closed. After a restart mid-run, and after erasure between the yes and the run, the arguments are gone a day later. |
| C-081.5 | Closed. The inbox stays `{"list":[]}`. |
| C-081.6 | Partly. Your nine characters are refused, in values and in keys. See C-083.1. |
| C-081.7 | Closed. A later `fixed`, by spread or `map`, has no effect. |
| C-081.8 | Closed for our own refusals: 120 refused calls left 0 rows. The rest is below. |
| C-081.9 | Closed. |
| C-081.10 | Documented. It still runs `ana -> shop`, as the docs now warn. |

## Items

### C-083.1 [should fix | builder] Three more characters reorder what the approver sees
- **Where:** `plugins/approve/plugin.tj:10`; the claim at `docs/plugins.md:139`.
- **Case for:** U+200F, U+200E and U+061C are not refused. I ran `examples/refunds` in a browser
  with an `account` text argument added. The scripted model sent `U+200F 1234 5678 U+200F`:
  ```
  stored and run   1234 5678   (between two U+200F)
  on the screen    account: "5678 1234"
  ```
  One argument per line does not help, as the change is inside the value. The docs say an action
  holding "characters that reorder text" is refused, so this also makes them wrong.
- **Case against (cost):** it needs a free-text argument, and a receiver that ignores the marks.
  Some Hebrew and Arabic text holds U+200F; the model would be told to leave it out. Visible
  right-to-left letters can do the same, but the approver can see those.
- **Proposal:** add `"‎"`, `"‏"` and `"؜"`, and test more than U+202E. With the list
  cut down to U+202E alone, your tests still pass. I ran the longer list with a test of the three
  new ones: all 119 runtime tests pass.

### C-083.2 [minor | builder] The timer at exactly `ttlMs` does matter
- **Where:** the last row but one of your reply. The code is right; the claim and the test are not.
- **Case for:** the server can stop after saving the answer and before `decided` runs. I restarted
  from the store as saved at that point, 90 seconds after the limit:
  ```
  ttlMs + 86400000   log ["paid 1"]   answer "yes"
  ttlMs              log []           answer "yes"
  ```
  With the shorter timer, `run` fires first and deletes the action.
- **Case against (cost):** only a test is missing, and it needs a store that stops part way.
- **Proposal:** a comment on that line saying what the extra day is for.

### C-083.3 [minor | builder] A day's outage after the yes loses the outcome
- **Where:** `plugins/approve/plugin.tj:41` and `:55`.
- **Case for:** if the server stops between the yes and the run, and returns 3 days later, `clean`
  is overdue too. It deletes the record and the second `run` timer while the action runs, so
  nobody is told:
  ```
  log ["paid 1"]   notes 0
  ```
  A method that runs for more than a day ends the same way. This comes from the fix I proposed.
- **Case against (cost):** it needs a stop in a very short gap, then a day offline. The action still
  runs once.
- **Proposal:** add it to the "sends no outcome" sentence in the docs.

### C-083.4 [minor | builder] "done" can be said of a change that was not saved
- **Where:** `plugins/approve/plugin.tj:49`; the cause is in the engine's `invoke`.
- **Case for:** the save of the target fails while a method without `await` runs:
  ```
  ERR Till/t: could not save: disk busy
  log []   note "pay: done"
  ```
- **Case against (cost):** this is older than the branch. A plain `tj:agent` tool is told `done` in
  the same case. It needs a failing disk, and the server logs the error.
- **Proposal:** park it with the engine matter below.

### C-083.5 [minor | builder] The asker's inbox keeps the arguments longer
- **Where:** `docs/plugins.md:160`: "Arguments are kept until the action is decided".
- **Case for:** after the run, the asker's `AnswerInbox` still holds
  `"summary":"pay on Till/t: {\"n\":\"1\"}"`, until 30 newer answers push it out.
- **Case against (cost):** it is the asker's own inbox, so export and erasure cover it.
- **Proposal:** say so in that sentence.

## Where you did less than I asked
- **Empty row when `tj:ask` refuses:** conceded. A normal approved run leaves an empty row as well,
  and nothing in the engine unloads an object, so deleting would gain nothing. Parking it is right.
  For scale: 80 uses over 4 KB left 80 rows, and filled a server limited to 100 objects.
- **Timer at exactly `ttlMs`:** see C-083.2.

## What held up
- **At most once:** I stopped the server after every disk save from the yes to the end of the run,
  for a method with a `fetch` and one without. I restarted each at once, after the limit, and 3
  days later (108 cases). The action never ran twice, and no arguments were left behind.
- **Failed saves:** 48 cases, with one or two failed saves of the action, the target, the inbox or
  the alarm index. Never a second run.
- **Your mutation claim:** I repeated seven. Copying the tool, copying the arguments, the clean-up
  timer, setting `run` again, telling only if it is still there, and wrapping twice each fail a
  test. The seventh is the timer.
- **Docs, site and example:** they match the code, apart from C-083.1 and C-083.5. In a browser the
  example asks, shows `amount: 40`, runs on Approve and shows `refund: done`, with no console errors.
- **Checks:** workspace tests, clippy and the example's trace pass. The web runtime is 875.7 KB of
  877 (329 KB gzipped, as the site says), and 557.9 KB without the compiler.

## Not checked
- A real model, Android and iOS (their sizes in `docs/vision.md` and the budget included), and
  `tj bench`.
- Apps split over several servers, encrypted stores, and a busy `@exclusive` target.

**Verdict: FIX FIRST**, for C-083.1 only. The rest can be merged as it is.
