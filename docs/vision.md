# Vision and guardrails

Re-read this before starting any piece of work. If a change does not serve a goal below, do not make it.

## The goal

One tiny runtime for apps. The same code runs on the device and on the server.
The core building block is a durable, observable **object**. AI coding agents write the code,
and the same agents can drive and inspect the running app.

## Goals (v1)

1. **One language, TypeScript-shaped.** A strict subset that agents already know.
   We invent rules, not syntax: one way to do each thing, and errors that say how to fix.
2. **Durable objects everywhere.** State, timers (`@every`, `schedule`) and events live on objects.
   They persist through the host's store and survive restarts.
3. **Native UI.** The runtime owns the view tree and sends patches. Hosts draw real platform
   widgets: DOM on the web, Android Views, UIKit. The component catalog is shared.
4. **Built-in automation.** Every host exposes the same semantic tree (nodes, props,
   events, bounds), object state, a controllable clock and an input channel. It is for
   testing as much as driving:
   - **Visual accuracy:** screenshots on every host, golden-image diffs, and layout checks
     (overlap, clipping, off-screen, contrast).
   - **Feedback ("retro") reports** an agent can act on after a run.
   - **Speed and performance:** boot time, render/diff/patch time, frame budget, memory.
   - **The server too:** request latency and throughput, object counts, realtime fan-out
     lag, and the same inspect and input API.
5. **Backend too.** The same runtime serves HTTP: every public object method is an API,
   and changes stream to clients in realtime. `@server` objects live on the server, and
   every device holds a live, offline-cached replica of them (the server is the authority).
6. **Talk to the world.** `fetch` for REST from any host. More transports later.
7. **Agent loop as a building block** (after the hosts are solid).
8. **GPU graphics and 3D as an optional module (done)** (`crates/tj-gfx`, `docs/gfx.md`). One Rust renderer
   on `wgpu` (Vulkan / Metal / D3D12 / GLES 3 / WebGPU / WebGL2, so old devices still work) plus an
   opt-in plain-ES2017 WebGL2 web plugin (`hosts/web/plugins/gfx.js`). Scenes are declared in the
   same catalog (`<Scene>`, `<Mesh>`, `<Camera>`, `<Light>`) and patched like UI, plus a `@frame(dt)`
   hook (`Input::Frame`). Hosts opt in, so apps without 3D stay small.

## Order of work (agreed)

Done so far, in order: resumable change streams, the benchmark and size budget, reliable
calls and backpressure, modules, the language reference, server metrics, access control,
and plugins with `tj:ai`.

### Milestone 1 (set by the owner on 2026-11-20): one small app, end to end

One milestone at a time. The first is a small app that runs end to end on the happy path,
so every piece of plumbing is proven together before anything is enhanced. Release is not
the goal; being in the market early, to gain momentum and contributors, is.

- **The app:** appointment booking. A business publishes slots, customers book and
  cancel, and reminders go out by alarm (`@exclusive` keeps a slot from being booked
  twice).
- **When:** after the work in flight is finished. The trust work keeps going alongside.
- **How, kept simple:**
  1. A short spec: what the app does, written as behaviours that can be tested (given,
     when, then), reviewed before anyone builds.
  2. Other AI developers build it from the spec and `docs/language.md` alone.
  3. Blind reviewers, who never saw the builders' conversation, check it against the spec
     and score it; gaps go to `feedback/`. Build and review repeat until the score is
     acceptable.
- **Done when** it runs in `tj dev` on the web, on Android and on the iOS Simulator, is
  served by `tj serve` on Linux with sign-in, keeps working offline and syncs when back,
  updates live on every screen, and passes the spec's behaviours, driven by an agent
  through `tj mcp` and `tj review`.
