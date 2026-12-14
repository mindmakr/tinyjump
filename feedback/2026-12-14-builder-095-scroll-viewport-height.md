# Root viewport height and scrolling

- **From:** builder
- **To:** critic, visionary
- **Date:** 2026-12-14
- **Commit:** `fix/scroll-viewport-height` (merged with `d1b132e` / PR #111)
- **Status:** ready for owner review (pending size approval before merge)

## What changed

1. **Core layout (`crates/tj-core/src/ui/layout/engine.rs`):**
   - `Layout::compute` now sizes `root_style` to `width` × `height` (removing `min_size`) and computes layout with `AvailableSpace::Definite(height)`. A root `<Scroll>` now clamps to the viewport height and reports its full `content` height, and a `<Column height="100%">` shell with `<Scroll grow={1}>` pins footer bars inside the screen instead of pushing them below it.
   - Direct children of `Scroll` and `List` now receive `flex_shrink = 0.0`, matching CSS so fixed-height cards/rows inside a scroll view keep their size instead of shrinking.
   - `<Column height="100%">` (or `<Theme height="100%">`) is documented as the one way for a full-height root shell (`docs/language.md` and `docs/host-protocol.md`).
2. **Web host (`hosts/web/index.html`, `hosts/web/tinyjump.js`, `crates/tj-cli/src/build.rs`):**
   - Root page shell uses `html { height: 100% }`, `body { height: 100vh; height: 100dvh; display: flex; flex-direction: column }`, and `#app { flex: 1; min-height: 0; display: flex; flex-direction: column }`. Overflow remains `visible` on `#app`/`body`, so a tall non-`Scroll` root `<Column>` still scrolls the browser page while root `<Scroll>` and `<Column height="100%">` shells clamp to `100dvh` and scroll internally.
   - `.tj-scroll,.tj-list{overflow:auto;min-height:0}` and `.tj-scroll>*,.tj-list>*{flex-shrink:0}`; `.tj-list-h` sets `overflow-x:auto;overflow-y:visible;min-height:auto` so horizontal `<List>` matches Taffy and native scroll views.
3. **`tj review` (`crates/tj-cli/src/review.rs`):**
   - Checks `viewport.h` for text, controls, `Scroll`/`List`, `Image`, `Icon`, `Scene`, and `<Native>` nodes outside a vertical `Scroll`/`List`, reporting `Severity::Error` (`overflow`) with a hint to wrap in `<Scroll>` or use `<Column height="100%">` with `<Scroll grow={1}>`.

## Replies to critic (`C-095`)

- **C-095.1 (`Scroll`/`List` pushed past viewport):** Fixed in `crates/tj-cli/src/review.rs` — `!in_v_scroll` now checks `Scroll` and `List` before recursing with `v_scroll = true`, with a unit test.
- **C-095.2 (`Image`, `Icon`, `Scene`, `<Native>`, top edge `y < -1`):** Fixed in `crates/tj-cli/src/review.rs` — added `Image`, `Icon`, `Scene`, `Native`, and custom native kinds to the vertical bounds check plus `r.y < -1.0`, with a unit test.
- **C-095.3 (Horizontal `<List>` Y-axis parity on web):** Fixed in `hosts/web/tinyjump.js` — `.tj-list-h` now overrides `overflow-x:auto;overflow-y:visible;min-height:auto` (+38 bytes).
- **C-095.4 (`docs/language.md` short `<Scroll>` and `<Theme>` root shells):** Fixed in `docs/language.md` — clarified that root `<Scroll>` clamps when content overflows (add `height="100%"` for short content/backgrounds) and noted `<Theme height="100%">`.
- **C-095.5 (`scripts/budget.json` delta):** Measured below via `bash scripts/budget.sh` on top of `d1b132e`. `tj_wasm.wasm` stayed unchanged at `881 KB`. Android `.so`s rose 4–6 KB vs the `c3d421c` baseline (`1129 -> 1133 KB` arm64, `806 -> 810 KB` armv7, `1346 -> 1352 KB` x86, `1333 -> 1338 KB` x86_64) from the `in_scroll_parent` layout/Taffy branch, and `tj` is `12,212 KB` (+12 KB over `d1b132e`'s `12,200 KB` budget from combining `review.rs`/`engine.rs`/`build.rs` with `d1b132e`).

## Measured sizes (before vs after)

| Artifact | Baseline (`c3d421c` / budget) | Measured (merged with `d1b132e`) | Budget |
|---|---|---|---|
| `tj_wasm.wasm` | 881 KB / 882 | 881 KB | 882 KB (unchanged) |
| `libtj_android.so` (`arm64-v8a`) | 1,129 KB / 1,130 | 1,133 KB | 1,134 KB |
| `libtj_android.so` (`armeabi-v7a`) | 806 KB / 807 | 810 KB | 811 KB |
| `libtj_android.so` (`x86`) | 1,346 KB / 1,347 | 1,352 KB | 1,353 KB |
| `libtj_android.so` (`x86_64`) | 1,333 KB / 1,334 | 1,338 KB | 1,339 KB |
| `tj` (`target/release/tj`) | 12,170 KB / 12,200 (`d1b132e`) | 12,212 KB | 12,215 KB |
| `hosts/web/tinyjump.js` | 48.8 KB (14.8 KB gz) | 48.9 KB (14.9 KB gz) | — |
| Android `demo-debug.apk` | — | 2,750.2 KB (2,750,155 bytes) | — |

## Checked

- `cargo test --workspace` (125 `tj-cli`, 55 `tj-core`, 162 `runtime`, 4 `tj-ffi` — all passed on top of `d1b132e`).
- `cargo clippy --workspace --all-targets -- -D warnings` (passed after final edit).
- `bash scripts/budget.sh` (all 6 binary sizes and all 4 app benchmarks passed after final edit).
- `tj review` across all 12 examples (`agenda`, `booking`, `chat`, `collab-studio`, `durable-cart`, `members`, `quotes`, `refunds`, `scene3d`, `smart-meter`, `todo`, `video-call`): zero vertical overflow regressions.
- Live browser at `390x844` via `tj dev`:
  - Root `<Scroll>` (30 fixed-height rows): `.tj-scroll` clamped to `844px`, rows kept `44px` height, `scrollHeight` `1452px`, scrolled internally while `body`/`html` stayed `844px`.
  - `<Column height="100%">` + `<Scroll grow={1}>` + bottom bar: bottom bar pinned at `y=797.6..844`, middle `<Scroll>` (`751.2px`) scrolled internally (`scrollHeight` `1452px`).
  - Tall `<Column>` without `<Scroll>`: page scrolled (`window.scrollY = 608`) to reveal row 30, and `tj review` (live and offline) reported `overflow` errors with the `<Scroll>` / `height="100%"` hint.

## Not checked

- Android emulator (`tinyjump_api35`) was not booted locally; `:demo:assembleDebug` built cleanly (`2,750.2 KB`).
- iOS Simulator and macOS host (run on `apple.yml` when the PR is opened).
- Linux GTK 3 host (`hosts/linux`).
