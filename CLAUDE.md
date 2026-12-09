# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

Windows-only Rust overlay for Destiny 2: it screen-captures around the cursor, OCRs the item
tooltip, identifies perk icons, ranks the roll against the voltron community wishlist (weapons) or
by stats (armor), and draws a click-through KEEP / DELETE badge beside the tooltip. It only reads
the screen. See README.md for the user-facing grading rules.

## Commands

```
cargo build --release
cargo run --release                        # the overlay (only acts while Destiny 2 is focused)
cargo run --release -- update              # fetch Bungie manifest + voltron wishlist into the data dir
cargo run --release -- --always            # run regardless of focused window (test over a screenshot)
cargo run --release -- --demo <png>        # show the badge for a saved screenshot at the cursor
cargo run --release -- analyze <png>       # recognize + rank a screenshot, print perks/scores/certainty
D2_DEBUG=1 ... analyze <png>               # also dump every OCR line, blob, grid cell and top-3 icon
                                           # matches, and write debug-sheet.png (crop vs. templates)
```

- **While the user's overlay is running, `target/release/d2-roll-overlay.exe` is locked** and
  `cargo build --release` fails with "Access is denied". Use the debug build
  (`cargo build`, then `target/debug/d2-roll-overlay.exe analyze …`). `cargo test --release` still
  works because it builds a separate test binary.
- Tests: `cargo test` runs the pure unit tests. The screenshot tests in `src/main.rs` are
  `#[ignore]`d because they need the data dir (`update` first) and Windows OCR; run everything with
  `cargo test --release -- --include-ignored`, one with
  `cargo test --release <name> -- --include-ignored`.
- Data (`index.json`, cached perk icons) and `config.json` live in `%LOCALAPPDATA%\d2-roll-overlay`
  (`data::data_dir`), not in the repo.

## Architecture

The pipeline crosses every module, driven by the worker thread in `overlay.rs`:

1. **Capture** (`overlay::worker`, every ~120 ms): `xcap` grabs a strip of the monitor around the
   cursor. `mask_own_window` blacks out the badge's own rect first so OCR never reads it. It must
   only do so while the window is visible: a hidden window keeps its last rect, which can sit over
   the next tooltip.
2. **OCR** (`ocr.rs`): Windows.Media.Ocr via WinRT returns `Line`s (text + box).
3. **Recognize** (`tooltip::Recognizer::find`): tries the full-screen inspect view first (anchored
   on "WEAPON PERKS" / "ARMOR MODS" headers), then hover tooltips (a known item kind on the type
   line with a known name above it, matched with `similar` ≥ 0.8 against `data::Index`). Layout is
   derived from OCR anchors and scaled by `REF_W` / `REF_ICON`.
4. **Perk grid** (`find_circles` → `read_perks`): connected-component blobs seed a regular grid
   (rows, columns, pitch); every grid cell then passes fill/rim checks, which recovers icons whose
   blobs merged or broke apart. Each cell is matched by normalized cross-correlation (`best_ncc`)
   against the icons of that weapon's possible perks only. Below 0.5 a cell becomes `unread`.
5. **Rank** (`rank.rs`): `rank` scores the perks against wishlist rolls (traits weigh double).
   `rank_reading` adds `Certainty` and may downgrade the verdict to `Unsure` (below).
   Armor is `rank_armor`, graded on tier or stats.
6. **Display** (`overlay::App`, egui/eframe on wgpu DX12): `Body` is the badge content. The worker
   shows a verdict only after `STABLE` consecutive identical readings (`Body::key`); until then it
   shows `Body::Reading`, never the previous item's verdict.

`win.rs` turns the eframe window into a real overlay (WS_POPUP, layered, click-through, no
activation) via a CBT hook at creation; see its module doc. Window placement uses physical pixels.

## Reliability rules (don't regress these)

A false DELETE is the costly error (the user dismantles a good roll), so the code prefers UNSURE:

- A perk is *doubtful* if its score is < 0.65 or its lead over the runner-up is < 0.08
  (`rank::doubtful`). `rank_reading` re-ranks with each doubtful perk swapped for its runner-up and
  removed; if either flips KEEP/DELETE, the verdict is `Unsure` with `Certainty::Low`.
- Too few perk columns, a gap in the grid, or `Tooltip::missed_perks` (unidentified cells sharing
  a column with identified perks, e.g. under the game's perk popup) block DELETE.
- The masterwork slot (grey square, alone in the last column) passes the shape checks and loosely
  matches some perk icons. `find_circles` drops it by low colour saturation, and columns found only
  by extrapolating past the clean seeds are kept only with a match ≥ `SOLID_MATCH`.
- Greyed-out (unselected) icons in lower rows score lower than selected ones; most remaining
  UNSUREs come from look-alike families there (barrels, mags).

Thresholds were calibrated on `tests/fixtures/`. Before changing any threshold or recognition
heuristic, run `analyze` on every fixture (and the screenshot tests) and compare. When a real
misread turns up, add the screenshot to `tests/fixtures/` with an ignored test asserting the
expected weapon, perks and verdict. The user's in-game screenshots are usually in
`%USERPROFILE%\Pictures\Screenshots`.

## Overlay UI constraints

- Pure white (`#FFFFFF`) is the window's colour key and renders see-through; use `NEAR_WHITE`.
- egui's default fonts lack some glyphs (e.g. `→` renders as a box); keep labels ASCII.
