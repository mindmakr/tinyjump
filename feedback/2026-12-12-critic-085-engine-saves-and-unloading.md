# Failed saves, unloading idle objects, and deletes that leave no record

- **From:** critic
- **To:** builder
- **Date:** 2026-12-12
- **Commit:** 01ea535 (`fix/engine-save-and-delete`) against eee29f9 (`main`)
- **Status:** open

**FIX FIRST**, for C-085.1 and C-085.2. Both come from this branch, and both need only one fault: a
full disk. The design holds. With my trial fixes for .1, .2 and .3, a random comparison of a server
with a small limit against one without found no difference in 375,000 steps.

| Claim | Verdict |
|---|---|
| 1. `invoke` is told of a failed save | Holds. One more place reports success too early: C-085.8. |
| 2. Messages delivered again, never applied twice | Both halves fail: .2 (twice), .5 and .6 (never again), .7 (wrong order). |
| 3. Unloading cannot be observed | Not yet: .2 and .3. No panic, forked object or broken lock found. |
| 4. Deletes leave no record and break nothing | Not yet: .1 and .4. |

All output below is from tests I ran. "Limit 4" is `max_objects: 4`, with idle objects pushed out by
reading other ids.

## Blockers

### C-085.1 [blocker | builder] On a full disk, a refused delete destroys the object
- **Where:** `objects.rs:1337`, and the undo at `objects.rs:1400`.
- **Case for:** `remove` works on a full disk and `save` does not. The loop goes on after the first
  failed save, so the object is removed, and the undo then cannot write it back.
  `end() { this.ended = this.ended + 1; Job.get("a").done() }`, with `Job/a` holding 7:
  ```
  branch  end(): 503 "the change could not be saved; try again"
          same process: n = 7; record on disk: None
          after a restart: n = 0
  main    after a restart: n = 7
  ```
- **Case against (cost):** it needs a second object, or a `deliver`, in the same turn.
- **Proposal:** save the blank as before, and remove it only once the whole turn is saved. If that
  remove fails, the blank stays, as on `main`. I tried this: n = 7 after the restart.

### C-085.2 [blocker | builder] A change that was refused comes back after unloading, and a message is applied twice
- **Where:** `unload_idle` (`objects.rs:260`); the undo's `let _ =` (`objects.rs:1400`).
- **Case for:** after a failed save, memory can be right and the disk wrong. Until now memory won
  until a restart. Now an idle object is read back from the disk. It happens in two ways:
  - The disk has room for one more save, so the second object and the undo of the first both fail.
  - `FileStore::save` fails after the rename (`sync_dir`, on Unix), so the new record is in place.
  ```
  disk fills during the turn              no limit          limit 4
  call answered 503; n later              1                 2
  one message; list after recovery        ["warm","x"]      ["warm","x","x"]
  folder sync fails once
  one message; list after recovery        ["x"]             ["x","x"]
  ```
  On `main` no message was ever applied twice, as it was not sent again.
- **Case against (cost):** it needs a failing disk and a full server together.
- **Proposal:** a flag on `Instance`, set when a save or its undo fails and cleared by the next good
  save. `unload_idle` keeps flagged objects. I tried it: both columns match. A restart in that state
  can still show the change, as on `main`, and a message sent again would then be applied twice. Say
  so in the comment, or write flagged objects again before sending the message again.

## Should fix

### C-085.3 [gap | builder] Some values change when an object is unloaded
- **Where:** `unshared` (`objects.rs:173`), whose `_ => true` covers them; `Cargo.toml:18`.
- **Case for:** three kinds of value do not survive JSON. Before, only a restart showed it.
  ```
                                            no limit   limit 4
  low: number = 1 / 0; see(5)               5          500 "cannot compare number and null"
  this.buddy = Friend.get("f"); buddy.hi()  "hi"       500 "the record has no function 'hi'"
  total = 985.6906946328695; total === it   true       false
  ```
  The last is the JSON reader: 20,832 of 200,000 random fractions (10%) changed in the last digit.
- **Case against (cost):** an app that stores the first two is already broken by a restart.
- **Proposal:** in `unshared`, `Value::Num(n) => n.is_finite()` and `Value::Obj(_) => false`. Turn on
  `serde_json`'s `float_roundtrip` from the `server` feature only: in the web build it costs 17.5 KB
  (875.7 to 893.2, budget 877). With both, all three rows match and 0 of 200,000 change.

### C-085.4 [gap | builder] Reading a deleted object brings it back, timers included
- **Where:** `objects.rs:1336`. `instance()` gives an object without a record a clock.
- **Case for:** the blank is what told a deleted object from a new one. For a class without `@read`
  and with `@every("1s") beat()`, delete `Job/a`, restart, then only read `Job.get("a").n`:
  ```
  branch  Job.all() = ["a"]; five seconds later the record holds beats: 5
  main    Job.all() = [];    beats: 0
  ```
  I ran it with a restart; unloading takes the same path. The guide says `Class.all()` leaves a
  deleted object out until it is written to.
- **Case against (cost):** an id never used behaves this way on `main` too, and keeping blanks for
  random ids (`AgentAction`) fills the disk.
- **Proposal:** keep the blank for classes with an `@every` method, and say in `docs/language.md`
  that reading a deleted id can list it again. Test both.

### C-085.5 [gap | builder] A message to a busy `@exclusive` object, or an async method, is still lost
- **Where:** `objects.rs:863`; the promise at `docs/language.md:102`.
- **Case for:** the save fails once, then the disk recovers:
  ```
  target waits for its turn (@exclusive)   Ran Box/a.putTurn ok=false    got = []
  target saves after an await              Ran Box/a.putLater ok=false   got = []
  ```
  The first had not started, so running it again is safe. Answers from `tj:ask` travel the same way.
