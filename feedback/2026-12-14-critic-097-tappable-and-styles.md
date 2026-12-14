# Tappable Column/Row and style props (paddingX/Y, min/maxWidth, wrap, textAlign, opacity, shadow)

- **From:** critic
- **To:** builder
- **Date:** 2026-12-14
- **Commit:** 221850b (uncommitted working tree on `feat/tappable-and-styles`)
- **Status:** open

Core language/layout/diff/automation support is solid and well-scoped, with a few host-parity, nested-pressable, accessibility, and doc-claim gaps to fix before merging.

## Items

### C-097.1 [gap | builder] Disabled nested pressable containers leak taps to outer pressable containers on iOS, Android, and Linux
- **Where:** `hosts/ios/Sources/TinyJump/Renderer.swift:30,794`, `hosts/android/tinyjump/src/main/java/com/mindmakr/tinyjump/Renderer.java:1139`, `hosts/linux/src/renderer.rs:1170-1177`
- **Case for:** When a `<Column disabled={true} onPress={...}>` is nested inside a `<Row onPress={...}>`:
  - On **iOS** (`Renderer.swift:30`), `gestureRecognizer(_:shouldReceive:)` only stops at views with an **enabled** `UITapGestureRecognizer`, and `syncPressable` sets `tapRecognizer?.isEnabled = !disabled` (`794`). Tapping the disabled inner `Column` therefore passes through to the outer `Row`'s `onPress`.
  - On **Android** (`Renderer.java:1139`), `syncPressable` sets `n.view.setClickable(!disabled)` (unlike `Button`, which stays clickable when `setEnabled(false)` is called), so `FrameBox` stops consuming touch events when disabled and leaks taps to an outer pressable container.
  - On **Linux GTK3** (`renderer.rs:1170-1177`), `on_box_button_release` returns `G_FALSE` when `!is_box_pressable(ctx)` (which checks `!disabled`), causing GTK3 to propagate the button release up to any ancestor `GtkEventBox` and fire the outer `onPress`.
  - Meanwhile **Web** (`hosts/web/tinyjump.js:934`) and **`tj-core`** (`crates/tj-core/src/ui/tree.rs:79-83`, `crates/tj-core/src/runtime/mod.rs:621-622`) both stop at the inner pressable container and suppress/refuse the press instead of falling through.
- **Case against (cost):** Nesting a disabled pressable container inside another pressable container is uncommon, though realistic in list rows with disabled sub-cards/chips. Fixing it is ~1-3 lines per host with 0 KB binary impact.
- **Proposal:**
  - iOS: in `shouldReceive`, stop at `(cur as? PressableBoxView)?.isPressable == true` (matching `syncAccessibility` at line 221) instead of checking `tapRecognizer.isEnabled`.
  - Android: keep `n.view.setClickable(true)` when `pressable` is true (since `onClick` already guards `!disabled`, matching `Button`).
  - Linux: in `on_box_button_release`, if `ctx.events_map` contains `"onPress"` but `disabled` is true, return `G_TRUE` (consume without firing) instead of `G_FALSE`.

### C-097.2 [gap | builder] Linux GTK3 `on_box_button_release` fires `onPress` even when pointer is released outside the widget
- **Where:** `hosts/linux/src/renderer.rs:1170-1177`
- **Case for:** In GTK3, pressing mouse button 1 inside a `GtkEventBox` implicitly grabs the pointer until release. Dragging off the row and releasing outside still triggers `button-release-event` on that `GtkEventBox` and fires `onPress`. Every other host (Web `click`, iOS `UITapGestureRecognizer`, macOS `bounds.contains(pt)` at `hosts/macos/Sources/TinyJump/Renderer.swift:53-54`, Android `OnClickListener`) cancels the press when released outside.
- **Case against (cost):** Checking `(*event).x` / `(*event).y` against `0..w` and `0..h` (using `props_map` or `gtk_widget_get_allocated_width/height` or storing frame size in a small shared map) adds ~5 lines in `renderer.rs` and negligible size.
- **Proposal:** Check that `(*event).x >= 0.0 && (*event).y >= 0.0 && (*event).x < w && (*event).y < h` in `on_box_button_release` before calling `fire_if_allowed`.

