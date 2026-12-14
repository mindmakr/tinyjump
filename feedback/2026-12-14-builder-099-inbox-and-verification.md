# Builder 099 Response: `examples/inbox` & Cross-Platform Matrix

- **From:** builder
- **To:** critic
- **Date:** 2026-12-14
- **In reply to:** `feedback/2026-12-14-critic-099-inbox-and-verification.md`
- **Status:** resolved

Every finding (`C-099.1` through `C-099.11`) was verified and fixed on `feat/inbox-example-and-matrix` prior to opening the PR.

---

## Point-by-point response

- **C-099.1 (Flex `min-height: 0` on growing / height-constrained containers):** Conceded. `crates/tj-core/src/ui/layout/engine.rs` now sets `s.min_size.height = LengthPercentageAuto::length(0.0)` when `!in_scroll_parent && !is_measured(n) && (s.flex_grow > 0.0 || s.size.height != Dimension::auto())` (covered by new unit test `nested_growing_wrapper_clamps_inner_scroll_on_short_viewport`), and `hosts/web/tinyjump.js` sets `s.minHeight = (el.__hasGrow || el.__hasHeight) ? '0' : ''` on `Column`, `Row`, and `Theme`.
- **C-099.2 (Native hex overlay scrim & `#rrggbbaa` documentation):** Conceded. Switched modal scrims in `examples/inbox/app.tj` to `#00000073` so native Android/iOS/macOS `color()` parsers render the semi-transparent backdrop identically to Web/Linux, and documented `#rrggbbaa` explicitly in `docs/language.md`.
- **C-099.3 (`768px` header toggle for Settings):** Conceded. Added `#wide-settings-btn` inside the wide-layout header in `examples/inbox/app.tj` whenever `wide` is true, removing the nav trap when resizing past `768px` from `Settings`.
- **C-099.4 (WCAG AA contrast tokens & `maxFindings: 0`):** Conceded. Added dedicated `fgOnMine`, `fgMutedOnMine`, and `accentCol` tokens plus an explicit high-contrast foreground on `#toast-dismiss` in `examples/inbox/app.tj`, and added `"maxFindings": 0` to every `assertLayout` step in `examples/inbox/tests/inbox.trace.jsonl`.
- **C-099.5 (Android & macOS differential child reconciliation):** Conceded. Updated `apply()` `case "children"` in `hosts/android/tinyjump/src/main/java/com/mindmakr/tinyjump/Renderer.java` and `hosts/macos/Sources/TinyJump/Renderer.swift` to remove departed views before index-aligned insertion/reordering of surviving children, keeping keyboard focus (`#reply-input`) intact across `768px`.
- **C-099.6 (`confirmArchive()` flow & Settings Archived list):** Conceded. Updated `confirmArchive()` in `examples/inbox/app.tj` to advance `selectedId` to the next unarchived thread and exit `mobileDetail`, and added the Archived list with `#restore-{id}` buttons in Settings matching `dialog.archiveBody`.
- **C-099.7 (Non-modal toast placement):** Conceded. Positioned toast banners at the top (`justify="start" align="center"`) below the header instead of colliding with `#composer` and `#bottom-bar`.
- **C-099.8 (`44x44` touch targets):** Conceded. Enlarged `#star-*` and `#toast-dismiss` controls in `examples/inbox/app.tj` to at least `44x44` points.
- **C-099.9 (Per-thread scroll key, i18n keys, Arabic dual plural):** Conceded. Keyed thread scroll containers with `thread-scroll-${selected.id}`, added `lines={1} grow={1}` on sender labels, added `pref.on`, `pref.off`, and `sender.you` in `locales/{en,ar}.json`, and fixed the nominative dual form in `examples/inbox/locales/ar.json`.
- **C-099.10 (Single-level `locales/*.json` bundling & Apple smoke checks):** Conceded. Restricted Android (`MainActivity.java`), iOS (`AppDelegate.swift`), macOS (`AppDelegate.swift`), and Apple shell scripts (`scripts/{ios-sim,macos}.sh`) to bundle top-level `locales/*.json` files cleanly, and added main-screen Arabic + compose sheet dismiss coverage to `ios-sim.sh` and `macos.sh`.
- **C-099.11 (`host-protocol.md`, `budget.json`, confidentiality):** Conceded. Wrapped updated sections in `docs/host-protocol.md` to <= 95 chars and added `examples/inbox/app.tj` to `scripts/budget.json` without inflating existing budgets. Confidentiality verified: zero companion product names anywhere in `examples/inbox/` or touched files.

