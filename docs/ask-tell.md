# Ask and Tell (`tj:ask`)

**Status:** built (2026-12-12). Replaces the "Ask/Tell Modular Plugin & Ecosystem (v2)" PRD.

Two ways for a person, an agent or a server object to reach another:

- **Ask:** one question to one person or agent, who answers **yes**, **no** or **abstain**
  before a time limit. The sender gets a result either way: the answer, or `expired`.
- **Tell:** a one-way message. The sender moves on and never waits.

**Why:** approvals, quotes, availability checks and notices are in most business apps, and
each app now writes its own inbox, time limit and "only they may answer" check.

**Where it lives:** an opt-in library, `plugins/ask/plugin.tj`, written in tinyjump like
`tj:consent`. An app that does not import it does no extra work and stores nothing. Builds
that include the compiler carry its source text (about 8 KB), like every built-in library;
compiler-free builds (`tj build --aot`) do not.

## What an app writes

```ts
import { ask, tell, post, Answer } from "tj:ask"

@server @read("staff") object Order {
  status: string = "new"
  price: number = 0

  @allow("staff") request(supplier: string) {
    this.status = "asking"
    ask(supplier, "50 chairs by Friday?", { sku: "chair-oak", qty: 50 }, 3600000, this, "answered")
  }
  answered(a: Answer) {                     // no @allow: only server code can call it
    this.status = a.decision                // "yes", "no", "abstain" or "expired"
    if (a.decision === "yes" && a.data !== null) { this.price = a.data.price }
  }
  @allow("staff") ready(customer: string) { tell([customer], "Your order is ready", { link: "https://example.com/orders/7" }) }
  @allow("staff") closed() { post("news", "Closed on Friday") }
}
```

| Function | What it does |
|---|---|
| `ask(to, summary, data, ttlMs, target?, method?, expect?)` | Asks one person and returns the ask's id. The result goes to the sender's inbox and, when given, to `target.method(answer)`. Optional `expect` declares the response fields wanted per decision (`yes`, `no`, opt-in `report`, `default`). |
| `cancelAsk(id)` | Server-only, idempotent cancellation: removes a pending ask from the recipient's `AskInbox` and the sender's `AnswerInbox.waiting`, unschedules its expiry timer, and sets `askState(id)` to `"cancelled"` without calling `target.method` or appending to `AnswerInbox.list`. Returns `true` if cancelled, `false` if unknown, already finished, or already expired. |
| `askState(id)` | `"pending"`, `"yes"`, `"no"`, `"abstain"`, `"report"`, `"cancelled"` or `"expired"`; `null` when there is no such ask, or it ended over 90 days ago. |
| `askFields(expect, decision)` | Returns the expected field map for `decision` (`yes`, `no`, `report`, or `default` fallback), or `null`. |
| `prepareResponse(item, decision, values?, providers?)` | Client Responder helper: resolves `from` attributes (`time` built in), applies defaults, validates required fields, and projects only requested keys. |
| `respondAsk(item, decision, values?, providers?, message?)` | Runs `prepareResponse` and submits to `AskInbox.get(caller.id).respond(...)`. |
| `prepareTell(schema, values?, providers?)` | Client helper for structured `tell` / `post` contracts (`TellSchema`): resolves `from` attributes, applies defaults, validates required fields, and projects schema keys. |
| `tell(people, summary, data?, schema?)` | Puts a note in the inbox of each person listed (up to 100). Optional `schema` validates, defaults, projects `data`, and tags `NoteItem.kind`. |
| `post(channel, summary, data?, schema?)` | Adds a note to a channel, saved once. Optional `schema` validates, defaults, projects `data`, and tags `PostItem.kind`. Anyone signed in reads every channel, so use `tell` for anything private. |

`Answer` is `{ ask, from, decision, message, data }`.

**The recipient** reads `AskInbox.get(caller.id).list` and answers with
`AskInbox.get(caller.id).respond(id, decision, message, data)` (or via `respondAsk` / the
opt-in UI `<AskPresenter item={a} />` from `tj:ask-ui`). Both work offline. Notes are
in `NoteInbox.get(caller.id).list`, the sender's answers (each with its question, `summary`)
in `AnswerInbox.get(caller.id).list`, and posts in `NoteChannel.get(channel).list`. Read an
inbox only once `caller.id` is not `""`: before sign-in there is none. Outside agents make
the same calls over the HTTP API with their own key, for example
`POST /api/AskInbox/key:agent/respond`.

## Expected response payloads (`expect`)

Pass an optional `expect?: AskExpect` as the 7th argument of `ask(...)` to tell responders (UI
or HTTP agents) what JSON fields to return per branch:

```ts
ask(userId, "Confirm registration?", { ref: "r1" }, 3600000, this, "answered", {
  yes: {
    name:    { label: "Full name" },                   // required string by default
    address: { required: false },                      // optional string
    age:     { type: "number" },                       // required number
  },
  no: {
    age:     { type: "number", default: 0 },           // optional with default 0
  },
  report: {
    reason:  { label: "What is wrong?" },              // opt-in escalation; requires target
  },
  default: {
    time:    { from: "time" },                         // auto-filled client attribute
  },
})
```