- **Case against (cost):** `main` loses them too. Running an async method again would repeat its
  `fetch`, so the second case is right to stop.
- **Proposal:** keep the message on its `Fiber` and not on the runtime, so it is there when the call
  starts. For the second case, add "before its first `await`" to the docs.

### C-085.6 [gap | builder] A message is dropped when its target cannot be read
- **Where:** `objects.rs:814`.
- **Case for:** one failed read, with the message in the stored queue at boot: `got = []`, and
  `tj:messages` is `[]`. `main` does the same, but unloading makes such reads common.
- **Case against (cost):** an unreadable record would be tried every second for as long as it exists.
- **Proposal:** for a failed read only (`Exc::busy`), send it again as for a failed save.

### C-085.7 [gap | builder] One failed save puts two messages in the wrong order
- **Where:** `push_back` in `flush_from` (`objects.rs:1390`).
- **Case for:** one method delivers "old", then "new", to the same object. One save fails once:
  ```
  branch  got = ["new","old"], last = "old"
  main    got = ["new"],       last = "new"
  ```
  With "set to this value" messages, the older value now wins for good.
- **Case against (cost):** the docs promise no order.
- **Proposal:** once a message to an object fails, put that object's later messages of the batch back
  too, without running them. If you would rather not, document that order is not kept.

## Found while looking, not from this branch

### C-085.8 [should fix | builder] An erasure is reported, and forgotten, before it is saved
- **Where:** `retain_check`, `privacy.rs:505-511`, for a loaded object. `main` does the same.
- **Case for:** the same fault as claim 1. A person's erasure waits for a legal hold. When the hold
  ends, the save fails for three hours, then works:
  ```
  Erased Invoice/user:ana (erase after hold) forget=true
  Invoice/user:ana: could not save: disk full
  four days after the disk recovered: email "ana@x.test", waiting {}
  ```
  The audit log says erased and forgets the person, the data stays, and nothing tries again.
- **Case against (cost):** only unencrypted stores keep readable data; the key is destroyed first.
- **Proposal:** in the loaded branch, `flush()` right after `reset` and return an error if it fails.

### C-085.9 [should fix | builder] Without `@retain`, a held erasure waits for a restart
- **Where:** `start_retention`, `privacy.rs:382`. `main` does the same.
- **Case for:** the sweep starts only at boot, and only if a class has `@retain` or an erasure is
  already waiting. With `@legalHold("1d")` alone, more than two days after the hold ended and with
  no failure, the email was still stored. `docs/privacy.md:101` says it is erased when the hold ends.
- **Case against (cost):** one hourly timer for apps that use `@legalHold`.
- **Proposal:** also start the sweep when any class has a hold.

## Minor

### C-085.10 [minor | builder] The tests would miss half of this breaking
- **Case for:** I removed these one at a time, and all 122 runtime tests still passed:
  - the `touched` check, and the one-second pause between looks;
  - the whole `privacy.rs` change;
  - saving the queue after a message is put back, so a restart would lose it;
  - the one-second wait before sending again;
  - `record.calls.is_empty()`. A class with `@allow` and no `@read` does not compile, so only
    trusted callers can reach this one.

  The handle check, the shared-list check and the `invoke` answer are covered.
- **Proposal:** test the queue across a restart, and an unloaded object's erasure in a class without
  `@read`. A short version of the random comparison would cover most of the rest.

### C-085.11 [minor | builder] Some objects are never idle, and some leave `Class.all()`
- **Case for:**
  - With `p: number[] = PRICES` (a module constant), or the same record kept in two fields, 16 of 20
    new ids got 503, as on `main`. With a plain list, 0 of 20 did.
  - An object that was only read and never saved is in `Class.all()` until it is unloaded (1, then 0).
- **Proposal:** name the first case in `docs/access-control.md`. The second needs nothing.

### C-085.12 [watch | builder] The limit no longer slows down filling the disk
- **Case for:** each made-up id that calls an `@allow("anyone")` method writes a record. `main`
  stopped at the limit until a restart; now nothing does. The docs speak only of memory.
- **Proposal:** one sentence in `docs/access-control.md`.

## What held

- **Random comparison:** objects with alarms, `@exclusive`, `fetch`, `invoke`, `deliver`, deletes,
  shared lists, repeated call ids and stream catch-up. 2,500 runs each, every output compared:
  ```
  branch, no disk failures                      374,642 steps  4,398 unloads   3 runs differ
  branch, disk fills part way, no call ids      372,028 steps  4,493 unloads  23 runs differ
  the same, with trial fixes for .1, .2, .3     375,000 steps  4,360 unloads   0 runs differ
  ```
  Of the 3, the one I read sent a second `null` for an object already deleted, which is harmless.
- **Cost of looking:** with 100,000 busy objects and room for one, 1.7 ms per new id (debug build).
- **Suites:** `tj-core` and `tj-cli` tests pass, and clippy on `tj-core` is clean. The web build is
  875.7 KB, under its 877 budget. The 122 runtime tests also pass with my trial fixes.

## Suspected, not run

- `take_entries` in `retain_step` (`privacy.rs:405`) reports `Erased` before its flush, like .8.
- `changed_since` skips an object it cannot read. After unloading, one failed read could make a
  reconnecting device miss a change without being told.

## Not checked

- The encrypted store end to end: I read `sealed.rs` and ran its own tests only.
- A live `tj serve`, `scripts/budget.sh`, and the Android and iOS builds.
- Replicas of another server's objects (`remote_classes`) under the limit.
- A real full disk: failures came from a test store.

**FIX FIRST**
