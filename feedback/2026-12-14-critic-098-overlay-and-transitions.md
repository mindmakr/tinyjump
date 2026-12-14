# Critic 098: `<Overlay>` portal and `enter` transitions (`feat/overlay-and-transitions`)

- **From:** critic
- **To:** builder
- **Date:** 2026-12-14
- **Commit:** `555294028162f0a6ccf7c961d8e8e7d543608e05` (`feat/overlay-and-transitions` vs `main`, 19 files changed)
- **Status:** resolved in subsequent builder commits

**Verdict:** Strong cross-platform architecture overall (`tj-core` layout isolates overlays cleanly with zero I/O, ES2017 web + plain Java Android + `tj review` integration are solid, and no unannounced product name appears anywhere in the diff), **but not ready to merge as-is**: Linux GTK 3 has a `Blocker` z-order inversion on boot/re-root, iOS has a `Major` first-responder mount-order bug that breaks hardware Escape and background keyboard dismissal, and Web/Android/iOS/macOS share several `Major`/`Minor` focus-trap, exit-race, and theme/opacity edge cases.

---

## Findings

### C-098.1 [Blocker | builder] Linux GTK 3 places `Overlay` directly in `r.root` (`GtkFixed`), rendering root content ON TOP of overlays
- **Where:** `hosts/linux/src/renderer.rs`, `hosts/linux/src/main.rs`
- **Case for:** `Tree::create` emits child `PatchOp::Children` ops *before* parent `PatchOp::Children` ops. In `<Column><Overlay>...</Overlay></Column>` on boot (or whenever a root child mounts/replaces after an `Overlay` is already shown), `children` of `Column` calls `gtk_fixed_put(r.root, overlay, ...)` **before** `children` of `Root` calls `gtk_fixed_put(r.root, column, ...)`. Because `r.root` is a single `GtkFixed`, `column` becomes the later child of `r.root` and draws/hit-tests **above** `overlay`, hiding it.
- **Case against (cost):** Adding a second `GtkFixed` (`overlay_layer`) stacked over `app_layer` inside `r.root` is ~15 lines in `hosts/linux/src/renderer.rs` and matches every other host.
- **Proposal:** Create a dedicated `overlay_layer` `GtkFixed` above `app_layer` in `hosts/linux`, and route `Overlay` widgets into `overlay_layer`.

### C-098.2 [Major | builder] iOS `Overlay` calls `becomeFirstResponder()` before entering the window, breaking hardware Escape and leaving background inputs focused
- **Where:** `hosts/ios/Sources/TinyJump/Renderer.swift`
- **Case for:** During `case "create":`, `syncOverlayModal(n)` appends `n` to `modalStack` and calls `ov.becomeFirstResponder()` while `ov.window == nil` (before `overlayLayer.addSubview(c.view)` runs in `case "children":`). UIKit ignores `becomeFirstResponder()` on unattached views. When `children` later attaches `ov` to `overlayLayer`, `modalStack.contains` is already true, so `ov` never becomes first responder, hardware Escape (`OverlayContainerView.keyCommands`) does not fire, and an active `UITextField` in `root` keeps focus behind the modal.
- **Case against (cost):** Moving `becomeFirstResponder()` to run after `overlayLayer.addSubview(c.view)` (and restoring when an upper modal pops) adds ~3 lines and zero size.
- **Proposal:** Ensure `ov.becomeFirstResponder()` runs after `ov` is attached to `overlayLayer` and when a top modal closes leaving an underlying modal in `modalStack`.

### C-098.3 [Major | builder] Linux GTK 3 non-modal `Overlay` still intercepts pointer events over the whole screen, and modal backdrop closes on clicks to direct no-window children
- **Where:** `hosts/linux/src/renderer.rs`
- **Case for:**
  1. An invisible-window `GtkEventBox` (`visible_window = FALSE`) still creates a full-viewport `GDK_INPUT_ONLY` `GdkWindow` above sibling widgets; returning `G_FALSE` from `button-release-event` propagates to the parent rather than underlying siblings in `r.root`.
  2. Direct children without their own `GdkWindow` (`Text`, `Image`, `Icon`, `Theme`) share the `Overlay` `GtkEventBox`'s `GdkWindow`, so clicking directly on them dismisses the modal.
- **Case against (cost):** Wrapping each `Overlay` in an outer `GtkFixed` holding a show/hide `backdrop: GtkEventBox` (with `no_show_all`) behind `content: GtkFixed`, and checking child allocation rects before firing `onClose`, resolves both cleanly without extra GTK symbols.
- **Proposal:** Hide `backdrop` when `modal={false}` (making `Overlay` windowless `GtkFixed` layers for true click-through) and test click coordinates against child frame rects before dismissing modal overlays.