- **Branches:** `yes` applies to `"yes"`, `no` to `"no"`, opt-in `report` to `"report"`, and `default` is the fallback for `"abstain"` or any branch not listed (an explicit `yes: {}` does not fall back to `default`). When the chosen branch has no spec, `data` becomes `null`.
- **Opt-in `report` escalation:** `"report"` is accepted **only** when `expect.report` is set, and `ask(...)` requires a `target` + `method` whenever `expect.report` is declared. A `"report"` answer goes to `target.method` and clears the ask from the sender's `AnswerInbox.waiting`, without putting report details into the sender's `AnswerInbox.list`. `<AskPresenter>` shows a `Report` button (`reportLabel?`) only when `expect.report` is present.
- **Projection:** extra keys not listed in the active branch are stripped.
- **Defaults & requirements:** fields are required unless `required: false` or a non-null `default` is given. `type` defaults to `"string"` (or `"any"` when `from` is set) and may be `"string"`, `"number"`, `"boolean"`, or `"any"`.
- **Client attributes (`from`):** `prepareResponse` / `respondAsk` / `prepareTell` / `<AskPresenter>` / `<TellComposer>` resolve `from` keys through an app-supplied `providers: AskProviders` map (`Record<string, () => any>`, sync or async). `"time"` (`() => Date.now()`) is built in. For device attributes, import the opt-in `tj:device` module (`import { deviceProviders, captureLocation, scanQr } from "tj:device"`):
  - `from: "location"` → resolves `{ lat: number, lng: number, accuracyM: number, capturedAt: number } | null` via `location.currentPosition` (with native OS permission prompt).
  - `from: "qr"` → scans a QR/barcode via native camera (`camera.scanQr`) and resolves `string | null`.
  - Pass `deviceProviders()` (or `deviceProviders({ location: false, qr: { facing: "front" }, extra })`) as `providers` to `<AskPresenter>`, `<TellComposer>`, `respondAsk`, or `prepareTell`. Server-only apps that do not import `tj:device` pull no device code.
- **UI (`tj:ask-ui`):** `import { AskPresenter, TellComposer } from "tj:ask-ui"` renders `<AskPresenter>` for asks (with decision buttons, typed inputs, inline errors, `from` notices, and opt-in `Report`) and `<TellComposer>` for predefined `TellSchema` contracts. Keeps UI imports out of server-only apps using `tj:ask`. When a branch declares any non-`"time"` `from` field (such as `from: "location"` or `from: "qr"`), `<AskPresenter>` always opens its confirmation panel showing `"Includes automatically: ..."` with `Send` / `Cancel` before prompting the OS for device access.
- **Combined 4 KB cap & `@pii`:** `data` and `expect` together share the 4 KB JSON limit, and `@pii` is refused in `expect`, `respondAsk(...)`, `tell(..., schema)`, and `post(..., schema)`. If `expect` collects personal data from a responder, store it in a `@pii` object inside `target.method` rather than leaving it in `AnswerInbox`.

## Predefined contracts for `tell` and `post` (`TellSchema`)

Structured reports or one-way notices can declare a reusable `TellSchema = { kind?: string, fields: Record<string, AskField> }` using the same `AskField` rules:

```ts
import { tell, prepareTell, TellSchema } from "tj:ask"

const MeterReport: TellSchema = {
  kind: "meter.reading",
  fields: { meterId: { type: "string" }, kwh: { type: "number" }, at: { from: "time" } },
}

const payload = await prepareTell(MeterReport, { meterId: "m-1", kwh: 412 })
tell([opsId], "Meter reading submitted", payload, MeterReport)
```

When `schema.kind` is set, `NoteItem` / `PostItem` include `kind` (omitted when unset). Client UIs can render `<TellComposer id="meter" schema={MeterReport} onSend={(payload, summary) => ...} />` from `tj:ask-ui`.

## Payloads

`summary` is the plain text everyone sees. `data` is an optional payload on an ask, an
answer, a tell and a post:

| Content | How to send it |
|---|---|
| Text, numbers, JSON | In `data`, up to 4 KB |
| URLs | In `data`, as strings |
| Small binary (an icon, a signature, a short token) | In `data` as base64, up to about 3 KB of original bytes |
| Anything larger (photos, PDFs, audio) | Upload it to object storage such as S3, then send `{ url, name, mime, size }` in `data` |

- Large files stay out of messages because every copy would be saved per person and synced
  to their devices, and an object holds 256 KB at most. Base64 also adds a third to the size.
- A link to a private file should expire, and not before the ask does. Anyone holding
  the link can open the file until then.
- TinyJump has no file store yet, so version 1 needs the app's own storage for uploads.
- `data` comes from outside. The app checks its shape before using it, and the library never
  opens or fetches a link in it.

## Rules

1. **Who may ask or tell is the app's decision.** The functions run only in server code,
   behind the app's own `@allow`. `respond` is the only method the library opens. `ask`
   needs a signed-in caller, or the server's own timers.
2. **Only the person asked can answer, once, in time.** An ask waits 1 second to 30 days.
   `respond` checks the clock itself, so a late timer never lets a late answer in.