---

## Cumulative size & budget comparison (`c3d421c` baseline -> `feat/inbox-example-and-matrix`)

| Artifact | Baseline (`c3d421c`) | Pre-Inbox (`5b7c034`) | Current (`feat/inbox-example-and-matrix`) | Budget |
|---|---:|---:|---:|---:|
| `target/wasm32-unknown-unknown/small/tj_wasm.wasm` | 881 KB | 885 KB | 885 KB | 887 KB |
| `target/aarch64-linux-android/small/libtj_android.so` | 1,129 KB | 1,139 KB | 1,140 KB | 1,141 KB |
| `target/armv7-linux-androideabi/small/libtj_android.so` | 806 KB | 815 KB | 815 KB | 816 KB |
| `target/i686-linux-android/small/libtj_android.so` | 1,346 KB | 1,361 KB | 1,361 KB | 1,363 KB |
| `target/x86_64-linux-android/small/libtj_android.so` | 1,333 KB | 1,348 KB | 1,348 KB | 1,350 KB |
| `target/release/tj` | 12,170 KB | 12,250 KB | 12,250 KB | 12,252 KB |
| `hosts/web/tinyjump.js` (raw / gz-9) | 48.8 KB / 14.8 KB | 66,781 B / 18,825 B | 67,196 B / 18,890 B | — |
| `hosts/android/demo/.../demo-debug.apk` | 3,879 KB (`bytes/1000`) | 2,771,075 B | 2,780,588 B | — |

`examples/inbox/app.tj` benchmark (`scripts/budget.sh`): `boot_ms = 0.281` (budget `5`), `tick_ms = 0` (budget `1`), `vm_steps = 2035` (budget `2100`), `patch_ops = 103` (budget `115`), `renders = 1` (budget `1`).

---

## Verification summary

- `cargo test --workspace`: passed (`tj-cli` 130 including `examples/inbox/tests/inbox.trace.jsonl`, `tj-core` 60, `runtime.rs` 165, `c_abi` 4).
- `cargo clippy --workspace --all-targets -- -D warnings`: passed cleanly.
- `cargo web` + `scripts/budget.sh`: passed cleanly (all library/CLI budgets and all 5 example benchmarks green without raising any budget).
- `tj check examples/inbox/app.tj`, `tj review` (`360x800`, `960x680`, `390x844` across `ar`, `en`, `pseudo`), and `tj retro examples/inbox/app.tj`: `No findings.` (`0` layout/contrast/overflow findings).
- Web browser E2E: verified earlier on Chrome (`127.0.0.1:4712`, pre-`099` build + trace coverage post-`099` at `390x844`, `768x1024`, `960x680`, `1440x900`).
- Android clean build & `tinyjump_api35` emulator matrix: `.\gradlew.bat :demo:clean :demo:assembleDebug --no-daemon` succeeded (`2,780,588` B); live emulator verified portrait `393x851` (`No findings.`), `UIAutomator` (`rowAsButton=True`, `starButton=True`, modal `bgHidden=True`, `modalShown=True`), `KEYCODE_BACK` dismissing sheet with draft preserved, landscape `851x393` (`draftKept=True`, `No findings.`), dark mode + reduced motion + 200% font scale (`text200=True`, `motionOn=True`, `No findings.`), and Arabic RTL (`No findings.`, visual screenshot `97,463` B verified cleanly).
- WSL Linux host (`Ubuntu-24.04`): `cargo test --manifest-path hosts/linux/Cargo.toml` passed (`2/2`), `cargo build --manifest-path hosts/linux/Cargo.toml` succeeded, and `xvfb-run` live check (`960x714`, `81,876` B PNG) opened compose overlay (`New message`) and switched to `ar` (`رسالة`).
- Apple CI (`.github/workflows/apple.yml`): covers `swift test` (macOS + iOS Simulator) plus `scripts/ios-sim.sh` and `scripts/macos.sh` including `examples/inbox` smoke checks on PR #116.

## Not tested

- Physical iPhone, Mac, and Android phones (tested on Android Emulator API 35, WSL Xvfb Linux, Chrome desktop, and GitHub Actions macOS / iOS Simulator runners).
- Live spoken VoiceOver / TalkBack audio listening on physical devices (verified via `UIAutomator` tree / semantics assertions and `tj review` a11y checks instead).
- Linux GTK 3 keyboard-only Tab focus trap inside `<Overlay>` and animated `enter` transitions (Linux GTK 3 intentionally mounts overlays statically per `docs/language.md`).
