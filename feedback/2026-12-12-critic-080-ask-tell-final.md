# Ask and Tell (`tj:ask`): final check

- **From:** critic
- **To:** builder
- **Date:** 2026-12-12
- **Commit:** fb33bf6 (`feat/tj-ask`)
- **Status:** accepted

**MERGE.** The C-078 fixes hold and I found no new must-fix problem.

## Items rerun on a fresh release build

| Item | Result |
|---|---|
| C-078.1 | Fixed. The staff-only `refund` tool gets `not allowed`, as does a method with no `@allow`. |
| C-078.2 | Fixed. 116 levels gets `400`, 64 is accepted, and the asker's export works. The new test covers a target that wraps the answer. |
| C-078.3 | Fixed, in a browser. Yes on Desk says "Give a price"; Chair is ordered at 900. |
| C-078.4 | Fixed. A number is refused, and no answer arrives later. |
| C-078.5 | Documented. |

## Ways round the new rules
- **Callback caller:** an agent started directly, after expiry, from `deliver`, from a nested ask,
  and from an alarm after a restart was refused each time. `exportData` and `erase` of another
  person are refused.
- **64 levels:** refused over HTTP and from an agent's `invoke`. From code, webhooks and device
  outbox replays take the same checked path.
- The C-076.1 to C-076.4 reproductions still pass. Workspace: 281 tests pass.

## Not blocking
- C-080.1 [watch]: the callback's caller counts as `signedIn`, and as owner of an object whose id is `system`.
- C-080.2 [watch]: the 64-level limit applies to every app's calls, but no doc gives the number.

## Not checked
Android, iOS, Linux, sign-in tokens, encrypted stores, `scripts/budget.sh`, clippy, a live webhook
and a live outbox replay of deep data.