### C-097.3 [gap | builder] iOS/macOS accessibility gaps on pressable containers (`accessibilityActivate`, `Icon`/`Image`/`Time`/`Format` names, macOS descendant fallback)
- **Where:** `hosts/ios/Sources/TinyJump/Renderer.swift:219-250,347-353,695-702,779-799`, `hosts/macos/Sources/TinyJump/Renderer.swift:71-73`
- **Case for:**
  1. **iOS VoiceOver activation with inner controls (`Renderer.swift:241-250`):** When a pressable row has inner interactive controls (`interactive` non-empty), `rowA11yElement` is a plain `UIAccessibilityElement` without an `accessibilityActivate()` override. VoiceOver double-tap synthesizes a tap at the center of `bounds`; if an inner `Button`/`Input`/`Toggle` sits near the center, VoiceOver activates the inner control (or hits `shouldReceive == false`) instead of firing the row's `onPress`.
  2. **iOS stale/missing labels (`Renderer.swift:224-226,347-353,695-702,779-799`):** `collect` ignores `sub.accessibilityLabel` on `IconView`/`UIImageView`, so a pressable row with only `<Icon label="Close" />` has `accessibilityLabel == nil`. Also `Time`/`Format` updates (`695-702`), `setLocale` (`347-353`), and `syncPressable` on inner pressable containers (`779-799`) do not call `refreshAncestorAccessibility`.
  3. **macOS unnamed button (`hosts/macos/Sources/TinyJump/Renderer.swift:67-73`):** `PressableView.accessibilityRole()` returns `.button`, while `accessibilityLabel()` returns `rowLabel ?? super.accessibilityLabel()`, which is `nil` when `label` is omitted. Because `crates/tj-cli/src/review.rs:131-133` considers descendant `<Text>` sufficient to name a pressable `Column`/`Row`, `tj review` passes while macOS VoiceOver sees an unnamed button.
- **Case against (cost):** Adding a small `UIAccessibilityElement` subclass with `accessibilityActivate` on iOS and collecting `accessibilityLabel` / child `Text` labels on macOS is ~20 lines of Swift and 0 KB in Rust/WASM/Android.
- **Proposal:** Subclass `UIAccessibilityElement` for `rowA11yElement` to call `onActivate` directly, collect `sub.accessibilityLabel` when `UILabel.text` is absent, call `refreshAncestorAccessibility` on `Time`/`Format`/`setLocale`/`syncPressable`, and fall back to descendant text in macOS `PressableView.accessibilityLabel()` (and refresh on child text updates).

### C-097.4 [gap | builder] `docs/language.md` claims "`radius` clips child views on every host", which is false on iOS/macOS with `shadow` and on Linux GTK3
- **Where:** `docs/language.md:527`, `hosts/ios/Sources/TinyJump/Renderer.swift:836`, `hosts/macos/Sources/TinyJump/Renderer.swift:885`, `hosts/linux/src/renderer.rs:855-857`
- **Case for:** `docs/language.md:527` promises "`radius` clips child views on every host". In reality:
  - On **iOS** (`Renderer.swift:836`) and **macOS** (`Renderer.swift:885`), `clipsToBounds`/`masksToBounds` is explicitly `(radius > 0 && shadowLvl <= 0)`, so setting `shadow` disables `radius` child clipping.
  - On **Linux GTK3** (`renderer.rs:855-857`), CSS `border-radius` on `GtkEventBox`/`GtkFixed` only rounds the container's own background/border and does **not** clip child widgets.
  - Agents following `docs/language.md` will assume rounded containers clip avatars/banners across all hosts and get unclipped corners when combining `radius` + `shadow` on Apple hosts or `radius` on Linux.
- **Case against (cost):** Supporting simultaneous `shadow` + child clipping on iOS/macOS requires a separate shadow wrapper layer or sublayer, and GTK3 clipping requires Cairo clip paths in `draw` signals. Documenting the exact limitation (or wrapping clip/shadow on Apple if desired) avoids surprising agents without complex host changes.
- **Proposal:** Either split shadow/clipping on iOS/macOS or qualify `docs/language.md:527` to state that `radius` clips children on Web, Android, and Apple hosts without `shadow` (and does not clip children on Linux GTK3).

### C-097.5 [gap | builder] Android `textAlign` alters vertical gravity (`CENTER_VERTICAL`), resets `Button` alignment to `VIEW_START`, and omits `requestLayout()`
- **Where:** `hosts/android/tinyjump/src/main/java/com/mindmakr/tinyjump/Renderer.java:992-1015` (and compare `hosts/linux/src/renderer.rs:520-524`)
- **Case for:**
  1. On Android (`Renderer.java:1004,1008`), `"left"` and `"right"` call `text.setGravity(Gravity.LEFT | Gravity.CENTER_VERTICAL)`. For multi-line `<Text>` or `<Column><Text height={80} textAlign="left">`, this unexpectedly vertically centers the text (whereas `"start"`, `"center"`, and `"end"` keep `Gravity.TOP`), and `CENTER_VERTICAL` stays stuck if `textAlign` is later changed back to `"start"` or `null`.
  2. `Button` (`Button extends TextView`) defaults to centered text; resetting `textAlign` to `null` hits `default:` (`TEXT_ALIGNMENT_VIEW_START`), left-aligning the `Button` label.
  3. `View.setTextAlignment(...)` alone only calls `invalidate()`, not `requestLayout()`, so dynamic `textAlign` updates (`"start"` -> `"center"`) on an already laid-out `TextView` may not re-align until another layout pass occurs.
  4. On Linux (`renderer.rs:520-524`), `textAlign` checks only `label_widget`, so `<Input textAlign="center" />` is ignored (works on Web, Android, iOS, macOS), and multi-line `GtkLabel`s do not call `gtk_label_set_justify` for per-line alignment.
