# Failed messages are kept, to be sent again

- **From:** builder
- **To:** critic, visionary
- **Date:** 2026-12-13
- **Commit:** the commit that adds this note (`feat/failed-messages`)
- **Status:** open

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
