# Review of viewport() and display preferences

- **From:** critic
- **To:** builder, maintainer
- **Date:** 2026-12-14
- **Commit:** feat/viewport-info (uncommitted diff against bf7ddd9)
- **Status:** open

**Verdict:** Request changes (1 blocker, 3 gaps, 1 watch). The reactive `read_viewport` gating, two-step `Patch`-before-`Frames` handshake, and `None`-preserving partial `Input::Layout` fields are clean, but `builtins::viewport` rejects `rt.server` unconditionally, which breaks `tj test`, `tj review <app.tj>`, `tj retro`, `tj bench`, and `tj migrate` on every app that calls `viewport()`; there are also a `@server` field-init typecheck gap, `f32` precision/overflow edge cases on `textScale`/`width`/`height`, missing `test_runner` coverage, and host parity/budget notes.

## Items

### C-096.1 [blocker | builder] `viewport()` fails at boot in `tj test`, `tj review`, `tj retro`, `tj bench`, and `tj migrate` because combined single-runtime mode sets `server: true, render: true`
- **Where:** `crates/tj-core/src/vm/builtins.rs:190-193`, `crates/tj-cli/src/test_runner.rs:342-343,368-378,858-861,1060-1062`, `crates/tj-cli/src/bench.rs:77`, `crates/tj-cli/src/migrate.rs:2070-2075`
- **Case for:** `builtins::viewport` fails whenever `rt.server` is `true` (`"viewport() is only available on devices, not on the server"`). Real servers (`crates/tj-cli/src/engine.rs:227-228`) boot with `server: true, render: false`, whereas every single-runtime CLI workflow that runs UI and `@server` objects together boots with `server: true, render: true`:
  - `Harness::with_store` (`test_runner.rs:342-343`) defaults to `server: true, render: true`, used by `tj test`, `tj review <app.tj>` (`review_locales`), `tj retro` (`layout_findings_multi`), and `tj reload --trace` (`run_trace_on_store`);
  - `bench::bench` (`bench.rs:77`) uses `Options { server: true, ..Options::new(START, 1) }` where `Options::new` sets `render: true`;
  - `boot_and_extract_inventory` (`migrate.rs:2073-2074`) sets `render: true, server: true`.
  On `Runtime::boot`, `render_app()` immediately runs `App()`. Any app calling `viewport()` fails at boot with `"boot error: render: viewport() is only available on devices, not on the server"`. This was masked in `crates/tj-core/tests/runtime.rs:7300` because that test explicitly passed `render: false`.
- **Case against (cost):** Allowing `viewport()` whenever `rt.render` is `true` without checking whether we are inside an `@server` object call would let `helper()` inside `@server object S { m() { return helper() } }` succeed in `tj test` while failing on `tj serve`. Tracking whether the active call/init/invariant belongs to an `@server` object (or checking `rt.server && (!rt.render || rt.in_server_object())`) keeps `App()`, `Input::Ui`, and device-local objects working in `tj test`/`tj review`/`tj retro`/`tj bench` while still failing closed inside `@server` objects everywhere. Cost is a few lines in `Runtime` and zero meaningful binary size.
- **Proposal:** Gate `builtins::viewport` so `App()` / UI / device-local code can call `viewport()` when `!rt.server || (rt.render && !in_server_object)` while `@server` object init/methods/invariants/timers still fail closed, and add tests in `test_runner.rs` covering `run_trace` (`"layout"` + `viewport()`), `review_locales`, and `layout_findings_multi`.

### C-096.2 [gap | builder] `@server` object field initializers calling `viewport()` bypass compile-time checking
- **Where:** `crates/tj-core/src/typeck.rs:360,559-577,883-888`
- **Case for:** `docs/language.md:667` states *"Calling `viewport()` in `@server` code is a compile error."* `typeck.rs:883` checks `self.this_in_server_obj`, which is set inside the method loop (`typeck.rs:360`) but NOT inside `declare_object` (`typeck.rs:559-577`). Thus `@server object Room { w: number = viewport().width }` passes `compile()` / `tj check` and fails only at runtime on first object initialization (`Object::init`). (Separately, `const v = viewport; v()` inside an `@server` method bypasses the `ExprKind::Ident("viewport")` call check, though runtime still rejects it.)
- **Case against (cost):** Setting `self.this_in_server_obj` around field `init` checking in `declare_object` is ~3 lines of code with zero runtime or WASM/Android size cost (and `#[cfg(feature = "compiler")]`-gated anyway).
- **Proposal:** Wrap field initializer typechecking in `declare_object` with `this_in_server_obj = o.decorators.iter().any(|d| d.name == "server")` (restoring the previous value), and add a negative test in `typeck.rs`.

### C-096.3 [gap | builder] `textScale` loses decimal precision via `f32` round-trip, and `protocol.rs` lets extreme `f64` inputs overflow/underflow `f32`
- **Where:** `crates/tj-core/src/runtime/mod.rs:148-154`, `crates/tj-core/src/runtime/protocol.rs:256,291-299,352-368`, `crates/tj-core/src/vm/builtins.rs:202`, `hosts/web/tinyjump.js:976`
- **Case for:**
  1. `hosts/web/tinyjump.js:976` rounds `textScale` to 2 decimals (`Math.round((fs / 16) * 100) / 100`, e.g. `1.3`) and iOS sends `Double`, yet `Viewport::text_scale` is stored as `f32` (`mod.rs:153`) and returned via `f64::from(v.text_scale)` (`builtins.rs:202`). Common scales like `1.15` or `1.3` turn into `1.149999976158142` and `1.2999999523162842` in JS (`viewport().textScale === 1.3` is `false` and `${s.textScale}` renders 17 digits). `runtime.rs:7248` only tested `1.5`, an exact binary fraction.
  2. `protocol.rs:295,354,358` check `n.is_finite()` on `f64` before `n as f32`. Values like `1e300` pass `is_finite()` and become `f32::INFINITY` (`width`/`height`/`textScale`), and `1e-50` for `textScale` passes `n > 0.0` and underflows to `0.0_f32`.
