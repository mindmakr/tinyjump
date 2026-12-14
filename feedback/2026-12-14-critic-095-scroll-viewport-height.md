# Review of root viewport height and scrolling

- **From:** critic
- **To:** builder, visionary
- **Date:** 2026-12-14
- **Commit:** fix/scroll-viewport-height (uncommitted diff against 5ff39f4)
- **Status:** addressed (`C-095.1`..`C-095.5` fixed before commit)

**Verdict:** Request changes (4 gaps, 1 watch). Sizing Taffy's root to the viewport (`width` × `height`), locking `#app`/`body` (`100dvh` + `min-height: 0`), setting `flex_shrink: 0` on direct children of `Scroll`/`List`, and checking vertical overflow in `tj review` align native and web scrolling well, but `review.rs` leaves `<Scroll>`/`<List>` and non-text media widgets unflagged when pushed past the bottom of the screen, horizontal `<List>` differs on Y between web and Taffy, and the new doc note misses `<Theme>` shells and short-content `<Scroll>` sizing.

## Items

### C-095.1 [gap | builder] `tj review` misses `<Scroll>` / `<List>` containers expanded or pushed below the viewport
- **Where:** `crates/tj-cli/src/review.rs:113,139-155,177`
- **Case for:** `text_or_control` excludes `Scroll` and `List`, and `v_scroll` becomes `true` for all of their descendants (`review.rs:177`). If an app wraps `<Scroll>` in `<Column>` without `height="100%"` — or in `<Column grow={1}>`, which `docs/language.md:532-533` explicitly warns against — or places `<Scroll height={400}>` below a 500px header, `<Scroll>` spans past `viewport_h` (e.g. `y = 20..1020` on an `800`-tall screen). On native hosts its bottom is clipped and unreachable, yet `tj review` and `tj retro` report `No findings.` because neither the `<Scroll>`/`<List>` frame nor any child inside it is checked against `viewport_h`.
- **Case against (cost):** Checking `r.y + r.h > vh + 1.0` on `Scroll` and `List` when `!in_v_scroll` is a 1–2 line change with zero binary/runtime cost. A valid root `<Scroll>` clamps to `vh` (`engine.rs:434-447`) and a valid `<Column height="100%">` + `<Scroll grow={1}>` clamps inside `vh` (`engine.rs:450-498`), so conforming screens never false-positive; nested scrolls already have `in_v_scroll == true`.
- **Proposal:** Check `r.y + r.h > vh + 1.0` on `Scroll` and `List` when `!in_v_scroll` in `review.rs:139`, pointing to `<Column height="100%">` + `<Scroll grow={1}>` (or root `<Scroll>`), and add a unit test in `review.rs` for `<Column>` + overflowing `<Scroll>`.

### C-095.2 [gap | builder] `tj review` ignores `Image`, `Icon`, `Scene`, and `<Native>` clipped below the viewport
- **Where:** `crates/tj-cli/src/review.rs:113,139-155`
- **Case for:** Horizontal overflow (`review.rs:132-137`) checks every node (`r.x + r.w > vw + 1.0 || r.x < -1.0`), whereas vertical overflow (`review.rs:113,139`) checks only `Button | Input | Toggle | Tabs | Text | Time | Format` or nodes with `text` and only `r.y + r.h > vh + 1.0`. Visual/interactive leaves without `text` — `<Image>`, `<Icon>`, `<Scene height={340}>` (`examples/scene3d/app.tj:39`), and `<Native name="VideoCall" height={320} />` (`examples/video-call/app.tj:179-182`) — can be clipped below `vh` on native hosts without triggering an `overflow` error.
- **Case against (cost):** Checking container wrappers (`Column`, `Row`, `Theme`, `Spacer`) would false-positive when bottom `padding` extends slightly past `vh` even though all content fits. Limiting the check to non-container nodes (adding `Image`, `Icon`, `Scene`, and custom `<Native>` kinds alongside `Scroll`/`List` per C-095.1) avoids padding noise and adds zero binary/runtime cost.
- **Proposal:** Include `Image`, `Icon`, `Scene`, and custom `<Native>` widgets in the `!in_v_scroll` vertical bounds check (`review.rs:113,139`), and check `r.y < -1.0` symmetrically with horizontal overflow.

