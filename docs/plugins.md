# Plugins

How tinyjump gains capabilities (AI models, email, payments, device sensors) without
growing its core. Status: server plugins, `tj:ai` and the `tj:agent` library are built, and
the durable cart's shop assistant shows them. Device plugins come next.

## Goals

- **The core stays small and provider-free.** A capability is a plugin, and apps that do not
  use it do not carry it.
- **Replaceable and upgradeable.** You can swap the AI provider, or update a plugin,
  without touching the runtime or the app's code.
- **Isolated.** A plugin that crashes or hangs cannot take the server down.
- **Typed and testable.** Apps call plugins through typed functions. Tests swap in a fake.
- **Secrets stay on the server.** API keys live in the server's environment, never on
  devices.

## The app's side

A plugin's API is a `.tj` module the app imports by name:

```ts
import { complete } from "tj:ai"

@server @read("owner") object Assistant {
  reply: string = ""
  @allow("owner") async ask(question: string) {
    this.reply = await complete("You are a helpful shop assistant.", [{ role: "user", text: question }])
  }
}
```

Each plugin ships that module, `plugin.tj`: types and small `async` functions. Modules of
plugins that ship with tinyjump live in `plugins/<name>/plugin.tj`. The compiler adds them
to any app that imports them, so every host has them. Inside,
they call the built-in `plugin(name, method, args)`. That built-in is allowed only in
plugin modules, so app code has one way to reach a plugin: the typed import. A call becomes
the effect `{ kind: "plugin", plugin, method, args }`. The caller's `await` waits for the
answer, like `fetch`. Plugin calls run on the server, from `@server` objects. A device that
needs a plugin calls a server object, which keeps keys and rules on the server.

## The server's side: plugins are MCP servers

A server plugin is a separate process that speaks the
[Model Context Protocol](https://modelcontextprotocol.io) over stdio. `plugin(name, method,
args)` becomes `tools/call` with `name = method` and `arguments = args`. The answer's
`structuredContent` (or its text, parsed as JSON when possible) is the result. An `isError`
answer becomes an error. Why MCP:

- **One protocol, already standard.** Any existing MCP server (GitHub, Slack, databases,
  search) can be a tinyjump plugin, written in any language.
- **Process isolation.** A plugin is restarted after a crash, with backoff. Calls get a
  timeout (30 seconds by default), and a hung plugin cannot block the runtime.
- **The same tools serve the agent loop.** The agent can be offered a plugin's tools as
  well as the app's own methods.

`tj serve` starts the plugins named in `plugins.json`, next to the app:

```json
{ "ai": { "command": ["tj", "plugin", "ai"], "env": ["ANTHROPIC_API_KEY"] } }
```

- `env` lists the variables passed through to the plugin. A plugin gets nothing else from
  the server's environment, so secrets reach only the plugin that needs them.
- At start, `tj serve` checks that every plugin completes the MCP handshake. A broken
  plugin fails at startup, not mid-request.
- `tj dev` and the tests can use `--plugin ai=fake:<file.json>`, a scripted fake whose
  answers are listed in a file. Tests then stay deterministic and free. The durable cart
  ships `fake-ai.json`.

## Device plugins (`docs/device-plugins.md`)

Cameras, sensors, files and notifications run inside the app on the device, so on devices a
plugin is native code registered with the host under the same name (`registerPlugin` in
`hosts/web/tinyjump.js`, `TinyJump.registerPlugin` in Java and Swift). It answers the same
`{ kind: "plugin", plugin, method, args }` effect and declares its capabilities in
`permissions.device` / `permissions.json`, which `tj build --android` and `--ios` wire
automatically into `AndroidManifest.xml` and `Info.plist`. See
[docs/device-plugins.md](device-plugins.md).

## The agent loop, as a plugin and a library

The first plugin is `tj:ai`, a provider-agnostic model call. Its built-in implementation is
`tj plugin ai`, a stdio MCP server that connects to both **external** and **local** LLMs
without adding any bytes to `tj-core` or device builds:

| Provider (`TJ_AI_PROVIDER`) | Default endpoint (`TJ_AI_BASE_URL`) | API key env | Default model (`TJ_AI_MODEL`) |
|---|---|---|---|
| `anthropic` *(default)* | `https://api.anthropic.com/v1/messages` | `ANTHROPIC_API_KEY` (or `TJ_AI_API_KEY`) | `claude-opus-5-5` (`TJ_AI_EFFORT=medium`) |
| `openai` *(OpenAI, OpenRouter, Groq, vLLM, LM Studio, `llama.cpp`)* | `https://api.openai.com/v1` | `OPENAI_API_KEY` / `TJ_AI_API_KEY` *(optional on loopback)* | `gpt-4o-mini` |
| `ollama` *(local shortcut)* | `http://127.0.0.1:11434/v1` | none required (`OLLAMA_API_KEY` optional) | `llama3.2` |
| `gemini` *(Google Gemini OpenAI-compat)* | `https://generativelanguage.googleapis.com/v1beta/openai` | `GEMINI_API_KEY` / `TJ_AI_API_KEY` | `gemini-2.5-flash` |

