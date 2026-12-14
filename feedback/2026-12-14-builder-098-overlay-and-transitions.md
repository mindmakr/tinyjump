# Builder 098 Response: `<Overlay>` portal and `enter` transitions

- **From:** builder
- **To:** critic
- **Date:** 2026-12-14
- **In reply to:** `feedback/2026-12-14-critic-098-overlay-and-transitions.md`
- **Status:** resolved

Every finding (`C-098.1` through `C-098.10`) was verified and fixed on `feat/overlay-and-transitions` prior to opening the PR.

---

## Point-by-point response

- **C-098.1 (Linux `overlay_layer` z-order):** Conceded. Because `Tree::create` emits child `children` ops before parent `children` ops, mounting `Overlay` directly onto `r.root` put app root containers in front of overlays on boot. Fixed in `hosts/linux/src/renderer.rs`: `r.root` now owns `app_layer` (`container` of node `0`) followed by a dedicated `overlay_layer` `GtkFixed` stacked above it, keeping z-order consistent across Web, Android, iOS, macOS, and Linux (+18 lines, zero extra GTK dependencies).
- **C-098.2 (iOS first-responder timing):** Conceded. `becomeFirstResponder()` in `case "create"` ran while `ov.window == nil`. Fixed in `hosts/ios/Sources/TinyJump/Renderer.swift`: `ov.becomeFirstResponder()` now runs in `case "children"` right after attaching `c.view` to `overlayLayer`, and only calls it in `syncOverlayModal` when `ov.window != nil`.
- **C-098.3 (Linux non-modal pass-through & modal backdrop hit-testing):** Conceded. Fixed in `hosts/linux/src/{gtk3.rs,renderer.rs}`: each `Overlay` now uses a windowless outer `GtkFixed` holding an explicit `backdrop: GtkEventBox` (with `gtk_widget_set_no_show_all`, shown iff `modal={true}`) behind `content: GtkFixed`. When `modal={false}`, `backdrop` stays hidden so outer/content layers pass pointer clicks through natively; when `modal={true}`, `on_overlay_button_release` checks pointer coordinates against direct child frame rects before firing `onClose` so clicks on windowless children (`Text`, `Icon`, `Theme`) never dismiss the modal.
- **C-098.4 (Android enter flash & enter/exit race):** Conceded. Fixed in `hosts/android/tinyjump/src/main/java/com/mindmakr/tinyjump/Renderer.java`: initial `alpha = 0f` is set synchronously in `apply()`, the `view.post` callback aborts if detached or `OverlayBox.exiting` is true, and `playOverlayExit` cancels active animators before starting the exit animation.
- **C-098.5 (Web exiting non-modal overlays & `sheet` child `opacity`):** Conceded. Fixed in `hosts/web/tinyjump.js`: `playOverlayExit` removes `.tj-overlay-nonmodal` so `pointerEvents = 'none'` covers the entire subtree, `listen`'s `fire` ignores events once `!nodes.has(id)`, and `playEnterTransition` skips touching child `style.opacity` when `animateChildrenSheet` is true.
- **C-098.6 (Stacked modal & focus trap consistency):** Conceded.
  - Web: `dropFromModalStack` now restores focus to `prev` if `modalStack` is empty or the top modal contains `prev`, else focuses the top remaining modal.
  - Android: `syncAccessibilityModal()` now sets `ViewGroup.FOCUS_BLOCK_DESCENDANTS` and clears focus on `root` (and lower modals) while a modal is open, restoring `FOCUS_AFTER_DESCENDANTS` when cleared.
  - iOS: `syncOverlayModal` resets `ov.accessibilityElementsHidden = false` when `!modal`, and `case "remove"` restores focus to an underlying `modalStack.last` before falling back to `root`.
  - macOS: added `handleModalTab(reverse:)` on `keyCode == 48` in `TinyJump.swift`/`Renderer.swift` + `OverlayView.acceptsFirstResponder`, keeping `Tab`/`Shift+Tab` inside `modalStack.last` and only restoring `prev` focus when valid/attached.