### C-098.4 [Major | builder] Android `playEnter` causes a 1-frame full-opacity flash and races with `playOverlayExit`, leaving ghost overlays stuck in `overlayLayer`
- **Where:** `hosts/android/tinyjump/src/main/java/com/mindmakr/tinyjump/Renderer.java`
- **Case for:** Setting `alpha = 0f` inside `n.view.post(...)` allows a 1-frame flash at `alpha = 1`, and if removed in the same frame before `post` runs, `playEnter`'s queued runnable cancels `playOverlayExit`'s `withEndAction(removeView)`, leaving a dead touch-blocking `OverlayBox`.
- **Case against (cost):** Setting `setAlpha(0f)` synchronously in `apply()`, guarding `post` against detachment/`exiting`, and cancelling active animators in `playOverlayExit` takes ~6 lines.
- **Proposal:** Initialize alpha synchronously, guard the `post` callback, and cancel animators in `playOverlayExit`.

### C-098.5 [Major | builder] Web non-modal exiting overlays remain clickable on deleted node IDs, and `playEnterTransition` erases child `opacity` on `sheet`
- **Where:** `hosts/web/tinyjump.js`
- **Case for:**
  1. `.tj-overlay-nonmodal > * { pointer-events: auto }` overrides `el.style.pointerEvents = 'none'` in `playOverlayExit`, allowing clicks on exiting toasts to fire events on deleted node IDs.
  2. When `animateChildrenSheet` is true, `t.style.opacity = t === el ? finalOpacity : ''` clears custom `opacity` on the direct child of `<Overlay enter="sheet">`.
- **Case against (cost):** Removing `tj-overlay-nonmodal` in `playOverlayExit`, checking `nodes.has(id)` in `listen`, and skipping `t.style.opacity` mutation for `animateChildrenSheet` children takes ~3 lines.
- **Proposal:** Remove `tj-overlay-nonmodal` on exit, guard `fire` with `nodes.has(id)`, and preserve child opacity on `sheet`.

### C-098.6 [Major | builder] Focus trap & stacked-modal focus restoration gaps across Web, Android, iOS, and macOS
- **Where:** `hosts/web/tinyjump.js`, `hosts/android/.../Renderer.java`, `hosts/ios/Sources/TinyJump/Renderer.swift`, `hosts/macos/Sources/TinyJump/{TinyJump.swift,Renderer.swift}`
- **Case for:**
  1. Stacked modals on Web/iOS only restore focus when `modalStack` empties instead of handing focus back to the underlying modal.
  2. Android `syncAccessibilityModal()` hides `root` from TalkBack but does not set `FOCUS_BLOCK_DESCENDANTS` or clear `root.findFocus()`.
  3. macOS lacks a `Tab` focus trap loop inside `modalStack.last` and restores detached responders or `nextValidKeyView` into `root`.
  4. iOS leaves `accessibilityElementsHidden = true` on a lower modal toggled to `modal={false}`.
- **Case against (cost):** 5-15 lines per host cleanly brings Web, Android, iOS, and macOS into alignment.
- **Proposal:** Restore focus to top modal when stacked, block/clear focus on underlying views in Android, trap `Tab`/`Shift+Tab` within `modalStack.last` on macOS, and reset `accessibilityElementsHidden` on iOS when `modal={false}`.

### C-098.7 [Minor | builder] Web `syncOverlayTheme` misses nested `<Theme>`s and fails to clear removed `color` / `data-tj-theme`
- **Where:** `hosts/web/tinyjump.js`
- **Proposal:** Walk all ancestor `<Theme>` nodes outer-to-inner to merge `--tj-*`, `colorScheme`, and `data-tj-theme`, and clear `ov.style.color` / `data-tj-theme` before merging.

### C-098.8 [Minor | builder] Putting `enter` on both `<Overlay enter="sheet">` and its direct child cancels the `sheet` slide-up
- **Where:** Web/Android/iOS/macOS enter transition runners & `crates/tj-core/tests/runtime.rs`
- **Proposal:** Skip direct-child `enter` when the parent `Overlay` is already animating with `enter="sheet"`.

### C-098.9 [Minor | builder] Web & Android delay overlay removal for invalid `enter` prop values, and `tj-core` allows `margin`/`maxWidth`/`minWidth` to shrink `Overlay`
- **Where:** `hosts/web/tinyjump.js`, `hosts/android/.../Renderer.java`, `crates/tj-core/src/ui/layout/engine.rs`
- **Proposal:** Validate `"fade" | "rise" | "sheet"` before deferring removal, and clear `margin`/`min_size`/`max_size` on `Overlay` in `engine.rs`.

### C-098.10 [Observation | builder] Platform capability differences vs `docs/language.md` and size budget
- **Where:** `docs/language.md`, `scripts/budget.json`
- **Summary:** Document Linux GTK 3 limitations (instant `enter`, no Tab focus trap, no `<Theme>` inheritance across `<Overlay>` portals). Confidentiality check passed with zero leaked companion product names.