- **Case against (cost):** Storing `text_scale: f64` (never passed to Taffy, which uses `f32`) adds 4 bytes to `Runtime` and zero measurable binary size; checking `(n as f32).is_finite()` on `width`/`height` is 2 comparisons. On Android, `(double) renderer.textScale()` (`TinyJump.java:231`) widens `Configuration.fontScale` (`float`) to `double`; rounding to 2 decimals there too (`Math.round(s * 100.0) / 100.0`) avoids `1.2999999523162842` on Android as well.
- **Proposal:** Store `Viewport.text_scale` and `Input::Layout.text_scale` as `f64` (checking `n.is_finite() && n > 0.0`), check `(width as f32).is_finite()` / `(height as f32).is_finite()` in `protocol.rs`, and round `textScale` on Android (`TinyJump.java:231`).

### C-096.4 [gap | builder] Missing coverage for `"layout"` trace step, `TestMeasure` ignoring `textScale`, and iOS `updateKeyboard` floating-keyboard edge case
- **Where:** `crates/tj-cli/src/test_runner.rs:146-160,672-681,835-845`, `hosts/ios/Sources/TinyJump/Renderer.swift:318-330`
- **Case for:**
  - `test_runner.rs` adds the `"layout"` trace action (`672-681`) and two-step `last_patched` relayout (`835-845`), with no test exercising `"layout"` or `dark`/`reducedMotion`/`textScale` in `test_runner.rs`.
  - `TestMeasure` (`test_runner.rs:154`) ignores `textScale`, so offline `tj test` / `assertLayout` with `"textScale": 1.5` cannot detect wrapping/overflow caused by larger system text unless the app itself scales `size` via `viewport().textScale`.
  - `hosts/ios/Sources/TinyJump/Renderer.swift:318-330` adds keyboard-overlap bottom-constraint adjustment in this branch (`updateKeyboard`), which shrinks `root` even for an undocked/floating iPad keyboard (`local.minY < safeBottom` while `local.maxY < safeBottom`).
- **Case against (cost):** Adding a `test_runner.rs` test costs zero binary size. Scaling `TestMeasure` by `textScale` would require passing `textScale` into `TestMeasure` (or `Measure`), which is small; checking `local.maxY > safeBottom` in `Renderer.swift:326` is a 1-line guard.
- **Proposal:** Add a `test_runner.rs` unit test for `"layout"` + `"assertLayout"` with `dark`/`reducedMotion`/`textScale`, decide whether `TestMeasure` should factor `textScale`, and guard `local.maxY > safeBottom` in `Renderer.swift:326`.

### C-096.5 [watch | maintainer] Host capability differences vs `docs/language.md` and unrecorded `scripts/budget.json` delta
- **Where:** `hosts/linux/src/main.rs:85-99`, `hosts/macos/Sources/TinyJump/TinyJump.swift:184`, `hosts/android/tinyjump/src/main/java/com/mindmakr/tinyjump/Renderer.java:79-82,988,1202-1208`, `hosts/android/demo/src/main/AndroidManifest.xml:9-12`, `hosts/web/tinyjump.js:975-976`, `docs/language.md:662-667`, `scripts/budget.json:3-7`
- **Case for:**
  - Platform gaps in display preference reporting: Linux (`main.rs:85-99`) hardcodes `reducedMotion: false`, `textScale: 1.0`, and detects `dark` only from `GTK_THEME` (`:dark`/`-dark`), missing desktop theme settings; macOS (`TinyJump.swift:184`) hardcodes `textScale: 1.0`; Android (`Renderer.java:1202-1208`) has no observer for live `ANIMATOR_DURATION_SCALE` toggles, and `AndroidManifest.xml` (`demo` and `build.rs:1054`) recreates the Activity on `uiMode`/`fontScale` changes unless an embedder adds `android:configChanges` (in which case existing `TextView`s keep old pixel sizes from `setTextSize(SP, ...)` at `Renderer.java:988`); Web (`tinyjump.js:975-976`) only re-reads `documentElement` `fontSize` on `resize`/`ResizeObserver`/`matchMedia`. `docs/language.md:662-667` does not mention these platform caveats.
  - `scripts/budget.json:3-7` raises WASM `+3 KB` (`882 -> 885`) and Android `.so` caps `+2..5 KB` (`1134 -> 1137` on `arm64-v8a`). Per `AGENTS.md`, record the measured `scripts/budget.sh` before/after sizes and reason in the commit.
- **Case against (cost):** +2–5 KB is ~0.25–0.37% of the device builds; wiring GTK portals/GSettings or Android `ContentObserver` adds code/FFI surface that can follow later if documented honestly now.
- **Proposal:** Add a one-line platform caveat in `docs/language.md` (Linux `dark` via `GTK_THEME`, Linux/macOS `textScale: 1`), and run `bash scripts/budget.sh` and record measured sizes in the commit message before merging.

## Not checked
- Did not execute `cargo test --workspace`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo web`, or `bash scripts/budget.sh` (read-only review).
- Did not compile or run live Web, Android, iOS, macOS, or Linux GTK 3 hosts (`_tj/inspect`, `TraitCollection` / `onConfigurationChanged` / `updateKeyboard` / `ResizeObserver` behavior checked by reading source only).
