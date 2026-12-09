# d2-roll-overlay

Click-through overlay for Destiny 2 on Windows. Hover a weapon in your inventory or vault and a
badge appears beside the tooltip: **KEEP / DELETE**, a grade (S–D), and which community-recommended
perks the roll has or is missing, for PvE and PvP. Hover armor and it shows KEEP / DELETE, a grade,
the archetype and the stats it's built around.

It also works on the full-screen inspect view (right-click an item), for weapons and armor. There the
badge sits to the right of the perks or mods. For armor in "Build Stats" mode, the stats used are the
green ▲ values (this piece's contribution), and the tier comes from the ◆ pips under the emblem.

It only reads the screen. It never sends input to the game or touches your account.

## How it works

1. Captures the screen strip around the cursor (xcap), while Destiny 2 is the focused window.
2. Windows' built-in OCR finds a `<weapon type> | …` line with a known weapon name above it.
3. The perk grid between the intrinsic (`… Frame`) line and the flavor text is located. Each icon is
   matched against that weapon's possible perk icons from the Bungie manifest (normalized
   correlation on the glyph). This covers selected, unselected and enhanced perks.
4. The perks are scored against the [voltron](https://github.com/48klocs/dim-wish-list-sources)
   wishlist (the same one DIM uses). Traits count double, barrels and mags single. The best
   matching roll gives the grade: S = exact, A ≥ 80%, B ≥ 60%, C ≥ 33%, else D. By default S–B is
   KEEP and C/D or trash-listed is DELETE (see [Config](#config)).

Armor has no community wishlist, so it's graded on its stats instead. OCR finds the type line
(`Helmet`, `Leg Armor`, `Hunter Cloak`, …) under a known armor name and reads the six stat rows.

- If the tooltip shows `Tier N`, that sets the grade: 5 = S, 4 = A, 3 = B, 2 = C, 1 = D.
- Archetype pieces (Gunner, Grenadier, …; read from the tooltip, or worked out from the two top
  stats) are graded on primary + secondary + tertiary: S ≥ 75 (a Tier 5 piece), A ≥ 68, B ≥ 60,
  C ≥ 52.
- Legacy (pre-Edge of Fate) rolls spread points over all six stats. They're graded on the total
  (B ≥ 64, C ≥ 58) and never above B.
- By default S–B is KEEP and C–D is DELETE. Exotics are always KEEP.

## Use

```
cargo build --release
target\release\d2-roll-overlay update      # first run / after a Destiny patch: manifest + wishlist
target\release\d2-roll-overlay             # run the overlay; Ctrl+C in the console to quit
```

- Run Destiny 2 in **borderless windowed** (or windowed). Exclusive fullscreen draws over any overlay.
- Data (index + perk icons) lives in `%LOCALAPPDATA%\d2-roll-overlay`.
- The overlay blacks out its own window in each capture before OCR, so it never reads its own text
  but stays visible in screen shares. `--hide-from-capture` hides it from all capture instead.

## Config

`%LOCALAPPDATA%\d2-roll-overlay\config.json` sets which grades count as KEEP. It's created with
the defaults on first run:

```json
{
  "keep_weapons": "B",
  "keep_armor": "B"
}
```

Each value is the lowest grade (`S`, `A`, `B`, `C` or `D`) that's KEEP; anything below is DELETE.
For example `"keep_weapons": "S"` keeps only exact wishlist rolls. Trash-listed weapons are always
DELETE and exotic armor is always KEEP. Restart the overlay after editing.

Troubleshooting:

- `d2-roll-overlay snap 5` saves a screenshot of the monitor under the cursor after 5 s.
  Hover the item in game while you wait.
- `set D2_DEBUG=1` then `d2-roll-overlay analyze snap-….png` prints every icon's top candidates
  and writes `debug-sheet.png`: the screen crop beside its best template matches.
- `d2-roll-overlay --always` runs regardless of which window has focus, e.g. over a screenshot.
- `d2-roll-overlay --demo <png>` shows the badge for a saved screenshot, pinned where the cursor is.