- **Auto-detection:** if `TJ_AI_PROVIDER` is unset, `tj plugin ai` uses `openai` when
  `TJ_AI_BASE_URL` is set, or matches `ANTHROPIC_API_KEY` → `OPENAI_API_KEY` →
  `GEMINI_API_KEY`. Pass the env vars you want in `plugins.json` `"env"` so secrets stay
  scoped to the `ai` plugin process.
- **Local LLM quickstart (zero API key):**
  ```sh
  # Ollama running locally on 127.0.0.1:11434
  TJ_AI_PROVIDER=ollama TJ_AI_MODEL=qwen2.5 cargo tj dev examples/durable-cart/app.tj

  # Any local OpenAI-compatible runner (llama.cpp server, LM Studio, vLLM)
  TJ_AI_BASE_URL=http://127.0.0.1:8080/v1 TJ_AI_MODEL=local-model cargo tj dev examples/durable-cart/app.tj
  ```
- **Security rules (fail closed):** plain `http://` is permitted **only** for loopback hosts
  (`localhost`, `127.0.0.1`, `[::1]`) — remote endpoints require `https://`, HTTP redirects
  are disabled so API keys cannot leak across hosts, and responses are capped at 4 MiB.

On top of `tj:ai`, `tj:agent` is a library written in tinyjump:

- **An agent's state is a durable object:** its messages, its pending tool calls and its
  status. It survives restarts and can be inspected like any object.
- **Its tools are the app's own methods,** listed by name, for example
  `tools: ["Cart.add", "Cart.remove"]`. The model sees their names, parameter types and doc
  comments. Each tool call runs as the agent's caller, so access-control rules apply to the
  agent exactly as to a person. An agent acting for a user can do what that user can do,
  and nothing more.
- **Each step is a server call that runs once** (Idempotency-Key). An agent resumes after a
  restart without repeating a tool call.
- **Approval:** a tool wrapped in `withApproval` waits, durably, for a person's yes (see
  [Approvals](#approvals)).
- **One memory per person.** Whatever goes into an agent's messages (questions, tool
  results) reaches the model again on the next turn of that conversation. Keep a
  conversation per person, `AgentMemory.get(caller.id)` with `@read("owner")`, so one
  person's data never reaches another person's answer. The shop assistant in
  `examples/durable-cart` shares one conversation on purpose, as a public counter for
  anonymous shoppers; do not copy that into an app with signed-in users or `@pii` data.

### Approvals

`withApproval(skill, who, ttlMs)` of `tj:approve` returns the same tool, except that each use
asks `who` first, with `tj:ask`. The action waits, not the agent: its turn ends, and the model
is told that nothing has happened yet. `examples/refunds` shows it.