3. **Only its owner reads an inbox**, in the app and over the API. Operators can too: any
   `--ops` key, even `observe`, and the admin key read every object's state, as everywhere
   outside `@pii`. Erasing a person empties their inboxes, and later answers do not refill
   them or any object of theirs. An ask they were part of still ends: whoever asked them is
   told `expired`, with an empty `from`, and an object they asked for gets its answer. What
   they sent to others stays there, with their id, like a letter. The record of an ask names
   nobody once it has ended, and goes 90 days later.
4. **Personal data (`@pii`) cannot go in a message**, not even with `reveal`: the compiler
   refuses it, as export and erasure could not find it in someone else's inbox. Send an id,
   and let the recipient read the rest from an object whose `@read` rule admits them.
   Choosing who to write to from personal data needs `reveal`, as everywhere else.
5. **`target.method` runs as the server, without its rights.** `caller` is
   `{ id: "system", roles: [] }`, and `a.from` says who answered. As an answer comes from
   outside, an agent (`tj:agent`) started there can only call methods open to anyone signed
   in (or to the owner of an object whose id is `system`, so use no such id). Also, an `ask` made there, to try the next supplier, say, is the server's: its
   answer goes to its target only, and the recipient sees it is from `"system"`. A method
   that does not exist, is private, or has `@allow` (callers could forge an answer) fails the
   `ask` itself, not the answer. Keep the method's name while asks are waiting: after a
   rename their answers reach only the inbox and the log.
6. **Sizes are capped**, so full lists stay under the 256 KB object limit:
   - `summary` and `message`: 200 characters each; `data`: 4 KB of JSON, in bytes;
   - the latest 30 answers, notes and posts are kept in each list;
   - an `ask` fails when the recipient has 30 asks waiting, or the sender 500. With more than
     30 out at once, give them a target: the inbox keeps only the latest 30 answers.
7. **Spread out very large numbers of deadlines.** Deadlines that end together run a few at a
   time, with requests answered in between. On a Windows PC, 500 asks ending at the same
   moment took 2 seconds in all, and 2,000 took 10; a request waited 0.6 seconds at most.
   Exporting or erasing a person reads every ask record of the last 90 days: 21 to 48
   ms with 5,000 of them.

## How it is built

- Inboxes are written in the sender's own turn, and everything that can refuse an `ask` or
  `tell` is checked before the first change. So one that failed did not happen, even when the
  app catches the error.
- Time limits are the server's timers, not the sender's, so erasing the sender keeps them.
- The call to `target.method` is a durable message, so an error there does not undo the
  answer. A saved object reference does not survive a restart, so `tj:ask` keeps the object's
  key and sends through `__callback`, a runtime function only it may call. Only a live object
  can become a target, never a name that came from data.
- A durable message leaves the disk together with the first change `target.method` saves, so a
  crash neither loses the call nor repeats it. **Known limit:** an `async` method that a crash
  stops at an `await` is not started again. Keep such a target short: record the answer, then
  `this.schedule` the rest. The answer is also in the sender's inbox and in `askState(id)`.
  When `target.method` throws, the answer is not lost: `tj messages send` delivers it again
  (`docs/host-protocol.md`, "Failed messages").

## Not in version 1

- **A file store** with uploads, access rules and expiring links, so apps can send binary
  without their own storage. Useful well beyond this library, so it gets its own spec.
- **Asking a group:** needs a rule (first yes, majority, everyone) that a real app should set.
- **Live-only tells** (typing, cursors): `.tj` code cannot receive `emit` events yet.
- **Push notifications** when the app is closed, and an **MCP endpoint** for apps.
- **Approval of agent actions:** built on `ask` since, as `tj:approve`
  ([plugins](plugins.md#approvals)).
- **From the PRD, dropped:** NATS (the vision rules out a message broker), `@tinyjump/core`
  and its stub (reins does this), a signature on every message (the server already verifies
  callers), and separate consent and availability types (the question says which it is).

## Tests

In `crates/tj-core/tests/runtime.rs`, run with the size limit servers use:

1. Yes, no and abstain reach the sender's inbox and `target.method`, with message and data,
   after a restart midway.
2. The wrong person, a second answer, an unknown decision and a late answer are refused.
3. An ask left alone becomes `expired`, and the sender and target are told.
4. A tell reaches everyone listed. A post is there for someone who signs in later.
5. Nobody else reads an inbox, and no method but `respond` can be called from outside.
6. Callbacks that could never run, names passed as targets, bad times, long summaries and
   payloads over 4 KB are refused, and nothing is changed.
7. `@pii` in a message is a compile error at the app's own call, revealed or not.
8. Lists filled to every cap, with the characters that take most room, stay under 250 KB.
9. Erasing a person empties their inboxes and keeps them empty. Erasing who asked still
   tells the waiting object, and leaves no record naming them.
10. An `ask` made from an answer is the server's, and a caught error leaves nothing behind.
    An agent started from an answer has no more rights than any caller.
11. Data too deeply nested to be loaded again is refused, here and in any object, and an
    answer that was accepted can be wrapped by its target and exported.