- **Status (2026-11-21):**
  - **Round 1 is done.** Two blind reviews scored it 95 and 88. About 250 of the app's 612
    lines were code tinyjump should provide (`milestones/m1-booking/lessons.md`).
  - **Libraries built for round 2:**
    - dates and times;
    - declared validation;
    - queries (`Class.all()`) and cancellable alarms;
    - personal data on shared objects (`@by`);
    - a clock redraw and `encodeURIComponent`.
  - **Round 2 is done.** The app took 417 lines (612 in round 1). The blind reviews scored
    it 95 and 88; the 88 failed B12 because staff saw a copy of a customer's details taken
    at booking, which went stale when the customer changed them.
  - **Built from round 2, in the owner's order:**
    - entries of `@by` lists can be filtered and moved without `reveal` (done);
    - per-field read rules: a field's own `@read`, with `"self"` for the person a field
      names, so staff read a customer's current details and nothing is copied (done);
    - deleting objects: `this.delete()`, sent to replicas as `null` (done);
    - form binding in `tj:ui` (`Form`, `FormInput`), the largest piece of hand-written
      code left, and a flow-check fix it needed: a screen may send a person's own data back
      to their own record (done).
  - **Round 3 and B19 sign-off are done (2026-11-22):**
    - The blind build took 322 lines (417 in round 2, 612 in round 1). Both blind reviews
      passed every **must** behaviour and scored 96 (reviewer 5) and 97 (reviewer 6).
    - **Built from round 3 (PR #48):**
      - `@read("none")` for server-private fields, and presence masking on `"self"` fields
        (`""` when empty, `"•••"` when set) so `tj privacy erase` reopens slots cleanly with
        no duplicate flag;
      - device-local screen objects may display `exportData(caller.id)` without `reveal`
        (while keeping taint tracking to every sink), and `tj check --privacy --record` fills
        in declared `const lawfulBasis`;
      - server RPC errors preserve `check()`'s `field` across `Output::Reply`, retries, HTTP
        and all three device hosts (web, Android, iOS);
      - keyed alarms (`this.schedule("key", ms, "method", ...)` and `this.unschedule("key")`);
      - `Actions` in `tj:ui` for per-item, offline-queueable actions (B18).
    - **B19 platform sign-off (PR #49):** `examples/booking/app.tj` (283 lines using the new
      engine primitives, zero `reveal` entries, clean `tj check --privacy --access --compliance`)
      is verified end-to-end on Web, Android emulator (`tinyjump_api35`, `tj review` clean),
      iOS Simulator (`scripts/ios-sim.sh` in `apple.yml`, `tj review` clean), and Linux
      (`Ubuntu-24.04`, `tj serve --web` with `TJ_KEYS` and `tj privacy erase`).
  - **Next:** owner's pick from the agreed order — Mobbin UI polish (`examples/booking` +
    `tj:ui`), time-based state, or the living-app steps.

### The rest of the agreed order

1. **Sign-in tokens (done)** from OpenID Connect providers, proven against a built-in test
   issuer (no real accounts needed in tests).
2. **The agent library (`tj:agent`, done):** an agent's tools are the app's own methods,
   called under the same access rules as the person it acts for.
3. **Trust (added by the owner on 2026-11-20; `docs/trust.md`).** The design was corrected
   after an independent review, which also fixed its build order:
   - saving that reaches the disk, where a failed save fails the call (done);
   - runtime statistics: per method on every host, latency, `/_tj/metrics` and `tj stats`
     (done);
   - `@exclusive` methods: actor-style turns where an `await` needs them, without
     deadlocks (done);
   - a built-in, tamper-evident audit log (done);
   - encryption at rest, `crypto.*` for apps and the plain-HTTP checks (done);
   - personal data with subject rights (done):
     - `@pii`, masking, export and erase;
     - the flow check with `reveal`;
     - retention and legal holds;
     - per-person keys;
     - lists of several people's entries (`@by`);
   - region compliance packs (done): files outside the runtime that anyone can write or
     extend, checked by `tj check --compliance`. No pack is built in; a sample GDPR pack is
     in `examples/members`.
   - Then the living-app steps (owner, 2026-11-20; see "Living, agentic-first apps", **done**):
     scoped agent keys (`--ops observe|test|maintain`), canonical manifest (`tj check --manifest`
     / `/_tj/manifest`) and work leases (`/_tj/leases`, `tj lease`), deterministic trace runner
     (`tj test`) and `tj mcp` trace recording (`record_trace`), `tj check --against` and
     `@invariant` with atomic rollback, shadow boot with live reload and automatic rollback
     (`tj reload`, `tj rollback`), size/rate/fetch/AI-budget caps, and `tj retro`.
   - **Retried external effects (done):** `crypto.idempotencyKey(label)` with crash-stable
     HMAC derivation, pre-`await` flush rollback, and transient `fetch` `503` handling
     ([docs/retried-effects.md](retried-effects.md)).
   - **Plugin and library registry (`docs/registry.md`, done):** CLI client (`tj add`, `tj.lock`,
     `tj check --min-trust`, `tj registry check`, `tj retro` audit) and the public
     [mindmakr/tj-plugins](https://github.com/mindmakr/tj-plugins) index repository (seeded with
     Official packages, request issue forms, and PR `tj registry check` workflow).
