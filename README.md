# d2-roll-overlay

Click-through overlay for Destiny 2 on Windows. Hover a weapon in your inventory or vault and a
badge appears beside the tooltip: **KEEP / DELETE**, a grade (S–D), and which community-recommended
perks the roll has or is missing, for PvE and PvP.

It only reads the screen. It never sends input to the game or touches your account.

## How it works

1. Captures the screen strip around the cursor (xcap), while Destiny 2 is the focused window.
2. Windows' built-in OCR finds a `<weapon type> | …` line with a known weapon name above it.
3. The perk grid between the intrinsic (`… Frame`) line and the flavor text is located. Each icon is
   matched against that weapon's possible perk icons from the Bungie manifest (normalized
   correlation on the glyph). This covers selected, unselected and enhanced perks.
4. The perks are scored against the [voltron](https://github.com/48klocs/dim-wish-list-sources)
   wishlist (the same one DIM uses). Traits count double, barrels and mags single. The best
   matching roll gives the grade: S = exact, A ≥ 80%, B ≥ 60% (KEEP), and C/D or trash-listed
   (DELETE).

## Use

```
cargo build --release
target\release\d2-roll-overlay update      # first run / after a Destiny patch: manifest + wishlist
target\release\d2-roll-overlay             # run the overlay; Ctrl+C in the console to quit
```

- Run Destiny 2 in **borderless windowed** (or windowed). Exclusive fullscreen draws over any overlay.
- Data (index + perk icons) lives in `%LOCALAPPDATA%-roll-overlay`.
- The overlay blacks out its own window in each capture before OCR, so it never reads its own text
  but stays visible in screen shares. `--hide-from-capture` hides it from all capture instead.

Troubleshooting:

- `d2-roll-overlay snap 5` saves a screenshot of the monitor under the cursor after 5 s.
  Hover the item in game while you wait.
- `set D2_DEBUG=1` then `d2-roll-overlay analyze snap-….png` prints every icon's top candidates
  and writes `debug-sheet.png`: the screen crop beside its best template matches.
- `d2-roll-overlay --always` runs regardless of which window has focus, e.g. over a screenshot.
- `d2-roll-overlay --demo <png>` shows the badge for a saved screenshot, pinned where the cursor is.