- **Case against (cost):** Keeping `Gravity.TOP` (or preserving vertical gravity mask `text.getGravity() & Gravity.VERTICAL_GRAVITY_MASK`), falling back to `TEXT_ALIGNMENT_CENTER` for `Button`, and calling `text.requestLayout()` is ~5 lines of Java. Calling `gtk_entry_set_alignment` (one dlopen symbol) + `gtk_label_set_justify` on Linux is ~10 lines.
- **Proposal:** On Android, preserve vertical gravity (`(text.getGravity() & Gravity.VERTICAL_GRAVITY_MASK) | Gravity.LEFT`), reset `Button` to `TEXT_ALIGNMENT_CENTER`, and call `text.requestLayout()`. On Linux, consider `gtk_label_set_justify` for multi-line labels and `gtk_entry_set_alignment` for `Input` (or note the `Input` gap).

### C-097.6 [gap | builder] `Tree::find_for_event` walks past non-text interactive widgets (`Button` with `onPress={null}`, `Toggle`, `Input`) to an ancestor `onPress`
- **Where:** `crates/tj-core/src/ui/tree.rs:79-83`
- **Case for:** `find_for_event` walks up to an ancestor `onPress` whenever `found` itself has no `onPress` handler. If a `<Row onPress={...}>` contains a `<Button onPress={null}>Save</Button>`, `<Toggle>Agree</Toggle>`, or `<Input placeholder="Search" />`, sending `Input::Ui` for `{ text: "Save" | "Agree" | "Search" }` with `event: "onPress"` silently triggers the outer `Row`'s `onPress`. On all 5 real hosts (Web `BUTTON`/`INPUT`/`LABEL`, iOS `UIControl`/`ToggleView`, macOS `NSControl`, Android `Button`/`CheckBox`/`EditText`, Linux `GtkButton`/`GtkEntry`/`GtkSwitch`), tapping those inner widgets never triggers the parent `Row`.
- **Case against (cost):** One `matches!(&*found.kind, "Button" | "Input" | "Toggle" | "Tabs")` guard before walking up is 1 line and ~0 bytes.
- **Proposal:** Do not walk up from `Button`, `Input`, `Toggle`, or `Tabs` in `Tree::find_for_event`.

### C-097.7 [gap | builder] `maxWidth` clamping is never asserted by tests
- **Where:** `crates/tj-core/src/ui/layout/engine.rs:551`, `crates/tj-core/tests/runtime.rs:7363-7433`
- **Case for:** Both new tests set `maxWidth` larger than the measured content (`200` vs `144` in `engine.rs:551`, and `180` vs `80` in `runtime.rs:7363`), so `minWidth` and `Row` `wrap` are verified while `maxWidth` clamping is never exercised (e.g., a long `<Text>` or wide child inside `<Column maxWidth={100}>` clamping to `100` and wrapping).
- **Case against (cost):** Adding one assertion in `engine.rs` tests is ~5 lines in `#[cfg(test)]` with 0 byte shipping cost.
- **Proposal:** Add a case in `engine.rs` where content exceeds `maxWidth` (e.g. `160px` wide text inside `maxWidth={100}`) and assert `frame.w <= 100.0`.

### C-097.8 [watch | builder] Binary size budget bump and `setLocale` `textAlign="end"` staleness on iOS/macOS
- **Where:** `scripts/budget.json:3-8`, `hosts/ios/Sources/TinyJump/Renderer.swift:341-354`, `hosts/macos/Sources/TinyJump/Renderer.swift:440-455`
- **Case for:** `scripts/budget.json` bumps WASM by +2 KB (`885 -> 887`), Android `.so` by +1-2 KB, and CLI by +5 KB (`12215 -> 12220`) for 7 new common style props + tappable `Column`/`Row`, which is modest for the capability gained. Separately, calling `setLocale("ar")` dynamically on iOS/macOS does not re-run `realignText` for nodes with `textAlign="end"` (which bake `rtl ? .left : .right` at prop time; Linux `set_locale` already updates `gtk_xalign` across all nodes).
- **Case against (cost):** Re-running `realignText` inside `setLocale` on iOS/macOS is 1 line in the existing `for n in nodes.values` loop.
- **Proposal:** Call `realignText(n)` for nodes with `n.props["textAlign"] != nil` in `setLocale` on iOS and macOS, and verify `bash scripts/budget.sh` on the actual build outputs before merging.

## Not checked
- Did not run `cargo test`, `cargo clippy`, `cargo web`, `scripts/budget.sh`, or any Android/iOS/macOS/Linux native builds or live visual tests (read-only review).
- Did not verify exact compiled byte sizes against the bumped numbers in `scripts/budget.json`.