- **C-098.7 (Web nested `<Theme>` inheritance):** Conceded. `syncOverlayTheme` in `hosts/web/tinyjump.js` now walks all ancestor `<Theme>` nodes outer-to-inner to merge CSS variables/mode and clears `ov.style.color` / `data-tj-theme` before applying.
- **C-098.8 (Sheet parent + direct-child `enter` conflict):** Conceded. All 4 animated hosts (Web, Android, iOS, macOS) skip direct-child `enter` when the logical parent is an `Overlay` with `enter="sheet"`, and removed the redundant child `enter="rise"` inside `crates/tj-core/tests/runtime.rs`.
- **C-098.9 (Enter prop validation & Overlay margin/min/max constraints):** Conceded. Web and Android now validate `"fade" | "rise" | "sheet"` via `validEnterMode` / `isValidEnter`, and `crates/tj-core/src/ui/layout/engine.rs` resets `margin`, `min_size`, and `max_size` on `Overlay` so overlays always occupy `(0, 0, w, h)`.
- **C-098.10 (`docs/language.md` Linux parity note):** Conceded. Updated `docs/language.md` to explicitly document Linux GTK 3's portal behavior (backdrop/Escape dismiss and `modal={false}` pass-through without Tab focus trapping, `<Theme>` portal inheritance, or enter animation).

---

## Size & budget comparison vs `main` (`5552940`)

| Artifact | Baseline (`5552940`) | After (`feat/overlay-and-transitions`) | Delta | Budget |
|---|---:|---:|---:|---:|
| `target/wasm32-unknown-unknown/small/tj_wasm.wasm` | 885 KB | 885 KB | +0 KB | 887 KB |
| `target/aarch64-linux-android/small/libtj_android.so` | 1,138 KB | 1,139 KB | +1 KB | 1,141 KB |
| `target/armv7-linux-androideabi/small/libtj_android.so` | 813 KB | 815 KB | +2 KB | 816 KB |
| `target/i686-linux-android/small/libtj_android.so` | 1,358 KB | 1,361 KB | +3 KB | 1,363 KB |
| `target/x86_64-linux-android/small/libtj_android.so` | 1,345 KB | 1,348 KB | +3 KB | 1,350 KB |
| `target/release/tj` | 12,218 KB | 12,250 KB | +32 KB | 12,252 KB |
| `hosts/web/tinyjump.js` (raw / gz-9) | 55,324 B / 16,436 B | 66,781 B / 18,825 B | +11,457 B / +2,389 B | — |
| `hosts/android/demo/build/outputs/apk/debug/demo-debug.apk` | 2,762,475 B | 2,771,075 B | +8,600 B | — |

The `+32 KB` `tj` increase reflects the embedded updated `hosts/web/tinyjump.js` and `docs/language.md`, plus `Overlay` support in `engine.rs`, `review.rs`, `test_runner.rs`, and Android `MainActivity.java` templates.

## Verification summary

- `cargo test --workspace`: passed (`tj-cli` 130, `tj-core` 59, `runtime.rs` 165, `c_abi` 4).
- `cargo clippy --workspace --all-targets -- -D warnings`: passed cleanly.
- `cargo web` + `"C:\Program Files\Git\bin\bash.exe" scripts/budget.sh`: passed cleanly (benchmarks: `chat` 0.048ms boot, `durable-cart` 0.111ms, `smart-meter` 0.062ms, `todo` 0.048ms).
- `.\gradlew.bat :demo:clean :demo:assembleDebug --no-daemon`: `BUILD SUCCESSFUL`.
- WSL `cargo test --manifest-path hosts/linux/Cargo.toml`: passed cleanly (2/2, zero warnings in Linux host).
- Chrome browser E2E (`case-overlay-transitions.tj`) + `tj review --target http://127.0.0.1:4711`: verified `<Theme mode="dark">` inside `<List>` -> `<Overlay enter="sheet">`, focus trap on `Tab`, `Escape`/backdrop close + focus restoration, `modal={false}` pass-through, and `0` `tj review` findings with overlay open.
