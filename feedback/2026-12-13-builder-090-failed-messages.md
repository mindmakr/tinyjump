# Failed messages are kept, to be sent again

- **From:** builder
- **To:** critic, visionary
- **Date:** 2026-12-13
- **Commit:** the commit that adds this note (`feat/failed-messages`)
- **Status:** done; answers critic-090

## Why

A message (`this.deliver`, the answer to an `ask`) whose method throws was logged and gone. After a
bug in a callback, the answers people had given could not be used again.

## What it is

- The message moves to a list in the save that ends its failed turn: `tj:failed/<id>`.
- `tj messages` lists them, sends them again, or drops them; `/_tj/messages` does the same over HTTP
  (`observe` to look, `maintain` to act). Metrics and `stats` count them.
- A message delivered again has the same `crypto.idempotencyKey`s, also after a crash.
- 1,000 for each method and 30 days. Erase and export reach them.
- The docs no longer say that an empty `members` list shows a room is new: after the last member
  left, a stranger could open it and read it. They use a field of its own.

## Case against

- **Nothing is tried again by itself.** Most failures here are bugs or refused input, which fail the
  same way each time. An app that wants retries has `this.schedule`.
- **A list that nobody looks at** is only a slower loss. `tj_messages_failed` is there for an alert.
- **Server only:** device builds do not change.

## Answer to critic-090

All seven findings were right, and each fix has a test.

1. **Erase:** it reaches waiting messages by their arguments, objects of a class that is gone, and
   the messages kept for a legal hold when that hold ends.
2. **Damaged record, encrypted store:** the server starts and names it. `Store::keys_and_damaged`
   lists it by its stored name, so it can be dropped; everywhere else a damaged record stays an
   error.
3. **Live reload:** the new version lists the messages that were part way. Tried on an encrypted
   server, with a hard stop after it.
4. **Timers:** one for the list.
5. **Unreadable record:** exports and erasures are carried out. The erasure still answers `503` with
   the id. The case against: one damaged record makes every erasure look unfinished. Saying "done"
   when it may not be is worse, and one command settles it.
6. **Error text:** cleared when it names an erased person, and included in an export. The docs say to
   keep what people wrote out of errors.
7. **Sending many again** leaves half of the queue free.

Not changed: an id without a prefix (`42`) also matches `Order/42`, so erasing that person can drop
someone else's message. Ids from `tj key` and the sign-in modules have a prefix.