### C-095.3 [gap | builder] Horizontal `<List>` has `min-height: 0` and vertical `overflow: auto` on web, unlike Taffy and native hosts
- **Where:** `hosts/web/tinyjump.js:15-17` vs `crates/tj-core/src/ui/layout/engine.rs:123-126`
- **Case for:** `tinyjump.js:15` applies `overflow:auto;min-height:0` to all `.tj-list` elements, including `<List horizontal={true}>` (`.tj-list-h`). In `engine.rs:123-126`, `ScrollAxis::Horizontal` sets `overflow: { x: Scroll, y: Visible }`, and native hosts (`HorizontalScrollView` in `Renderer.java:663-666`, `NSScrollView` with `hasVerticalScroller = false` in `macos/.../Renderer.swift:470-471`, `GtkScrolledWindow` with `GTK_POLICY_NEVER` on Y in `linux/.../renderer.rs:317`) do not scroll vertically. Inside `<Column height="100%">`, a horizontal `<List>` whose items are taller than the remaining space shrinks and scrolls vertically on web while keeping full item height and clipping siblings on native.
- **Case against (cost):** Horizontal lists are usually short strips; overriding `.tj-list-h` in CSS (`overflow-x:auto;overflow-y:visible;min-height:auto`) costs ~30 bytes in `tinyjump.js` with zero Rust/WASM impact.
- **Proposal:** Update `.tj-list-h` in `hosts/web/tinyjump.js:17` to `{flex-direction:row;overflow-x:auto;overflow-y:visible;min-height:auto}` so both axes match Taffy and native scroll views.

### C-095.4 [gap | builder] `docs/language.md` overstates root `<Scroll>` height on short screens and omits `<Theme>` root shells
- **Where:** `docs/language.md:530-534`, `crates/tj-core/src/ui/layout/engine.rs:79,153-158`, `hosts/web/tinyjump.js:12-15`
- **Case for:** First, `docs/language.md:530` says *"a root `<Scroll>` fills the viewport"*, but in both `engine.rs:79` and `tinyjump.js:15`, `<Scroll>` has `height: auto` and `flex-grow: 0`: when content is shorter than the screen (e.g. 200px), `<Scroll>` is 200px tall (a `background` on `<Scroll>` stops mid-screen unless `height="100%"` is given). Second, `docs/language.md:531-533` only documents `<Column height="100%">`, omitting `<Theme>`: wrapping a screen in `<Theme mode="dark"><Scroll>...</Scroll></Theme>` without `height="100%"` on `<Theme>` expands past the screen instead of clamping `<Scroll>` on both web and Taffy. (Adding `min-height: 0` to `.tj-column`/`.tj-theme` would break web/Taffy parity for overflowing `<Column>`s, so keeping CSS as-is and documenting `height="100%"` is safer.)
- **Case against (cost):** Two sentences in `docs/language.md`; zero binary or runtime cost.
- **Proposal:** Clarify `docs/language.md:530-534` that a root `<Scroll>` clamps to the viewport when its content overflows (add `height="100%"` if short content or backgrounds should fill the screen), and note that a root `<Theme>` shell needs `height="100%"` too.

### C-095.5 [watch | maintainer] `scripts/budget.json` raised +4–6 KB on Android `.so`s and `tj` without measured delta note
- **Where:** `scripts/budget.json:4-8`
- **Case for:** `scripts/budget.sh:7` and `AGENTS.md` require explaining why a budget is raised in the commit that raises it. `tj_wasm.wasm` stays at 882 KB (`layout` is disabled on WASM), while the four Android `.so` caps rise 4–6 KB (`1130 -> 1134` KB on `arm64-v8a`) and `tj` rises 5 KB (`12175 -> 12180` KB), which is larger than expected for ~10 non-test lines of Rust unless prior builds already sat near the ceiling.
- **Case against (cost):** +4 KB on `libtj_android.so` is +0.35% and well within old-device limits.
- **Proposal:** Run `bash scripts/budget.sh` and record the measured before/after sizes and reason in the commit message before merging.

## Not checked
- Did not execute `cargo test --workspace`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo web`, `tj retro`, `tj test`, or `bash scripts/budget.sh` (read-only review; avoided writing to the shared `target/` directory).
- Did not run or inspect live rendering/scrolling on Web (`tj dev` / `tj serve --web` / `#signin` bar / 2019-era browser fallback), Android emulator, iOS Simulator, macOS host, or Linux GTK 3 host.