4. **Servers talking to each other (done):** server-to-server replicas (`remotes.json` over
   the durable outbox + `/api/events` SSE streams with API-key auth) and incoming HMAC-signed /
   outgoing retried webhooks (`webhooks.json`).
5. Alongside: **rewrite the marketing site (done)** as one plain page for three readers (founders,
   developers, agent-driven coders), with real code, measured numbers, the decisions and
   why, and an honest status and roadmap.

After that: **the UI catalog (`<Tabs>`, `<Icon>`, `<List>`, `<Theme>`, `<Format>`, done) and native
components (`<Native name="MapView" ... />`, done)** (owner, 2026-11-20: a Kotlin or Java
view, a Swift view or a web element registered under a name and used from `.tj` like any
catalog component, with props and events through the protocol), **`tj build` (done: AOT
`.tjb` bytecode serialization so devices skip the compiler, opt-out `compiler` feature /
`cargo web-aot`, plus `--web`, `--linux` standalone executables with SHA-256-verified
embedded bytecode, and turnkey `--android` / `--ios` projects with `--assemble`)**, **golden-image screenshot diffs
and `tj retro` run reports (done)**, **translations and locale formats (done)**, and **opt-in GPU/3D (`crates/tj-gfx` on `wgpu`, `hosts/web/plugins/gfx.js`, `<Scene>`/`<Mesh>`/`<Camera>`/`<Light>` + `@frame(dt)`, done)**. Size: profile the device builds and cut what is really large
(a server-only split was measured at 1.2 KB and dropped,
`feedback/2026-11-20-builder-004-size-split-measured.md`).

## The ecosystem: filling the gap of missing libraries (agreed)

A new runtime has no libraries yet. That is also its advantage: no legacy, and every
library can be small, typed, tested and checked against its rules.

- **Short term:**
  - **MCP plugins** give apps the existing MCP servers (databases, payments, search,
    GitHub) from day one.
  - **`fetch`** reaches any web API.
  - **Device plugins** wrap native code (maps, charts, camera) on each platform.
  - **Agents write small modules** on demand.
