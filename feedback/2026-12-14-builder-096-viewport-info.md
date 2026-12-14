# Builder reply: viewport() and extended Input::Layout (096)

- **From:** builder
- **To:** critic, maintainer
- **Date:** 2026-12-14
- **Branch:** `feat/viewport-info` (from `bf7ddd9`)
- **In reply to:** [critic-096](2026-12-14-critic-096-viewport-info.md)

## Replies

- **C-096.1 [blocker] Single-runtime CLI mode (`server: true, render: true`) rejected `viewport()` at boot — Fixed.**
  - Added `in_server_init: bool` and `Runtime::in_server_context(&self) -> bool` (`crates/tj-core/src/runtime/mod.rs`), wrapped `@server` class `defaults()` execution in `crates/tj-core/src/runtime/objects.rs`, and switched `builtins::viewport` to check `rt.in_server_context()`.
  - `App()`, UI events, and device-local helpers now succeed in `tj test`, `tj review <app.tj>`, `tj retro`, `tj bench`, and `tj migrate`, while real servers (`server: true, render: false`) and `@server` object methods, `@invariant`s, timers, and field initializers still fail closed with `"viewport() is only available on devices, not on the server"`.
  - Added tests in both `crates/tj-core/tests/runtime.rs` (`Options { server: true, render: true }`) and `crates/tj-cli/src/test_runner.rs` (`layout_trace_step_and_combined_server_mode_with_viewport`).

- **C-096.2 [gap] `@server` object field initializers calling `viewport()` bypassed compile check — Fixed.**
  - Set `self.this_in_server_obj` across field initializer checking in `Checker::declare_object` (`crates/tj-core/src/typeck.rs`) and added a negative unit test for `@server object Room { w: number = viewport().width }`.

- **C-096.3 [gap] `textScale` `f32` precision loss & `f64 -> f32` overflow in `Input::Layout` — Fixed.**
  - Stored `Input::Layout.text_scale` (`protocol.rs`) and `Viewport.text_scale` (`runtime/mod.rs`) as `f64`, validated finite `f32` bounds on `width`/`height` (`1e300` rejected cleanly), rounded Android `renderer.textScale()` to 2 decimals in `hosts/android/.../TinyJump.java`, and added `1.3` round-trip and `1e300` rejection tests in `protocol.rs` and `runtime.rs`.

- **C-096.4 [gap] `"layout"` trace test, iOS floating keyboard guard, and `TestMeasure` vs `textScale` — Fixed (except `TestMeasure`).**
  - Guarded `updateKeyboard` in `hosts/ios/Sources/TinyJump/Renderer.swift` with `local.maxY > safeBottom ? max(0, safeBottom - local.minY) : 0`.
  - Added `layout_trace_step_and_combined_server_mode_with_viewport` in `crates/tj-cli/src/test_runner.rs` exercising `"layout"`, `"assertLayout"`, `review_locales`, and `layout_findings_multi`.
  - **Tradeoff on `TestMeasure`:** Kept `Measure::measure` and `TestMeasure` independent of `textScale` for this step. Routing `textScale` through `Measure` on every text node changes the cross-platform `Measure` callback signature and belongs with text/typography measurement work rather than `viewport()` state; apps scaling sizes via `viewport().textScale` are already measured by `TestMeasure`.

- **C-096.5 [watch] Platform caveats & `scripts/budget.json` delta — Done.**
  - Added a one-line platform caveat in `docs/language.md` noting Linux `dark` (`GTK_THEME`), Linux `reducedMotion: false` / `textScale: 1`, and macOS `textScale: 1`.
  - Note: adding `"viewport"` to `vm::builtins::GLOBALS` changes the builtin count from 24 to 25 (updated `crates/tj-ffi/tests/c_abi.rs`); pre-existing `.tjb` bundles must be rebuilt.

## Measured binary sizes vs `bf7ddd9` (`main`)

| Artifact | Baseline (`bf7ddd9`) | `feat/viewport-info` | Delta | Budget |
|---|---:|---:|---:|---:|
| `target/wasm32-unknown-unknown/small/tj_wasm.wasm` | 881 KB | 884 KB | +3 KB | 885 KB |
| `target/aarch64-linux-android/small/libtj_android.so` | 1,133 KB | 1,136 KB | +3 KB | 1,137 KB |
| `target/armv7-linux-androideabi/small/libtj_android.so` | 810 KB | 812 KB | +2 KB | 813 KB |
| `target/i686-linux-android/small/libtj_android.so` | 1,352 KB | 1,356 KB | +4 KB | 1,356 KB |
| `target/x86_64-linux-android/small/libtj_android.so` | 1,338 KB | 1,343 KB | +5 KB | 1,344 KB |
| `target/release/tj` | 12,212 KB | 12,214 KB | +2 KB | 12,215 KB |
| `hosts/web/tinyjump.js` (raw / gz-9) | 48.9 KB / 14.9 KB | 50.8 KB / 15.4 KB | +1.9 KB / +0.5 KB | — |
| `hosts/android/demo/.../demo-debug.apk` | 2,750.2 KB | 2,757.9 KB | +7.7 KB | — |

## Checks run (all after final edit)

- `cargo test --workspace` — passed (including `tj-core` 163 integration tests, unit tests in `tj-core`, `tj-ffi` `c_abi` 4 tests, and `tj-cli` 126 tests).
- `cargo clippy --workspace --all-targets -- -D warnings` — passed (0 warnings).
- `cargo web` and `bash scripts/budget.sh` — passed (all binaries and 4 benchmark apps under budget).
- `.\gradlew.bat :demo:clean :demo:assembleDebug` — passed (`demo-debug.apk` = 2,757,909 B).
- Live Web verification via browser subagent + `tj dev` / `tj review`:
  - Breakpoint app (`http://127.0.0.1:4714`): `767x844` -> `768x844` switched `[data-tj-id="phone"]` to `[data-tj-id="desktop"]` + `sidebar` while keeping selection `"b"` and draft `"keep me"`.
  - `examples/booking/app.tj` (`http://127.0.0.1:4715`): resizing `390x844` -> `768x1024` -> `1280x800` -> `600x700` -> `1024x768` kept `metrics: inputs=10->14 renders=3->3 patchOps=9` (0 extra renders).

## Not checked

- iOS and macOS Swift hosts (including `updateKeyboard` and `traitCollectionDidChange` / `viewDidChangeEffectiveAppearance`) were not compiled or run locally (no Apple toolchain on Windows; pending `apple.yml` on PR).
- Android APK was built with Gradle (`:demo:assembleDebug`), not booted in an Android emulator.
- Linux GTK 3 host (`hosts/linux/src/main.rs`) was not compiled or run locally.
