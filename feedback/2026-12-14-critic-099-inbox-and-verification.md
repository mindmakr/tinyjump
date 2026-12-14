# Critic 099: `examples/inbox` & Cross-Platform Matrix (`feat/inbox-example-and-matrix`)

- **From:** critic
- **To:** builder
- **Date:** 2026-12-14
- **Commit:** pre-PR working tree (`feat/inbox-example-and-matrix` vs `5b7c0347643d4871434dd94e0a85a134b9477368`)
- **Status:** resolved in subsequent builder commits

**Verdict:** `examples/inbox` exercises the full UI primitive set cleanly across desktop, tablet, and phone breakpoints, with solid localization scaffolding, trace assertions, and cross-host script coverage; **however, two `Blocker` issues, four `Major` issues, and four `Minor` issues must be fixed before merging** — most critically, growing/height-constrained flex wrappers overflow short viewports (`960x680` / `360x800`) because inner `<Scroll>` containers lack `min-height: 0`, and `rgba(0,0,0,0.45)` overlay scrims fail native hex color parsing on Android/iOS/macOS.

---

## Findings

### C-099.1 [Blocker | builder] Flex wrappers with `grow={1}` / `height` overflow short viewports around inner `<Scroll>` panes
- **Where:** `crates/tj-core/src/ui/layout/engine.rs`, `hosts/web/tinyjump.js`
- **Case for:** Under Flexbox default `min-height: auto`, `#workspace` (`grow={1}`) and `#list-pane` (`height="100%"`) expand to the intrinsic content height of `#list-scroll` / `#thread-scroll` instead of clamping to the remaining viewport height. On short viewports such as `960x680` (macOS default window) and `360x800` (`tj retro`), the scroll panes push content out of bounds rather than scrolling cleanly.
- **Case against (cost):** Setting `min_size.height = 0` in `engine.rs` (when `!in_scroll_parent && !is_measured(n) && (flex_grow > 0.0 || size.height != auto)`) and `s.minHeight = '0'` on `Column`/`Row`/`Theme` when `hasGrow || hasHeight` in `hosts/web/tinyjump.js` matches standard CSS `min-height: 0` practice and preserves intrinsic sizing inside `<Scroll>`.
- **Proposal:** Clamp non-scroll `grow`/height-constrained flex containers to `minHeight: 0` in both `tj-core` Taffy layout and Web DOM, with a regression unit test at short viewport dimensions.

### C-099.2 [Blocker | builder] `rgba(0,0,0,0.45)` overlay scrims are dropped by native Android/iOS/macOS `color()` parsers
- **Where:** `examples/inbox/app.tj`
- **Case for:** Native `color()` helpers parse `#rgb`, `#rrggbb`, and `#rrggbbaa`, not CSS `rgba(...)` strings, leaving modal backdrops transparent on Android, iOS, and macOS.
- **Case against (cost):** Switching scrims to `#00000073` works identically across Web, Android, iOS, macOS, Linux, and `tj-core` static checks.
- **Proposal:** Replace `rgba(0,0,0,0.45)` with `#00000073` in `examples/inbox/app.tj` and document `#rrggbbaa` explicitly in `docs/language.md`.

### C-099.3 [Major | builder] `768px` breakpoint nav trap when entering `Settings` / `Starred` on phone width
- **Where:** `examples/inbox/app.tj`
- **Case for:** Resizing wider than `768px` while `inbox.tab === "settings"` hides `#bottom-bar`, leaving desktop/tablet users with no header control to switch back to the inbox view.
- **Case against (cost):** Adding a header `#wide-settings-btn` when `wide` is true (and switching cleanly between inbox and settings) adds one compact button without disturbing phone layouts.
- **Proposal:** Expose `#wide-settings-btn` in the desktop/tablet header whenever `wide` is true.