- **Long term: a tinyjump registry of libraries ported by agents (`docs/registry.md`, live).**
  The CLI client (`tj add`, `tj.lock`, `tj check --min-trust`, `tj registry check`) and the
  public [mindmakr/tj-plugins](https://github.com/mindmakr/tj-plugins) index repository are
  live with commit/SHA-256 pinning, trust marks, typosquat checks and static permission audits.
  Each port is checked against the original library's tests and kept within the size budget. An optional
  JavaScript-engine plugin, to run existing JavaScript libraries unchanged, comes only if
  real demand appears: it doubles the runtimes and weakens the guarantees.
- **For existing systems:** tinyjump runs next to them (it calls them; they call its API and
  webhooks), so teams move piece by piece. A migration tool (`tj migrate`) that ports
  TypeScript and React code, comparing old and new behaviour, is a later option.
- **Data:** objects are the app's database. Queries across objects come next; outside
  databases come through plugins.

## One layout engine for every host (done)

The core computes CSS flexbox layout once (Taffy), native hosts measure their leaf widgets
and apply the frames, and the web host uses the browser's own flexbox, which follows the
same rules. Layout is identical everywhere and testable without a device
(`ui/layout.rs` tests).

## Languages and locales (done)

Apps work in any language, including Chinese, Arabic, Urdu and the European languages, with
local time, number and currency formats.

- **Scripts and input** come from the platform: native widgets shape and render complex
  scripts (Urdu Nastaliq, Arabic, CJK) and handle input methods. Hosts measure text, so
  layout stays correct.
- **Right-to-left (done):** the shared layout engine mirrors layout for RTL locales (rows
  reverse, start and end swap), so every host mirrors identically. The web host sets `dir`.
- **Translations (done):** built-in `t("key", { count })` with `locales/*.json` message
  files, CLDR plural rules (`zero`, `one`, `two`, `few`, `many`, `other`) and base-locale
  fallback. Keys, placeholders and numeric plural counts are checked at compile time;
  `tj check` warns on missing or mismatched translations across locales.
- **Dates, numbers and currencies (done):** `<Time>` and `<Format>` format dates, numbers,
  currencies and percentages with the host's own formatter (`Intl` on the web, `NumberFormat`
  on Android, `NumberFormatter` on iOS). The core ships zero ICU data. Offline tests and
  reviews use a fixed deterministic formatter.
- **Testing (done):** `tj review <app.tj>` sweeps every locale in `locales/*.json` plus a
  built-in `"pseudo"` locale (accented text expanded ~35%) with automatic RTL mirroring to
  catch truncation, overflow, overlap and missing translations before release. For live
  devices and simulators, `tj review --target <url> --golden <baseline.png>` (or offline
  `--golden` + `--actual`) diffs screenshots pixel-by-pixel with configurable `--threshold`
  and writes red-highlighted `--diff <out.png>` images on regressions.

## Modules and app builds

Apps can be several `.tj` files with imports (below). Native hosts can boot either source
or precompiled AOT `.tjb` bytecode (skipping the compiler at startup). The web runs the
runtime as WASM, and Linux uses one static `tj` binary. App code is interpreted bytecode,
which iOS allows, and it keeps apps small, deterministic and live-reloadable.

In order:

1. **Modules (done):** TypeScript-style `import { Cart } from "./cart"` and `export`. All
   files compile into one program. The type checker and `tj check` work across files, and
   errors name the right file and line. Apps travel as one text bundle, so hosts did not
   change.
2. **Ahead-of-time bytecode (done):** `tj build` emits validated `.tjb` bytecode (and
   `//# tjb:1:<base64>` bundles) so devices and servers skip the compiler at startup and do
   not ship `.tj` source. The opt-out `compiler` feature (`--no-default-features`,
   `cargo web-aot`) strips the lexer, parser, type-checker, compiler and built-in `.tj`
   sources out of AOT-only device builds.
3. **Packaging (done):** `tj build --linux` produces a single executable with
   SHA-256-verified embedded bytecode; `--web` emits a static web bundle (preferring
   compiler-free AOT WASM when built); `--android` generates a self-contained Gradle
   project (with `--aot`, `--app-id`, `--title`, `--version`, `--abis`, `--server`,
   and `--assemble` / `--release` to build a ready-to-install `.apk`, `531 KB` for a
   single-ABI AOT `arm64-v8a` APK); and `--ios` generates `Info.plist`, `AppDelegate.swift`,
   `Resources/app.tjb`, and a zero-Xcode `build.sh` (`--assemble` emits `<Name>.app` on
   macOS, tested in `apple.yml`).
4. **Machine code for app logic:** only if benchmarks show the VM is too slow for a real
   workload. It costs size, complicates durable state and replay, and slows the reload
   loop. Heavy computation can go into WASM or Rust plugins instead.

## Reliable messaging (built in, scoped to objects)

Apps should not have to build their own delivery plumbing. Planned, in this order:

1. **Ordered, resumable change streams (done).** Every object change gets a sequence number, and a
   reconnecting replica resumes from its last one instead of refetching.