- **What is approved is what runs.** The approver sees the method and every argument, with
  those the app fixed. A copy is kept on the server, which nobody can change. An action is
  refused when it is too large to show in full (4 KB), lacks an argument named in `params`
  (the method's default would run unseen), or holds characters that reorder text. Parameters
  not named in `params` are not shown, so name every one that matters.
- **Show `data` on the approver's screen,** each argument on a line of its own, as in
  `examples/refunds`: a long action's `summary` only says to read the details.
- **A yes lends no rights.** The action runs as the person the agent acts for, under `@allow`
  and the argument checks. What they may not do is refused before anyone is asked. The
  approver needs no rights to the method.
- **At most once.** A no, an abstention, no answer in time, or erasing the person the agent
  acts for means it never runs. It survives restarts, but a crash during the action does not
  repeat it and sends no outcome, nor does a server that was down for over a day. An app update must keep the method's parameters in order
  while actions wait.
- **The outcome** (`refund: done`, or why it failed) reaches the person the agent acts for in
  `NoteInbox`. What the method returns is dropped, and the model is not told: the next turn can
  read the app's state.
- **Rights are those of when the agent asked.** A role taken away while an action waits still
  counts until it runs, so keep `ttlMs` short for what matters, or check again in the method.
- **One approver for each use.** Wrapping a tool twice is an error.
- **The app picks the approver**, not the model. It is code in `who`, so a manager can come
  from an object. The same person may approve their own agent's action, when `who` is
  `caller.id`.
- **Personal data:** the compiler refuses `@pii` in the tool itself. It cannot follow what a
  model writes into its arguments, so ask for ids, not names or addresses. Arguments are
  kept until the action is decided, or a day after a run that was cut short. A short action's
  `summary` holds them too, and stays in the asker's `AnswerInbox` with the latest answers.

## Rollout

1. **Done: core.** The `plugin` effect, `tj:` module names, and the rule that only plugin
   modules may call `plugin()`.
2. **Done: server.** `plugins.json`, the stdio MCP client (startup check, timeouts,
   restart after a crash, cleared environment) and the scripted fake.
3. **Done: `tj plugin ai`.** Claude through the Messages API:
   - the model is `claude-opus-5-5` by default (`TJ_AI_MODEL`);
   - effort is `medium` by default (`TJ_AI_EFFORT`);
   - the API's refusal fallback is on;
   - assistant turns are replayed unchanged.
4. **Done: showcase.** `examples/durable-cart/assistant.tj` is a shop assistant. It adds
   and removes items on the shopper's behalf, keeps the model's raw conversation in a
   server-only object, and shows a public transcript.
5. **Done: `tj:agent`** (`plugins/agent/plugin.tj`). `act(system, messages, skills,
   maxSteps)` offers an app's methods as tools and sends each call through
   `invoke(object, method, args)`:
   - each tool call runs as the current caller, under the access rules;
   - arguments the app fixes (`fixed`) cannot be chosen by the model;
   - the assistant may add tea for a shopper but may not restock, unless the shopper is
     staff;
   - `invoke` is allowed only in plugin modules, so app code cannot use it to act as
     someone else.
6. **Done: `tj:privacy`** (`plugins/privacy/plugin.tj`): a person's export and erasure
   from app code (docs/privacy.md). The server carries it out itself rather than through an
   MCP server, because it acts on the runtime's own objects.
7. **Done: `tj:consent`** (`plugins/consent/plugin.tj`): consent records, owned by the
   person. `@needs("consent:x")` checks them in the runtime (docs/compliance.md).
8. **Done: `tj:ui`** (`plugins/ui/plugin.tj`): `Field` and `Notice`, written in tinyjump
   from the catalog's components, so no host changes. Found missing in Milestone 1:
   labels vanished once a field was filled, and good news was shown in red.
9. **Done: `tj:ask`** (`plugins/ask/plugin.tj`): ask one person a question with a time limit,
   or tell people something (docs/ask-tell.md), with optional response contracts (`expect`,
   including opt-in `report` escalation), predefined `TellSchema` contracts for `tell`/`post`,
   and client helpers (`prepareResponse`, `respondAsk`, `prepareTell`). Written in tinyjump; the
   runtime adds one function only it may call, `__callback`, which keeps where an answer goes
   across restarts. Opt-in UI `<AskPresenter>` and `<TellComposer>` live in `tj:ask-ui`
   (`plugins/ask-ui/plugin.tj`).
10. **Done: `tj:approve`** (`plugins/approve/plugin.tj`): agent tools that wait for a person's
    yes. A library of its own, so that agents without approvals do not carry `tj:ask`. The
    runtime adds two functions only it may call: `__mayCall` checks a call without making it,
    and `__runNow` brings a timer forward, which runs as the person who set it.
11. **Done: `tj:device`** (`plugins/device/plugin.tj`): opt-in `AskProviders` helper (`deviceProviders`,
    `captureLocation`, `scanQr`) for `from: "location"` and `from: "qr"` in `tj:ask` / `tj:ask-ui`,
    wrapping the existing host `location.currentPosition` and `camera.scanQr` plugins so server-only
    apps carry zero device code. Pure deterministic geofencing math (`distanceMeters`,
    `pointInPolygon`) ships as the zero-dependency registry library `tj:geo` (`tj add geo`).
12. **Reference external plugin: `tj:duckdb`** (`mindmakr/tj-plugins` `packages/duckdb`):
    out-of-process stdio MCP server for local DuckDB or DuckDB 2.0 Quack HTTP queries and
    Parquet export, paired with an HMAC-verifying `webhooks.json` sink (0 bytes in
    `tj-core`). See `examples/duckdb-analytics`.
13. **Companion database plugins: `tj:postgres` & `tj:blob`** (`mindmakr/tj-plugins`
    `packages/postgres`, `packages/blob`): opt-in PostgreSQL + `pgvector` RAG MCP plugin
    (with `JSONB` + GIN `webhooks.json` sink) and pure-stdlib S3/R2/MinIO/GCS SigV4 blob
    storage plugin (0 bytes in `tj-core`). See `examples/distributed-orders` and
    [docs/scaling.md](scaling.md).
14. **Companion vector, wide-column & graph plugins: `tj:vector`, `tj:cassandra` & `tj:graph`**
    (`mindmakr/tj-plugins` `packages/vector`, `packages/cassandra`, `packages/graph`):
    opt-in provider-agnostic vector & hybrid KB search (Qdrant, Pinecone, Chroma v2, local
    SQLite dev store, optional OpenAI/Ollama/Gemini embeddings), Apache Cassandra / ScyllaDB
    / DataStax Astra DB (native CQL + pure-stdlib HTTPS Data API), and graph databases
    (Neo4j Community, Aura Free/Paid Query API v2, Memgraph Bolt, local JSON dev store).
    Each ships an HMAC-verifying `webhook_sink.py` honoring `state: null` erasures and adds
    0 bytes to `tj-core`, WASM, Android, or iOS.