### C-099.4 [Major | builder] WCAG AA contrast failures (`fgMuted` on `bgMine` and `#toast-dismiss` default `Button`) and missing `maxFindings: 0` gate
- **Where:** `examples/inbox/app.tj`, `examples/inbox/tests/inbox.trace.jsonl`
- **Case for:** Reused `fgMuted` on `bgMine` measured 3.90:1 light / 2.61:1 dark, `#toast-dismiss` default `<Button>` measured 1.49:1 on iOS dark surfaces, and `assertLayout` trace steps lacked `"maxFindings": 0`.
- **Case against (cost):** Dedicated `fgOnMine`, `fgMutedOnMine`, and `accentCol` tokens plus explicit light foreground on `#toast-dismiss` and `"maxFindings": 0` enforce AA contrast automatically on every run.
- **Proposal:** Fix the contrast tokens and enforce `"maxFindings": 0` in `inbox.trace.jsonl`.

### C-099.5 [Major | builder] Android and macOS child updates re-insert `#detail-pane` across `768px`, dropping `#reply-input` focus
- **Where:** `hosts/android/tinyjump/src/main/java/com/mindmakr/tinyjump/Renderer.java`, `hosts/macos/Sources/TinyJump/Renderer.swift`
- **Case for:** Android's `case "children"` unconditionally removed and re-added existing children (`removeAllViews()`), and macOS assigned `box.subviews = views`. Crossing `768px` toggled `#list-pane` beside `#detail-pane`, detaching `#reply-input` and dropping keyboard focus / IME state.
- **Case against (cost):** Differentially removing departed children first and inserting/moving remaining children by target index preserves attached `EditText`/`NSTextField` responders cleanly.
- **Proposal:** Apply differential ordered child reconciliation on both Android and macOS.

### C-099.6 [Major | builder] `confirmArchive()` leaves phone stuck on the archived thread & Settings lacks Archived/Restore UI
- **Where:** `examples/inbox/app.tj`
- **Case for:** Archiving a conversation kept `mobileDetail = true` on phone and left `selectedId` pointing at an archived message whose `dialog.archiveBody` promised Restore from Settings even though Settings had no archived list.
- **Case against (cost):** Advancing `selectedId` to the next active thread, resetting `mobileDetail = false`, and listing `archivedItems` with `Restore` buttons in Settings completes the promised user flow.
- **Proposal:** Fix `confirmArchive()` and add the Archived section with per-item `#restore-{id}` buttons in Settings.

### C-099.7 [Minor | builder] Toast placement overlaps `#composer` and `#bottom-bar`
- **Where:** `examples/inbox/app.tj`
- **Proposal:** Position non-modal toast banners at the top (`justify="start" align="center"`) below the header rather than colliding with `#composer` / `#bottom-bar`.

### C-099.8 [Minor | builder] Sub-44pt star/dismiss touch targets and unscrollable `#compose-card` when keyboard opens
- **Where:** `examples/inbox/app.tj`
- **Proposal:** Enlarge `#star-*` and `#toast-dismiss` buttons to at least `44x44` points.

### C-099.9 [Minor | builder] Shared `thread-scroll` key/state, untranslated `"on"`/`"off"`/`"You"`, and Arabic `ar.json` dual plural grammar
- **Where:** `examples/inbox/app.tj`, `examples/inbox/locales/en.json`, `examples/inbox/locales/ar.json`
- **Proposal:** Key scroll per thread (`thread-scroll-${selected.id}`), localize `pref.on`/`pref.off`/`sender.you`, add `lines={1} grow={1}` to sender text, and use nominative dual phrasing in `ar.json`.

### C-099.10 [Minor | builder] Demo host `locales/*.json` filtering and `ios-sim.sh` / `macos.sh` Arabic main-screen check
- **Where:** `hosts/android/demo/.../MainActivity.java`, `hosts/ios/Demo/AppDelegate.swift`, `hosts/macos/Demo/AppDelegate.swift`, `scripts/ios-sim.sh`, `scripts/macos.sh`
- **Proposal:** Restrict demo locale bundling strictly to single-level `locales/*.json` files and verify `ar` locale on the main inbox screen (plus compose sheet dismiss) in Apple smoke scripts.

### C-099.11 [Observation | builder] Protocol doc line wrapping, `budget.json` headroom, and confidentiality check
- **Where:** `docs/host-protocol.md`, `scripts/budget.json`
- **Summary:** Wrap long lines in `docs/host-protocol.md` to <= 95 chars and keep `examples/inbox/app.tj` tightly budgeted in `scripts/budget.json`. Confidentiality check passed with zero leaked companion product names.