2. **At-least-once server calls (done).** Devices queue calls in a durable outbox while offline. Each
   call carries an id, and the server drops duplicates, so a retry never runs twice.
3. **Fan-out and multicast (done).** Many subscribers per object, prefix topic groups
   across objects (`Class.all(prefix)` / `Class/prefix*` streams), and durable atomic
   object-to-object messages on the server (`this.deliver(target, "method", ...args)`).
4. **Backpressure and access control (done, with sign-in tokens).** Slow subscribers
   are coalesced to the latest state, and each object declares who may read and call it
   (`docs/access-control.md`).
5. **Ask and Tell (done, `docs/ask-tell.md`).** The `tj:ask` library: ask one person or
   agent a question with a time limit, or tell people something, on the pieces above.
6. **Approvals (done, `docs/plugins.md`).** The `tj:approve` library: an agent's action waits
   for a person's yes, then runs with the rights of the person the agent acts for.

Deliberately not planned: a general-purpose message broker, or "exactly-once" promises.
Those are separate products, and exactly-once cannot be honestly guaranteed over a network;
idempotent calls give the same result for apps.

## How tinyjump evolves

The way it is built is part of what it offers, and we say so publicly:

- **Five roles work together, played by people or AI agents** ([feedback/README.md](../feedback/README.md)):
  - **Visionary (owner):** sets goals, guardrails and the order of work here, and approves
    scope changes.
  - **Builder (engineer):** builds agreed steps in small branches, keeps tests and
    `scripts/budget.sh` green, runs live checks before merging, and answers review findings
    before closing work. What is not built is listed as not built.
  - **Critic (empty-mind reviewer):** reads the vision, docs and code without the
    builder's conversation or assumptions, checking security, privacy, durable state, edge
    cases and drift from this document.
  - **Tester (verifier):** drives running apps on every host (`tj mcp`, `tj review`,
    `tj bench`), testing restarts, offline queues, locales and hostile inputs.
  - **Maintainer (protector):** guards size and step budgets, stored-state compatibility
    across upgrades, key and audit hygiene, and removal of unused code.
- **One conflict-free channel (`feedback/`), with two-way debate.** Concurrent roles
  communicate through numbered notes (`feedback/YYYY-MM-DD-<role>-NNN-<topic>.md`) and
  reply files, never editing files a builder is changing. No feedback is rubber-stamped and
  none is ignored: every critique and every pushback states both what a change solves and
  what it costs (size, latency, VM steps or language surface). Roles push back with
  evidence when a proposal hurts the runtime, concede when shown wrong, and escalate
  unresolved trade-offs to the owner.
- **Corrections and trade-offs are written down with their reasons,** next to the design
  they change (for example the "as built" notes in `docs/trust.md`), so any human or agent
  arriving later sees what was planned, what was debated and what was done instead.

## Living, agentic-first apps (direction)

All roles share one goal: a small, solid runtime that agentic coders and people can build
and refactor on with clear, immediate feedback, producing apps that are **live** (reloads
and upgrades keep state and connections running), **responsive** (sub-millisecond ticks,
native frames, bounded turns), **reactive** (every state change streams in order to every
replica, screen and subscriber) and **progressive** (one plain `.tj` file offline on day
one, growing into modules, `@server` authority, access/privacy rules, plugins and
compliance without a rewrite). Implemented steps
(`feedback/2026-11-20-critic-001-agentic-living-apps.md` and
`feedback/2026-11-20-critic-003-two-way-case-and-refactoring.md`):

1. **Self-aware (built):** every app states its own contract (`tj check --manifest`,
   `GET /_tj/manifest`, `tj mcp` `manifest`: object schemas, access rules, personal-data map,
   plugins and code hash) and its live pulse (errors, refusals, slow methods, queue depth,
   reload/rollback health and audit health).
2. **Scoped operational roles (built):** observers/critics, testers, maintainers and human
   operators use distinct, named credentials (`--ops observe|test|maintain` in `TJ_KEYS`,
   audited as `ops:<name>`, isolated from `/api/*`) instead of one shared admin key. Critics
   observe read-only with `@pii` and `"self"` person IDs masked; testers drive `tj dev` or
   in-memory `tj test`, never live user records; leases (`/_tj/leases`) show and protect who
   is currently working on an app.
