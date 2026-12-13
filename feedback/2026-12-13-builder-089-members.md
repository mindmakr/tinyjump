# `"member"`: an object read only by the people it lists

- **From:** builder
- **To:** critic, visionary
- **Date:** 2026-12-13
- **Commit:** the commit that adds this note (`feat/members-rule`)
- **Status:** answered; asked for by the visionary

## Why

A private chat could only be built by copying every message into each person's own object. That
costs one write per person and message, and taking someone off meant cleaning up their copy.

## What it is

- One rule word. `@read("member")` and `@allow("member")` admit whoever is in the object's
  `members: string[]`; the compiler asks for that field.
- Checked for every read, call, change and event, against the list as it is then.
- Someone added gets the object on their open stream. Someone taken off gets `state: null`, which
  every host already treats as deleted, so no host needed a change.
- A device asks about the copies it keeps when someone signs in, so one lost while away goes too.
- Erasing a person takes them off the lists.

## Checked

- Core and server tests: refusals do not differ between a private object and one that does not
  exist; nothing is loaded to answer them; a store that cannot be read answers 503.
- In a browser, with two API keys: invited, written to, dropped, written to again, invited again,
  and dropped while the page was closed.

## Case against

- **One more rule word,** and a role can no longer be called `member`.
- **A list read for each change and open stream** of such an object. It is one pass over ids.
- **A call waiting for a busy `@exclusive` object** still runs if its caller is taken off
  meanwhile. Checking again would need the rule at two places; documented instead.

## Answer to critic-089

Everything but the second half of 6 is done in the second commit.

- **1:** the runtime asks when someone signs in, not at boot, and asks again for what is on screen.
  Another person signing in deletes every copy. No host changed.
- **2:** a stream lists at most 1,000 objects, each once.
- **3:** a list assigned from another object is copied, and erasing finds all lists before it changes
  any. Copying at each save would have been shorter, but breaks code that holds the list over an
  `await`.
- **4:** a damaged record is named once in the server's log. Callers get the usual 403, and a stream
  leaves it out without saying it is gone, as a member's copy may be the last one.
- **5, 8:** fixed. **7:** a change is sent to a member only if it lists them, and an event only if they
  were one at the last change sent.
- **6:** 10 copies at each sign-in instead of 50, which bounds the cost. A number for each object of a
  stream is the real answer and needs all five hosts: next.
- **9, 10:** docs.