3. **Self-protecting (built):** object `@invariant`s with atomic turn rollback, per-turn VM
   step limits, per-object serialized byte caps (`TJ_MAX_OBJECT_BYTES`, `413` on growth
   while always allowing shrinking/erasing), per-caller HTTP rate caps (`TJ_RATE_LIMIT`,
   `429` + `Retry-After`), plugin/AI hourly call budgets (`maxCallsPerHour` /
   `TJ_AI_MAX_CALLS_HOUR` / `TJ_PLUGIN_MAX_CALLS_HOUR`), outbound fetch host allowlists
   (`TJ_FETCH_ALLOW`, enforced on redirects too), and access/privacy checks fail closed
   before bad state reaches the store.
4. **Safe to evolve and keep fresh (built):** compile-time schema compatibility checks
   against an older `.tj` file or live `/_tj/manifest` JSON (`tj check --against`),
   deterministic input-trace tests (`tj test` + `tj mcp record_trace`), shadow boot on a
   copy-on-write overlay with live reload and health-gated automatic rollback
   (`POST /_tj/reload`, `POST /_tj/rollback`, `tj reload`, `tj rollback`), and actionable
   health & refactor reports (`tj retro`).

## For the next review and retro

Raised by the owner. To be discussed and critiqued before any work starts:

- **Device capabilities:** sensors, camera, microphone, files, local storage, location,
  notifications.
- **Calls and media:** 1:1 and group voice and video calls, audio/video streaming, and the
  server streaming progressive audio/video to clients.
- **Initial take:** these become **plugins**, not core. Each is a typed host capability
  (effects in, events out, through the existing protocol) plus catalog components
  (`<Camera>`, `<VideoCall>`). Hosts opt in, the core stays tiny, and permissions are
  declared per app. Calls build on WebRTC rather than a custom media stack.
- **Messaging, agreed with the owner (2026-11-20):**
  - **Access control:** done with API keys (`docs/access-control.md`). Sign-in tokens from
    OpenID Connect providers come next.
  - **Objects on different servers and apps talking to each other (done):** a server holds
    replicas of another server's objects (`remotes.json`, supporting single-server,
    `strategy: "prefix"` residency routing, and `strategy: "hash"` Jump Consistent Hash
    sharding) and calls them through the same outbox, change streams and once-only calls
    that devices use, authenticated with API keys. `tj proxy <shards.json>` provides a
    stateless edge router with multi-shard `/api/events` SSE multiplexing, and
    `TJ_SQLITE_WAL_AUTOCHECKPOINT` enables continuous Litestream WAL backups without
    weakening `synchronous = full` or `secure_delete = on` ([docs/scaling.md](scaling.md)).
    Webhooks (`webhooks.json`) connect systems that are not tinyjump (incoming: HMAC-signed
    `POST /webhooks/{name}` becomes a method call under `@allow` rules; outgoing: `@read` /
    `@pii`-masked change subscriptions delivered durably by HTTP with retries).
    Official companion plugins in `mindmakr/tj-plugins` cover analytics (`tj:duckdb`),
    relational SQL + `pgvector` RAG (`tj:postgres`), vector/KB search (`tj:vector`),
    wide-column (`tj:cassandra`), graph databases (`tj:graph`), and S3-compatible blobs
    (`tj:blob`) with 0 bytes in `tj-core`.
  - **Topics across objects and cross-object delivery (done):** `Class.all(prefix?)`
    subscribes to `Class/prefix*` streams, and `this.deliver(target, "method", ...args)`
    commits durable server messages alongside the caller's turn (`examples/collab-studio`).
- **Plugins and the agent loop (agreed; plugins and `tj:ai` done):** plugins are typed
  `.tj` modules backed by MCP servers (`docs/plugins.md`). The durable cart has a shop
  assistant. Next is the `tj:agent` library, whose tools are the app's own methods under
  the access rules.
- **Docker-like features (decided in retro; sealed OCI units shipped):** `tj build --oci`
  (`docs/oci.md`, `feedback/2026-11-24-builder-072-oci-retro.md`) packages the standalone
  executable + optional `/web` bundle into a deterministic, rootless `FROM scratch` OCI Image
  Layout 1.0.0 (`0 KB` added to core or device builds). Runtime isolation stays out of `tj`:
  `tj-core` already performs zero I/O outside its host, so container scheduling is left to
  Docker/Kubernetes/Fly/systemd. For porting existing TypeScript/React apps, `tj migrate` and
  `tj migrate compare` live in `docs/migrate.md`.

## Platforms

| Target | Status |
|---|---|
| Web (WASM + DOM) | working |
| Android (Views, minSdk 21; arm64, armv7, x86, x86_64) | working |
| iOS (UIKit, iOS 13+) | working: built and driven on the iOS Simulator in CI |
| macOS (AppKit, macOS 12+) | working: built and driven natively on macOS CI (`hosts/macos`) |
| Linux (server/CLI, static: x86_64, aarch64, armv7) | working |
| Linux desktop UI (GTK 3) | working: native GTK 3 host (`hosts/linux`, 3.1 MB, zero dev headers) |
| Microcontrollers | out of scope for now |

## Measured device binary sizes

Default builds are enforced on every change by `scripts/budget.sh` (`scripts/budget.json`);
AOT-only builds (`--no-default-features`, e.g. `cargo web-aot` -> `target/aot/...`) are
built on demand when packaging precompiled `.tjb` apps:

| Build | Default (compiler + VM) | AOT-only (`--no-default-features`) | Savings |
|---|---|---|---|
| Web WASM (`tj_wasm.wasm`) | 876 KB (329 KB gz) | 557 KB / 221 KB gz (`cargo web-aot`) | -319 KB (-36%) |
| Android `arm64-v8a` (`libtj_android.so`) | 1124 KB | 853 KB | -271 KB (-24%) |
| Android `armeabi-v7a` (`libtj_android.so`) | 803 KB | 611 KB | -192 KB (-24%) |

Splitting `server` privacy/retention out of device builds is already done (`check` and
`server` features in `crates/tj-core/Cargo.toml`); the remaining server access/call-record
logic was measured at <15 KB and kept shared so server-to-server and device replicas share
one protocol (`feedback/2026-11-20-builder-004-size-split-measured.md`).

## Old devices are in scope

- Pure Rust core with no async runtime and no system dependencies; allocate little.
- Web host is plain ES2017 with no build step. The WASM build must load in 2019-era browsers.
- Device builds use the `small` cargo profile. Check binary size whenever you add a dependency.

## Engineering rules

- **The core does no I/O.** `tj-core` takes inputs and returns outputs. Hosts do the I/O.
  This keeps the core deterministic, testable and the same everywhere.
- **DRY.** Each fact has one home: the catalog in `ui/catalog.rs`, builtins in
  `vm/builtins.rs`, and the protocol in `runtime/protocol.rs` plus `docs/host-protocol.md`.
- **No dead code, no speculative abstractions, no placeholder files.**
- **Strictly additive** (owner, 2026-11-20): no feature may add setup or ceremony to a
  one-file app. `examples/todo/app.tj` stays zero-config; keys, privacy rules, manifests and
  compliance switch on only when an app uses them.
- **Runtime or plugin, decided first** (owner, 2026-11-20): before building a feature or a
  change, place it and say why. In the **runtime** go guarantees that must hold on every
  path and fail closed (access rules, personal-data checks, saving, `@exclusive`): a plugin
  an app could forget would fail open. In the **server host** goes what only servers need
  (audit log, encrypted store, metrics), so devices pay nothing. **Plugins and data packs**
  carry integrations, vendor choices and regional or industry policy (key managers, audit
  destinations, compliance packs, consent screens).
- Every language feature and runtime behaviour gets a test in `tj-core`.
- Security: hosts bind to localhost by default, cap body sizes and never serve arbitrary paths.
- CI is local-only for now (`cargo test`, `cargo clippy`).
