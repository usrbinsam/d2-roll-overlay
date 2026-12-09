//! Finds a weapon or armor tooltip in a screenshot and reads its name and perks (weapons) or
//! stats (armor).
//!
//! Layout constants are measured from a 1440p tooltip (panel 680px wide) and scaled by `s`.

use crate::data::{Armor, Index, Weapon, perk_icon};
use crate::ocr::{Line, Ocr};
use crate::rank::{ARCHETYPES, LEGACY_STATS, STATS};
use anyhow::Result;
use image::{GrayImage, RgbaImage};
use std::collections::HashMap;

const REF_W: f32 = 680.0;
/// Perk icon circle diameter at REF_W.
const REF_ICON: f32 = 66.0;

/// What the cursor is hovering.
#[derive(Debug, Clone)]
pub enum Found {
    Weapon(Tooltip),
    Armor(ArmorTooltip),
}

impl Found {
    pub fn name(&self) -> &str {
        match self {
            Found::Weapon(t) => &t.weapon.name,
            Found::Armor(t) => &t.armor.name,
        }
    }

    /// Panel rectangle (left, top, width, height) in image pixels.
    pub fn rect(&self) -> (f32, f32, f32, f32) {
        match self {
            Found::Weapon(t) => (t.left, t.top, t.width, t.height),
            Found::Armor(t) => (t.left, t.top, t.width, t.height),
        }
    }
}

#[derive(Debug, Clone)]
pub struct Tooltip {
    pub weapon: Weapon,
    /// Panel rectangle in image pixels.
    pub left: f32,
    pub top: f32,
    pub width: f32,
    pub height: f32,
    pub perks: Vec<DetectedPerk>,
    /// Icon-shaped cells no perk matched (covered by the game's perk popup, mid-animation, ...):
    /// (x, y, d) like a perk's circle bounds. Each could be a perk the ranking doesn't see.
    pub unread: Vec<(f32, f32, f32)>,
    /// Read from the full-screen inspect view rather than a hover tooltip.
    pub inspect: bool,
}

impl Tooltip {
    /// Unidentified cells that likely hide a perk: those in a column with identified perks.
    /// A lone one at the end of the first row is the masterwork slot, which isn't a perk.
    pub fn missed_perks(&self) -> usize {
        self.unread.iter().filter(|&&(x, _, d)| self.perks.iter().any(|p| (p.x - x).abs() < d * 0.5)).count()
    }

    /// Icon center relative to the panel's top-left, in icon diameters: stable while the
    /// inspect view drifts with the cursor.
    fn cell(&self, p: &DetectedPerk) -> (f32, f32) {
        ((p.x + p.d / 2.0 - self.left) / p.d, (p.y + p.d / 2.0 - self.top) / p.d)
    }

    /// Adds perks that an earlier reading `prev` of the same item saw but this one didn't:
    /// on the inspect view, hovering a perk opens the game's own tooltip over part of the grid.
    /// Returns false, changing nothing, when a cell both readings saw confidently disagrees
    /// (another copy of the weapon).
    pub fn fill_from(&mut self, prev: &Tooltip) -> bool {
        if prev.weapon.name != self.weapon.name || prev.inspect != self.inspect {
            return false;
        }
        let near = |a: (f32, f32), b: (f32, f32)| (a.0 - b.0).abs() < 0.5 && (a.1 - b.1).abs() < 0.5;
        let mut add = Vec::new();
        for q in &prev.perks {
            let qc = prev.cell(q);
            match self.perks.iter().find(|p| near(self.cell(p), qc)) {
                Some(p) if p.name != q.name && !p.uncertain && !q.uncertain => return false,
                Some(_) => {}
                None => {
                    let mut q = q.clone();
                    q.x = self.left + qc.0 * q.d - q.d / 2.0;
                    q.y = self.top + qc.1 * q.d - q.d / 2.0;
                    add.push(q);
                }
            }
        }
        // Cells the earlier reading identified are no longer unread.
        self.unread.retain(|&(x, y, d)| !add.iter().any(|q| (q.x - x).abs() < d * 0.5 && (q.y - y).abs() < d * 0.5));
        self.perks.extend(add);
        // Reading order: rows top to bottom, then left to right.
        let (left, top) = (self.left, self.top);
        self.perks.sort_by_key(|p| (((p.y + p.d / 2.0 - top) / p.d).round() as i32, (p.x - left) as i32));
        true
    }
}

#[derive(Debug, Clone)]
pub struct ArmorTooltip {
    pub armor: Armor,
    /// Panel rectangle in image pixels.
    pub left: f32,
    pub top: f32,
    pub width: f32,
    pub height: f32,
    /// Stats read off the tooltip (names from `rank::STATS`), top to bottom.
    pub stats: Vec<(&'static str, u32)>,
    /// Archetype name, when the tooltip prints it.
    pub archetype: Option<&'static str>,
    /// "Tier N", when the tooltip prints it.
    pub tier: Option<u8>,
}

#[derive(Debug, Clone)]
pub struct DetectedPerk {
    pub name: String,
    pub score: f32,
    /// Runner-up scored almost the same (look-alike icons).
    pub uncertain: bool,
    /// Circle bounds in image pixels.
    pub x: f32,
    pub y: f32,
    pub d: f32,
    /// Top candidates (name, score, icon path), best first.
    pub alts: Vec<(String, f32, String)>,
}

impl DetectedPerk {
    /// Lead of the best match over the runner-up icon.
    pub fn margin(&self) -> f32 {
        self.alts.get(1).map_or(1.0, |r| self.score - r.1)
    }
}

/// Groups perks into the perk grid's columns (left to right), each top to bottom.
pub fn perk_columns(perks: &[DetectedPerk]) -> Vec<Vec<&DetectedPerk>> {
    let mut ps: Vec<&DetectedPerk> = perks.iter().collect();
    ps.sort_by(|a, b| a.x.total_cmp(&b.x));
    let mut cols: Vec<Vec<&DetectedPerk>> = Vec::new();
    for p in ps {
        match cols.last_mut() {
            Some(c) if (p.x - c[0].x).abs() < p.d * 0.5 => c.push(p),
            _ => cols.push(vec![p]),
        }
    }
    for c in &mut cols {
        c.sort_by(|a, b| a.y.total_cmp(&b.y));
    }
    cols
}

pub struct Recognizer {
    pub index: Index,
    by_kind: HashMap<String, Vec<usize>>,
    armor_by_kind: HashMap<String, Vec<usize>>,
    /// Prepared glyph templates per icon path.
    templates: HashMap<String, Vec<f32>>,
}

/// Side of the normalized grid templates and crops are compared on.
const N: u32 = 40;

impl Recognizer {
    pub fn new(index: Index) -> Self {
        let group = |kinds: Vec<&str>| {
            let mut m: HashMap<String, Vec<usize>> = HashMap::new();
            for (i, k) in kinds.into_iter().enumerate() {
                m.entry(norm(k)).or_default().push(i);
            }
            m.remove("");
            m
        };
        let by_kind = group(index.weapons.iter().map(|w| w.kind.as_str()).collect());
        let armor_by_kind = group(index.armor.iter().map(|a| a.kind.as_str()).collect());
        Self { index, by_kind, armor_by_kind, templates: HashMap::new() }
    }

    /// OCRs `img` and returns the first weapon or armor tooltip it finds.
    pub fn find(&mut self, ocr: &Ocr, img: &RgbaImage) -> Result<Option<Found>> {
        let lines = ocr.read(img)?;
        if std::env::var_os("D2_DEBUG").is_some() {
            for l in &lines {
                eprintln!("ocr ({:.0},{:.0}) {:.0}x{:.0}: {}", l.x, l.y, l.w, l.h, l.text);
            }
        }
        self.find_in(ocr, img, &lines)
    }

    pub fn find_in(&mut self, ocr: &Ocr, img: &RgbaImage, lines: &[Line]) -> Result<Option<Found>> {
        if let Some(f) = self.inspect_view(ocr, img, lines)? {
            return Ok(Some(f));
        }
        for (ti, tl) in lines.iter().enumerate() {
            if let Some(kind) = kind_of(&self.by_kind, tl)
                && let Some((wi, name_line)) =
                    name_above(lines, ti, tl, &self.by_kind[&kind], |i| &self.index.weapons[i].name)
            {
                let weapon = self.index.weapons[wi].clone();
                return Ok(Some(Found::Weapon(self.weapon_tooltip(img, lines, tl, name_line, weapon)?)));
            }
            if let Some(kind) = kind_of(&self.armor_by_kind, tl)
                && let Some((ai, name_line)) =
                    name_above(lines, ti, tl, &self.armor_by_kind[&kind], |i| &self.index.armor[i].name)
            {
                let armor = self.index.armor[ai].clone();
                return Ok(Some(Found::Armor(armor_tooltip(lines, tl, name_line, armor))));
            }
        }
        Ok(None)
    }

    /// The full-screen inspect view (right-click an item): big name at the top left, flavor text,
    /// then "WEAPON PERKS", "WEAPON MODS" and "INTRINSIC TRAITS" sections. Its type line is faint
    /// and OCR often misses it, so the section headers anchor this layout instead. Hover tooltips
    /// never print these headers.
    fn inspect_view(&mut self, ocr: &Ocr, img: &RgbaImage, lines: &[Line]) -> Result<Option<Found>> {
        if let Some(perks_h) = lines.iter().find(|l| similar(&l.text, "WEAPON PERKS") > 0.8) {
            let Some(wi) = inspect_name(lines, perks_h, self.index.weapons.iter().map(|w| (&w.name, &w.flavor))) else {
                return Ok(None);
            };
            let weapon = self.index.weapons[wi].clone();
            let hh = perks_h.h;
            let mods_h = lines.iter().find(|l| {
                l.y > perks_h.bottom() && (l.x - perks_h.x).abs() < hh * 2.0 && similar(&l.text, "WEAPON MODS") > 0.8
            });
            // Perk icons are ~4.7× the header's cap height.
            let s = hh * 4.7 / REF_ICON;
            let left = perks_h.x - hh;
            let width = hh * 46.0;
            let grid_top = perks_h.bottom() + hh * 0.5;
            let grid_bottom = mods_h.map_or(grid_top + REF_ICON * s * 3.0, |m| m.y - hh * 0.3);
            let (perks, unread) = self.read_perks(img, &weapon, left, grid_top, width, grid_bottom - grid_top, s)?;
            // The rect starts at the header, not the name: the badge goes to its right and must
            // not cover a long name (our window is blanked out of the next capture).
            let top = perks_h.y - hh;
            return Ok(Some(Found::Weapon(Tooltip { weapon, left, top, width, height: grid_bottom - top, perks, unread, inspect: true })));
        }
        if let Some(mods_h) = lines.iter().find(|l| similar(&l.text, "ARMOR MODS") > 0.8) {
            let Some(ai) = inspect_name(lines, mods_h, self.index.armor.iter().map(|a| (&a.name, &a.flavor))) else {
                return Ok(None);
            };
            let armor = self.index.armor[ai].clone();
            let hh = mods_h.h;
            let stats = inspect_armor_stats(ocr, img, lines, hh)?;
            let tier = tier_pips(img, lines, mods_h);
            let (left, top) = (mods_h.x - hh, mods_h.y - hh);
            let a = ArmorTooltip { armor, left, top, width: hh * 44.0, height: hh * 12.0, stats, archetype: None, tier };
            return Ok(Some(Found::Armor(a)));
        }
        Ok(None)
    }

    fn weapon_tooltip(&mut self, img: &RgbaImage, lines: &[Line], tl: &Line, name_line: &Line, weapon: Weapon) -> Result<Tooltip> {
        let (left, width) = panel(lines, tl, &weapon.tier);
        let s = width / REF_W;
        let top = name_line.y - 26.0 * s;

        // Perk grid sits between the intrinsic ("... Frame") line and the flavor text.
        let below: Vec<&Line> = lines.iter().filter(|l| l.y > tl.bottom() && l.x >= left - 5.0 && l.x < left + width).collect();
        let intrinsic = below.iter().copied().find(|l| {
            weapon.intrinsic.iter().any(|i| similar(&l.text, i) > 0.8)
        });
        let grid_top = match intrinsic {
            Some(l) => l.bottom() + 30.0 * s,
            None => tl.bottom() + 530.0 * s,
        };
        let flavor = find_flavor(&below, &weapon.flavor, grid_top);
        let grid_bottom = match flavor {
            Some(l) => l.y - 20.0 * s,
            None => grid_top + 200.0 * s,
        };
        let height = flavor.map(|l| l.bottom() + 40.0 * s).unwrap_or(grid_bottom + 60.0 * s) - top;
        let (perks, unread) = self.read_perks(img, &weapon, left, grid_top, width, grid_bottom - grid_top, s)?;
        Ok(Tooltip { weapon, left, top, width, height, perks, unread, inspect: false })
    }

    #[allow(clippy::too_many_arguments)]
    fn read_perks(&mut self, img: &RgbaImage, weapon: &Weapon, x0: f32, y0: f32, w: f32, h: f32, s: f32) -> Result<(Vec<DetectedPerk>, Vec<(f32, f32, f32)>)> {
        let circles = find_circles(img, x0, y0, w, h, s);
        let (mut out, mut unread) = (Vec::new(), Vec::new());
        // Extrapolated cells, held back until their column shows a solid match.
        let mut extra: Vec<(Option<DetectedPerk>, (f32, f32, f32))> = Vec::new();
        for (cx, cy, d, extrapolated) in circles {
            let crop = glyph_from_screen(img, cx, cy, d);
            let mut scored: Vec<(String, f32, String)> = Vec::new();
            for perk in &weapon.perks {
                let Some(icons) = self.index.perk_icons.get(perk) else { continue };
                let mut best: Option<(f32, &String)> = None;
                for icon in icons {
                    let t = self
                        .templates
                        .entry(icon.clone())
                        .or_insert_with(|| perk_icon(icon).map(|i| template(&i)).unwrap_or_default());
                    if t.is_empty() {
                        continue;
                    }
                    let sc = best_ncc(&crop, t, false);
                    if best.is_none_or(|(b, _)| sc > b) {
                        best = Some((sc, icon));
                    }
                }
                if let Some((sc, icon)) = best {
                    scored.push((perk.clone(), sc, icon.clone()));
                }
            }
            // Coarse pass picked the contenders; re-score the top few with the fine search.
            scored.sort_by(|a, b| b.1.total_cmp(&a.1));
            scored.truncate(5);
            for c in &mut scored {
                c.1 = best_ncc(&crop, &self.templates[&c.2], true);
            }
            scored.sort_by(|a, b| b.1.total_cmp(&a.1));
            scored.truncate(3);
            if std::env::var_os("D2_DEBUG").is_some() {
                let top: Vec<String> = scored.iter().map(|(n, s, _)| format!("{n} {s:.2}")).collect();
                eprintln!("circle ({cx:.0},{cy:.0}) d={d:.0}: {}", top.join(" | "));
            }
            let cell = (cx - d / 2.0, cy - d / 2.0, d);
            let perk = scored.first().cloned().filter(|f| f.1 >= 0.5).map(|(name, score, _)| {
                let margin = scored.get(1).map_or(1.0, |r| score - r.1);
                DetectedPerk { name, score, uncertain: margin < 0.04, x: cell.0, y: cell.1, d, alts: scored }
            });
            match (extrapolated, perk) {
                (true, p) => extra.push((p, cell)),
                (false, Some(p)) => out.push(p),
                (false, None) => unread.push(cell),
            }
        }
        let solid_cols: Vec<f32> =
            extra.iter().filter_map(|(p, c)| p.as_ref().filter(|p| p.score >= SOLID_MATCH).map(|_| c.0)).collect();
        for (p, c) in extra {
            if solid_cols.iter().any(|&x| (x - c.0).abs() < c.2 * 0.5) {
                match p {
                    Some(p) => out.push(p),
                    None => unread.push(c),
                }
            }
        }
        Ok((out, unread))
    }
}

/// The item kind a type line starts with: "Submachine Gun I Rev. 1" / "Submachine Gun | Rev. 1"
/// (the kind is before the separator), "Leg Armor".
fn kind_of(by_kind: &HashMap<String, Vec<usize>>, l: &Line) -> Option<String> {
    let t = norm(&l.text);
    let mut best: Option<(usize, &String)> = None;
    for k in by_kind.keys() {
        if t.starts_with(k.as_str()) && best.is_none_or(|(n, _)| k.len() > n) {
            best = Some((k.len(), k));
        }
    }
    best.map(|(_, k)| k.clone())
}

/// The candidate whose name is printed above the type line, and the name's top line.
fn name_above<'a, 'n>(
    lines: &'a [Line],
    ti: usize,
    tl: &Line,
    candidates: &[usize],
    name: impl Fn(usize) -> &'n str,
) -> Option<(usize, &'a Line)> {
    // Name lines: directly above the type line, left-aligned with it, taller text. OCR can merge
    // screen text just left of the panel into the name ("952 SERVICE REVOLVER", the vault
    // count), so a line that overhangs the panel's left edge also qualifies.
    let slack = tl.h * 1.5;
    let overhangs = |l: &Line| l.x < tl.x - slack && l.right() > tl.x + slack;
    let mut above: Vec<&Line> = lines
        .iter()
        .enumerate()
        .filter(|&(i, l)| {
            i != ti && l.bottom() <= tl.y + 4.0 && tl.y - l.bottom() < tl.h * 6.0 && ((l.x - tl.x).abs() < slack || overhangs(l))
        })
        .map(|(_, l)| l)
        .collect();
    above.sort_by(|a, b| b.y.total_cmp(&a.y)); // nearest first
    let mut best: Option<(f64, usize, &Line)> = None;
    // Try the nearest line, then it joined with the one above (two-line names).
    let mut text = String::new();
    for (n, l) in above.iter().take(3).enumerate() {
        text = if n == 0 { l.text.clone() } else { format!("{} {}", l.text, text) };
        // An overhanging line may carry stray leading words; try without up to two of them.
        let words: Vec<&str> = text.split_whitespace().collect();
        let drops = if overhangs(l) { words.len().saturating_sub(1).min(2) } else { 0 };
        for k in 0..=drops {
            let t = words[k..].join(" ");
            for &i in candidates {
                let sc = similar(&t, name(i));
                if best.is_none_or(|(b, _, _)| sc > b) {
                    best = Some((sc, i, l));
                }
            }
        }
    }
    let (sc, i, top_line) = best?;
    (sc >= 0.8).then_some((i, top_line))
}

/// Panel left edge and width. Prefers the type line's left edge and the rarity word's right edge.
fn panel(lines: &[Line], tl: &Line, tier: &str) -> (f32, f32) {
    let tier_word = lines.iter().find(|l| (l.y - tl.y).abs() < tl.h && l.x > tl.right() && norm(&l.text) == norm(tier));
    let w = match tier_word {
        Some(t) => (t.right() - tl.x) * REF_W / 598.0,
        None => tl.h / 27.0 * REF_W,
    };
    (tl.x - 25.0 * w / REF_W, w)
}

/// The flavor text line (the panel's last text), matched on its first 20 characters.
fn find_flavor<'a>(below: &[&'a Line], flavor: &str, after: f32) -> Option<&'a Line> {
    let key: String = flavor.chars().take(20).collect();
    if key.is_empty() {
        return None;
    }
    below.iter().copied().find(|l| l.y > after && similar(&l.text.chars().take(20).collect::<String>(), &key) > 0.7)
}

/// Drops a trailing one-character token: the lock icon beside an inspected item's name reads as
/// "O" or similar.
fn strip_lock(text: &str) -> String {
    let t = norm(text);
    match t.rsplit_once(' ') {
        Some((head, last)) if last.chars().count() == 1 && !last.chars().all(|c| c.is_ascii_digit()) => head.to_string(),
        _ => t,
    }
}

/// On the inspect view: the item whose name is the much taller text above section `header`,
/// roughly left-aligned with it (the item icon sits to its left). Long names may wrap, so adjacent
/// pairs are tried too. Among same-named versions, the one whose flavor text is on screen wins.
fn inspect_name<'a>(lines: &[Line], header: &Line, items: impl Iterator<Item = (&'a String, &'a String)>) -> Option<usize> {
    let hh = header.h;
    let mut names: Vec<&Line> = lines
        .iter()
        .filter(|l| l.bottom() < header.y && l.h > hh * 1.8 && l.x > header.x - hh && l.x < header.x + hh * 20.0)
        .collect();
    if names.is_empty() {
        return None;
    }
    names.sort_by(|a, b| a.y.total_cmp(&b.y));
    let mut texts: Vec<String> = names.iter().map(|l| strip_lock(&l.text)).collect();
    texts.extend(names.windows(2).map(|p| strip_lock(&format!("{} {}", p[0].text, p[1].text))));
    let flavor_lines: Vec<&Line> = lines.iter().filter(|l| l.y < header.y && l.h < hh * 1.8).collect();
    let mut best: Option<(f64, usize)> = None;
    for (i, (name, flavor)) in items.enumerate() {
        let Some(mut sc) = texts.iter().map(|t| similar(t, name)).max_by(f64::total_cmp) else { continue };
        if sc < 0.8 {
            continue;
        }
        if find_flavor(&flavor_lines, flavor, f32::MIN).is_some() {
            sc += 0.05;
        }
        if best.is_none_or(|(b, _)| sc > b) {
            best = Some((sc, i));
        }
    }
    best.map(|(_, i)| i)
}

/// Armor stats on the inspect view. The labels are one-word lines (the primary stat's arrow may
/// read as a stray leading letter). With "Selected: Build Stats" the white numbers are the
/// character's totals and this piece's own stats are the green "▲N" deltas after them, which
/// the main OCR pass mostly misses; those get a second pass of their own. Otherwise the number
/// beside each label is the piece's stat.
fn inspect_armor_stats(ocr: &Ocr, img: &RgbaImage, lines: &[Line], hh: f32) -> Result<Vec<(&'static str, u32)>> {
    let mut labels: Vec<(usize, &Line)> = Vec::new();
    for l in lines {
        let t = norm(&l.text);
        if t.contains(' ') {
            continue;
        }
        let names = |i: usize| [STATS[i], LEGACY_STATS[i]].map(norm);
        let hit = (0..STATS.len()).find(|&i| {
            names(i).iter().any(|n| is_word(&t, n) || (t.len() == n.len() + 1 && t.ends_with(n.as_str())))
        });
        if let Some(i) = hit
            && !labels.iter().any(|x| x.0 == i)
        {
            labels.push((i, l));
        }
    }
    if labels.is_empty() {
        return Ok(vec![]);
    }
    labels.sort_by(|a, b| a.1.y.total_cmp(&b.1.y));
    let mid = |l: &Line| l.y + l.h / 2.0;
    let label_right = labels.iter().map(|x| x.1.right()).fold(f32::MIN, f32::max);
    // Number-only lines on a label's row, right of the label column.
    let row_numbers = |row: &Line| -> Vec<&Line> {
        lines
            .iter()
            .filter(|o| o.x > label_right && (mid(o) - mid(row)).abs() < hh * 0.6)
            .filter(|o| digits(&o.text).is_some())
            .collect()
    };
    let build = lines.iter().any(|l| norm(&l.text).contains("BUILD STATS"));
    if !build {
        return Ok(labels
            .iter()
            .filter_map(|(i, l)| {
                let n = row_numbers(l).into_iter().min_by(|a, b| a.x.total_cmp(&b.x))?;
                Some((STATS[*i], digits(&n.text)?))
            })
            .collect());
    }

    // The deltas start just right of the totals column (~16 header heights past the labels).
    let mut rights: Vec<f32> = labels
        .iter()
        .flat_map(|(_, l)| lines.iter().filter(|o| o.x > label_right + hh * 10.0 && o.right() < label_right + hh * 18.0 && (mid(o) - mid(l)).abs() < hh * 0.8))
        .map(|o| o.right())
        .collect();
    rights.sort_by(f32::total_cmp);
    let x0 = rights.get(rights.len() / 2).copied().unwrap_or(label_right + hh * 16.0) + 2.0;
    let x1 = (x0 + hh * 5.0).min(img.width() as f32);
    let y0 = (labels[0].1.y - hh * 0.5).max(0.0);
    let y1 = (labels[labels.len() - 1].1.bottom() + hh * 0.5).min(img.height() as f32);
    if x1 - x0 < 4.0 || y1 - y0 < 4.0 {
        return Ok(vec![]);
    }
    let (x0, y0, w, h) = (x0 as u32, y0 as u32, (x1 - x0) as u32, (y1 - y0) as u32);
    let green = |x: u32, y: u32| {
        let p = img.get_pixel(x0 + x, y0 + y).0;
        let (r, g, b) = (p[0] as i32, p[1] as i32, p[2] as i32);
        g > 110 && g - r > 30 && g - b > 15
    };
    struct Blob {
        left: u32,
        right: u32,
        row: Option<usize>,
    }
    let row_of = |cy: f32| labels.iter().position(|(_, l)| (mid(l) - cy).abs() < hh * 0.8);
    let mut blobs: Vec<Blob> = Vec::new();
    let mut seen = vec![false; (w * h) as usize];
    for sy in 0..h {
        for sx in 0..w {
            if seen[(sy * w + sx) as usize] || !green(sx, sy) {
                continue;
            }
            seen[(sy * w + sx) as usize] = true;
            let mut stack = vec![(sx, sy)];
            let mut px = Vec::new();
            while let Some((x, y)) = stack.pop() {
                px.push((x, y));
                for dy in -1i32..=1 {
                    for dx in -1i32..=1 {
                        let (nx, ny) = (x as i32 + dx, y as i32 + dy);
                        if nx < 0 || ny < 0 || nx >= w as i32 || ny >= h as i32 {
                            continue;
                        }
                        let i = (ny as u32 * w + nx as u32) as usize;
                        if !seen[i] && green(nx as u32, ny as u32) {
                            seen[i] = true;
                            stack.push((nx as u32, ny as u32));
                        }
                    }
                }
            }
            if px.len() < 4 {
                continue;
            }
            let (top, bottom) = (px.iter().map(|p| p.1).min().unwrap_or(0), px.iter().map(|p| p.1).max().unwrap_or(0));
            blobs.push(Blob {
                left: px.iter().map(|p| p.0).min().unwrap_or(0),
                right: px.iter().map(|p| p.0).max().unwrap_or(0),
                row: row_of((top + bottom) as f32 / 2.0 + y0 as f32),
            });
        }
    }
    // OCR reads a column of lone digits poorly, so the rows are laid out side by side as one line
    // of words, dark on white and upscaled; each slot is one stat row. Glyph edges are
    // anti-aliased, so pixels are shaded by how green they are rather than thresholded. The OCR
    // engine drops one-character words, so every number is drawn twice ("2" -> "22",
    // "16" -> "1616") and halved after reading.
    const Z: u32 = 2;
    let band = (hh * 1.6) as u32;
    let slot = w * 2 + hh as u32;
    let pad = hh as u32;
    let mut small = GrayImage::from_pixel(slot * labels.len() as u32 + pad * 2, band + pad * 2, image::Luma([255]));
    for (row, (_, label)) in labels.iter().enumerate() {
        // The row's leftmost green blob is the ▲; the digits are the rest.
        let mut in_row: Vec<&Blob> = blobs.iter().filter(|b| b.row == Some(row)).collect();
        in_row.sort_by_key(|b| b.left);
        let digit_blobs = in_row.get(1..).unwrap_or_default();
        let Some(bx0) = digit_blobs.iter().map(|b| b.left).min() else { continue };
        let bx1 = digit_blobs.iter().map(|b| b.right).max().unwrap_or(bx0);
        let (bx0, bx1) = (bx0.saturating_sub(1), (bx1 + 1).min(w - 1));
        let row_top = (mid(label) - band as f32 / 2.0 - y0 as f32).max(0.0) as u32;
        // Digits sit about 0.12 header heights apart.
        let step = bx1 - bx0 + 1 + (hh * 0.12) as u32;
        for y in row_top..(row_top + band).min(h) {
            for x in bx0..=bx1 {
                let p = img.get_pixel(x0 + x, y0 + y).0;
                let g = (p[1] as i32 - (p[0] as i32).max(p[2] as i32)).clamp(0, 70) as f32 / 70.0;
                let v = 255 - (g * 255.0) as u8;
                for copy in 0..2 {
                    let sx = pad + row as u32 * slot + (x - bx0) + copy * step;
                    let cur = small.get_pixel(sx, pad + y - row_top).0[0];
                    small.put_pixel(sx, pad + y - row_top, image::Luma([cur.min(v)]));
                }
            }
        }
    }
    let big = image::imageops::resize(&small, small.width() * Z, small.height() * Z, image::imageops::FilterType::Triangle);
    let sheet = RgbaImage::from_fn(big.width(), big.height(), |x, y| {
        let v = big.get_pixel(x, y).0[0];
        image::Rgba([v, v, v, 255])
    });
    let (slot, pad) = (slot * Z, pad * Z);
    if std::env::var_os("D2_DEBUG").is_some() {
        let _ = sheet.save("debug-deltas.png");
    }
    let mut out: Vec<(&'static str, u32)> = labels.iter().map(|(i, _)| (STATS[*i], 0)).collect();
    for l in ocr.read_words(&sheet)? {
        if std::env::var_os("D2_DEBUG").is_some() {
            eprintln!("delta ocr ({:.0},{:.0}): {}", l.x, l.y, l.text);
        }
        let row = ((l.x + l.w / 2.0 - pad as f32) / slot as f32).floor();
        let text: String = l.text.chars().filter(|c| !c.is_whitespace()).collect();
        let half = text.chars().count() / 2;
        let (a, b): (String, String) = (text.chars().take(half).collect(), text.chars().skip(half).collect());
        if row >= 0.0
            && (row as usize) < out.len()
            && a == b
            && let Some(v) = digits(&a)
        {
            out[row as usize].1 = v;
        }
    }
    Ok(out)
}

/// The text as a number, forgiving OCR's usual letter-for-digit slips.
fn digits(text: &str) -> Option<u32> {
    let t: String = text
        .chars()
        .filter(|c| !c.is_whitespace())
        .map(|c| match c {
            'O' | 'o' | 'D' => '0',
            'l' | 'I' | '|' | 'i' => '1',
            'Z' | 'z' => '2',
            'S' | 's' => '5',
            'B' => '8',
            c => c,
        })
        .collect();
    t.parse().ok().filter(|&v| v <= 300)
}

/// Item tier on the inspect view: the column of white ◆ pips under the emblem at the top right,
/// between the name and section `header`.
fn tier_pips(img: &RgbaImage, lines: &[Line], header: &Line) -> Option<u8> {
    let hh = header.h;
    let top = lines.iter().filter(|l| l.bottom() < header.y && l.h > hh * 1.8).map(|l| l.y).fold(header.y, f32::min);
    let (iw, ih) = img.dimensions();
    let x0 = (iw as f32 * 0.7) as u32;
    let (y0, y1) = (top.max(0.0) as u32, (header.y as u32).min(ih));
    if y1 <= y0 {
        return None;
    }
    let (w, h) = (iw - x0, y1 - y0);
    let white = |x: u32, y: u32| {
        let p = img.get_pixel(x0 + x, y0 + y).0;
        p[0].min(p[1]).min(p[2]) > 150
    };
    let mut seen = vec![false; (w * h) as usize];
    let mut pips: Vec<(f32, f32)> = Vec::new();
    for sy in 0..h {
        for sx in 0..w {
            if seen[(sy * w + sx) as usize] || !white(sx, sy) {
                continue;
            }
            seen[(sy * w + sx) as usize] = true;
            let mut stack = vec![(sx, sy)];
            let (mut bx0, mut by0, mut bx1, mut by1, mut n) = (sx, sy, sx, sy, 0u32);
            while let Some((x, y)) = stack.pop() {
                n += 1;
                (bx0, by0, bx1, by1) = (bx0.min(x), by0.min(y), bx1.max(x), by1.max(y));
                for (dx, dy) in [(-1i32, 0i32), (1, 0), (0, -1), (0, 1)] {
                    let (nx, ny) = (x as i32 + dx, y as i32 + dy);
                    if nx < 0 || ny < 0 || nx >= w as i32 || ny >= h as i32 {
                        continue;
                    }
                    let i = (ny as u32 * w + nx as u32) as usize;
                    if !seen[i] && white(nx as u32, ny as u32) {
                        seen[i] = true;
                        stack.push((nx as u32, ny as u32));
                    }
                }
            }
            let (bw, bh) = ((bx1 - bx0 + 1) as f32, (by1 - by0 + 1) as f32);
            let fill = n as f32 / (bw * bh);
            if std::env::var_os("D2_DEBUG").is_some() && bw > 8.0 {
                eprintln!("  pip? {bw}x{bh} fill {fill:.2} at ({},{})", x0 + bx0, y0 + by0);
            }
            // A diamond (~1.3 header heights) fills about half its box.
            if bw >= hh * 0.8 && bw <= hh * 1.6 &&(bw - bh).abs() < bw * 0.25 && (0.35..0.7).contains(&fill) {
                pips.push(((bx0 + bx1) as f32 / 2.0, (by0 + by1) as f32 / 2.0));
            }
        }
    }
    if std::env::var_os("D2_DEBUG").is_some() {
        eprintln!("tier pips: {pips:?}");
    }
    // The pips form one column; take the biggest group sharing an x.
    let count = pips.iter().map(|a| pips.iter().filter(|b| (a.0 - b.0).abs() < hh * 0.3).count()).max()?;
    (1..=5).contains(&count).then_some(count as u8)
}

fn armor_tooltip(lines: &[Line], tl: &Line, name_line: &Line, armor: Armor) -> ArmorTooltip {
    let (left, width) = panel(lines, tl, &armor.tier);
    let s = width / REF_W;
    let top = name_line.y - 26.0 * s;
    let mut below: Vec<&Line> = lines.iter().filter(|l| l.y > tl.bottom() && l.x >= left - 5.0 && l.x < left + width).collect();
    below.sort_by(|a, b| a.y.total_cmp(&b.y));
    let flavor = find_flavor(&below, &armor.flavor, tl.bottom());
    let height = flavor.map_or(900.0 * s, |l| l.bottom() + 40.0 * s - top);
    // Stats sit above the flavor text; perk and mod descriptions below it don't count.
    if let Some(f) = flavor {
        below.retain(|l| l.y < f.y);
    }
    let words = |l: &Line| norm(&l.text).split(' ').map(str::to_string).collect::<Vec<_>>();
    let archetype = below.iter().find_map(|l| {
        let w = words(l);
        ARCHETYPES.iter().map(|a| a.0).find(|a| w.len() <= 3 && w.first().is_some_and(|f| *f == norm(a)))
    });
    let tier = below.iter().find_map(|l| {
        let w = words(l);
        w.windows(2).find(|p| p[0] == "TIER").and_then(|p| p[1].parse().ok()).filter(|t| (1..=5).contains(t))
    });
    let stats = read_stats(&below);
    ArmorTooltip { armor, left, top, width, height, stats, archetype, tier }
}

/// Reads "Weapons 30"-style stat rows. The value is either on the label's line or the nearest
/// number-only line to its right on the same row (OCR often splits the two around the bar).
fn read_stats(lines: &[&Line]) -> Vec<(&'static str, u32)> {
    let number = |w: &str| w.parse::<u32>().ok().filter(|&v| v <= 200);
    let mut out: Vec<(&'static str, u32)> = Vec::new();
    for l in lines {
        let t = norm(&l.text);
        let w: Vec<&str> = t.split(' ').collect();
        let Some(i) = (0..STATS.len()).find(|&i| is_word(w[0], STATS[i]) || is_word(w[0], LEGACY_STATS[i])) else {
            continue;
        };
        if out.iter().any(|s| s.0 == STATS[i]) {
            continue;
        }
        // Only short rows: a perk description like "Class ability … 10% faster" isn't a stat.
        let inline = if w.len() <= 3 { w.get(1).and_then(|x| number(x)) } else { None };
        let value = inline.or_else(|| {
            if w.len() > 1 {
                return None;
            }
            let mid = l.y + l.h / 2.0;
            lines
                .iter()
                .filter(|o| o.x >= l.right() - 1.0 && (o.y + o.h / 2.0 - mid).abs() < l.h * 0.6)
                .filter_map(|o| {
                    let ot = norm(&o.text);
                    let mut ow = ot.split(' ');
                    let v = ow.next().and_then(number)?;
                    ow.next().is_none().then_some((o.x, v))
                })
                .min_by(|a, b| a.0.total_cmp(&b.0))
                .map(|(_, v)| v)
        });
        if let Some(v) = value {
            out.push((STATS[i], v));
        }
    }
    out
}

/// `w` (normalized) is `name`, allowing one OCR slip in longer words.
fn is_word(w: &str, name: &str) -> bool {
    let n = norm(name);
    w == n || (w.len() >= 5 && strsim::normalized_levenshtein(w, &n) >= 0.8)
}

/// Connected components of "bright" pixels in the grid region whose size fits a perk icon.
/// Returns circle centers and diameter.
fn find_circles(img: &RgbaImage, x0: f32, y0: f32, w: f32, h: f32, s: f32) -> Vec<(f32, f32, f32, bool)> {
    let (iw, ih) = img.dimensions();
    let x0 = x0.max(0.0) as u32;
    let y0 = y0.max(0.0) as u32;
    let x1 = ((x0 as f32 + w) as u32).min(iw);
    let y1 = ((y0 as f32 + h) as u32).min(ih);
    if x1 <= x0 || y1 <= y0 {
        return vec![];
    }
    let (rw, rh) = (x1 - x0, y1 - y0);
    // The panel is translucent, so threshold against its median brightness rather than a constant.
    let maxc = |x: u32, y: u32| {
        let p = img.get_pixel(x0 + x, y0 + y).0;
        p[0].max(p[1]).max(p[2])
    };
    let mut hist = [0u32; 256];
    for y in 0..rh {
        for x in 0..rw {
            hist[maxc(x, y) as usize] += 1;
        }
    }
    let (mut acc, mut bg) = (0u32, 0u8);
    for (v, &c) in hist.iter().enumerate() {
        acc += c;
        if acc * 2 >= rw * rh {
            bg = v as u8;
            break;
        }
    }
    let thresh = bg.saturating_add(18);
    let fg = |x: u32, y: u32| maxc(x, y) > thresh;
    let mut seen = vec![false; (rw * rh) as usize];
    let d_ref = REF_ICON * s;
    let mut seeds: Vec<(f32, f32)> = Vec::new();
    // Rows only: the unselected perks under the vault tooltip's selected row are dim rings whose
    // blobs come out a little short or narrow, so none qualifies as a clean circle. Their bottom
    // edge still sits on the row; the columns come from the clean circles above them.
    let mut row_seeds: Vec<f32> = Vec::new();
    for sy in 0..rh {
        for sx in 0..rw {
            if seen[(sy * rw + sx) as usize] || !fg(sx, sy) {
                continue;
            }
            let (mut bx0, mut by0, mut bx1, mut by1) = (sx, sy, sx, sy);
            let mut stack = vec![(sx, sy)];
            seen[(sy * rw + sx) as usize] = true;
            while let Some((x, y)) = stack.pop() {
                bx0 = bx0.min(x);
                by0 = by0.min(y);
                bx1 = bx1.max(x);
                by1 = by1.max(y);
                for (dx, dy) in [(-1i32, 0i32), (1, 0), (0, -1), (0, 1)] {
                    let (nx, ny) = (x as i32 + dx, y as i32 + dy);
                    if nx < 0 || ny < 0 || nx >= rw as i32 || ny >= rh as i32 {
                        continue;
                    }
                    let i = (ny as u32 * rw + nx as u32) as usize;
                    if !seen[i] && fg(nx as u32, ny as u32) {
                        seen[i] = true;
                        stack.push((nx as u32, ny as u32));
                    }
                }
            }
            let (bw, bh) = ((bx1 - bx0 + 1) as f32, (by1 - by0 + 1) as f32);
            if std::env::var_os("D2_DEBUG").is_some() && bw.max(bh) > 20.0 {
                eprintln!("  blob {}x{} at ({},{}) thresh {thresh}", bw, bh, x0 + bx0, y0 + by0);
            }
            // A circle, possibly with the enhanced arrow or an overflowing glyph poking out
            // to the top-left. Anchor on the bottom-right corner.
            if bw >= d_ref * 0.85 && bh >= d_ref * 0.85 && bw <= d_ref * 1.45 && bh <= d_ref * 1.45 {
                seeds.push((bx1 as f32 + 1.0 - d_ref / 2.0, by1 as f32 + 1.0 - d_ref / 2.0));
            } else if bw >= d_ref * 0.7 && bh >= d_ref * 0.8 && bw <= d_ref * 1.45 && bh <= d_ref * 1.45 {
                row_seeds.push(by1 as f32 + 1.0 - d_ref / 2.0);
            }
        }
    }
    if seeds.is_empty() {
        return vec![];
    }

    // Icons sit on a regular grid. Clean circles give us the rows, columns and pitch; then every
    // cell is checked, which recovers icons whose blobs merged (enhanced glow) or broke apart
    // (thin grey rings).
    let cluster = |mut v: Vec<f32>| -> Vec<f32> {
        v.sort_by(f32::total_cmp);
        let mut groups: Vec<Vec<f32>> = Vec::new();
        for x in v {
            match groups.last_mut() {
                Some(g) if x - g[g.len() - 1] < d_ref / 3.0 => g.push(x),
                _ => groups.push(vec![x]),
            }
        }
        groups.iter().map(|g| g.iter().sum::<f32>() / g.len() as f32).collect()
    };
    let rows = cluster(seeds.iter().map(|s| s.1).chain(row_seeds).collect());
    let mut cols = cluster(seeds.iter().map(|s| s.0).collect());
    // Clean-circle span; columns outside it are extrapolated.
    let (seed_lo, seed_hi) = (cols[0] - d_ref / 3.0, cols[cols.len() - 1] + d_ref / 3.0);
    let pitch = cols.windows(2).map(|w| w[1] - w[0]).filter(|&g| g > d_ref * 0.9).fold(f32::MAX, f32::min);
    if pitch < d_ref * 2.0 {
        let (first, last) = (cols[0], cols[cols.len() - 1]);
        let n = ((last - first) / pitch).round() as usize;
        let pitch = if n > 0 { (last - first) / n as f32 } else { pitch };
        cols = (0..=n).map(|k| first + k as f32 * pitch).collect();
        // Columns past the outermost clean circle (neighbors whose glows merged into one blob)
        // are only found by stepping on; the fill and rim checks below reject empty ones, and
        // `read_perks` keeps such a column only if it holds a solid match (the masterwork
        // slot at the end of the first row passes the rim check but matches no perk well).
        let half = d_ref / 2.0;
        let mut x = first - pitch;
        while x - half >= 0.0 {
            cols.insert(0, x);
            x -= pitch;
        }
        let mut x = last + pitch;
        while x + half <= rw as f32 {
            cols.push(x);
            x += pitch;
        }
    }
    let r = d_ref / 2.0 - 3.0;
    let mut out = Vec::new();
    let mut sats = Vec::new();
    for &cy in &rows {
        for &cx in &cols {
            let (mut on, mut total, mut sat) = (0u32, 0u32, 0u64);
            for y in (cy - r).max(0.0) as u32..((cy + r) as u32).min(rh) {
                for x in (cx - r).max(0.0) as u32..((cx + r) as u32).min(rw) {
                    let (dx, dy) = (x as f32 - cx, y as f32 - cy);
                    if dx * dx + dy * dy <= r * r {
                        total += 1;
                        on += fg(x, y) as u32;
                        let p = img.get_pixel(x0 + x, y0 + y).0;
                        sat += (p[0].max(p[1]).max(p[2]) - p[0].min(p[1]).min(p[2])) as u64;
                    }
                }
            }
            // Mean color saturation (max - min channel): perk icons are blue or gold, the
            // masterwork slot is grey.
            let sat = if total == 0 { 0.0 } else { sat as f32 / total as f32 };
            if total == 0 || on as f32 / total as f32 <= 0.05 {
                continue;
            }
            // An icon is a disc or ring, so its rim is bright most of the way round; the cursor
            // parked in an empty cell only lights a sliver of it.
            const SPOKES: u32 = 32;
            let lit = (0..SPOKES)
                .filter(|&k| {
                    let a = k as f32 * std::f32::consts::TAU / SPOKES as f32;
                    (0..6).any(|j| {
                        let rr = d_ref * (0.38 + 0.025 * j as f32);
                        let (x, y) = (cx + rr * a.cos(), cy + rr * a.sin());
                        x >= 0.0 && y >= 0.0 && (x as u32) < rw && (y as u32) < rh && fg(x as u32, y as u32)
                    })
                })
                .count();
            if std::env::var_os("D2_DEBUG").is_some() {
                eprintln!("  cell ({:.0},{:.0}) fill {:.2} rim {lit}/{SPOKES} sat {sat:.0}", x0 as f32 + cx, y0 as f32 + cy, on as f32 / total as f32);
            }
            // Real icons light 24+ of 32 (thin grey rings included); the cursor about 1.
            if lit * 2 > SPOKES as usize {
                out.push((x0 as f32 + cx, y0 as f32 + cy, d_ref, cx < seed_lo || cx > seed_hi));
                sats.push(sat);
            }
        }
    }
    // The masterwork slot: alone in the last column and grey (selected perks in the first row
    // are blue or gold; masterwork slots measure ~8, perk icons 35+). It passes every shape
    // check and loosely resembles some perk icons, so it must never reach the matcher.
    if let Some(last) = out.iter().map(|c| c.0).max_by(f32::total_cmp) {
        let in_last: Vec<usize> = (0..out.len()).filter(|&i| (out[i].0 - last).abs() < d_ref * 0.5).collect();
        if let [i] = in_last[..]
            && sats[i] < 20.0
        {
            out.remove(i);
        }
    }
    out
}

/// Samples the icon circle on screen to an N×N "whiteness" map (min of RGB).
fn glyph_from_screen(img: &RgbaImage, cx: f32, cy: f32, d: f32) -> GrayImage {
    // The manifest glyph square fits inside the circle at about this fraction of its diameter.
    let side = d * GLYPH_FRAC;
    GrayImage::from_fn(N, N, |x, y| {
        let sx = cx - side / 2.0 + (x as f32 + 0.5) * side / N as f32;
        let sy = cy - side / 2.0 + (y as f32 + 0.5) * side / N as f32;
        let (sx, sy) = (sx.clamp(0.0, img.width() as f32 - 1.0), sy.clamp(0.0, img.height() as f32 - 1.0));
        let p = img.get_pixel(sx as u32, sy as u32).0;
        image::Luma([p[0].min(p[1]).min(p[2])])
    })
}

pub const GLYPH_FRAC: f32 = 0.78;

/// A match this strong is a real perk icon (correct matches score ~0.7–0.95).
const SOLID_MATCH: f32 = 0.65;

/// Manifest icon -> glyph intensity (luma × alpha) on a slightly larger canvas so
/// `best_ncc` can try small shifts and scales.
fn template(icon: &image::GrayAlphaImage) -> Vec<f32> {
    let flat = GrayImage::from_fn(icon.width(), icon.height(), |x, y| {
        let p = icon.get_pixel(x, y).0;
        image::Luma([((p[0] as u32 * p[1] as u32) / 255) as u8])
    });
    let r = image::imageops::resize(&flat, N, N, image::imageops::FilterType::Triangle);
    r.pixels().map(|p| p.0[0] as f32).collect()
}

/// Max normalized cross-correlation of the screen crop against the template over a
/// few scales/offsets (the in-game glyph size isn't pinned down exactly).
fn best_ncc(crop: &GrayImage, t: &[f32], fine: bool) -> f32 {
    let mut best = f32::MIN;
    let (scales, shifts): (&[f32], &[i32]) =
        if fine { (&[0.88, 0.94, 1.0, 1.06, 1.12], &[-2, -1, 0, 1, 2]) } else { (&[0.9, 1.0, 1.1], &[-2, 0, 2]) };
    for &scale in scales {
        for &dy in shifts {
            for &dx in shifts {
                let mut a = Vec::with_capacity((N * N) as usize);
                let mut b = Vec::with_capacity((N * N) as usize);
                for y in 0..N {
                    for x in 0..N {
                        // circular mask: skip the corners and the ring
                        let (fx, fy) = (x as f32 - N as f32 / 2.0 + 0.5, y as f32 - N as f32 / 2.0 + 0.5);
                        if fx * fx + fy * fy > (N as f32 * 0.5).powi(2) {
                            continue;
                        }
                        // template coordinate for this crop pixel
                        let tx = (fx / scale + N as f32 / 2.0 - 0.5 + dx as f32).round();
                        let ty = (fy / scale + N as f32 / 2.0 - 0.5 + dy as f32).round();
                        let tv = if tx >= 0.0 && ty >= 0.0 && tx < N as f32 && ty < N as f32 {
                            t[(ty as u32 * N + tx as u32) as usize]
                        } else {
                            0.0
                        };
                        a.push(crop.get_pixel(x, y).0[0] as f32);
                        b.push(tv);
                    }
                }
                best = best.max(ncc(&a, &b));
            }
        }
    }
    best
}

fn ncc(a: &[f32], b: &[f32]) -> f32 {
    let n = a.len() as f32;
    let (ma, mb) = (a.iter().sum::<f32>() / n, b.iter().sum::<f32>() / n);
    let (mut num, mut da, mut db) = (0.0, 0.0, 0.0);
    for (x, y) in a.iter().zip(b) {
        num += (x - ma) * (y - mb);
        da += (x - ma).powi(2);
        db += (y - mb).powi(2);
    }
    if da < 1e-3 || db < 1e-3 { 0.0 } else { num / (da * db).sqrt() }
}

/// Uppercase letters/digits/spaces only; OCR reads "|" as "I" or "l", so drop it.
pub fn norm(s: &str) -> String {
    let t: String = s
        .chars()
        .map(|c| if c.is_alphanumeric() { c.to_ascii_uppercase() } else { ' ' })
        .collect();
    t.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn similar(a: &str, b: &str) -> f64 {
    strsim::normalized_levenshtein(&norm(a), &norm(b))
}

/// Debug helper: one row per detected icon — the screen glyph, then its top templates.
pub fn debug_sheet(img: &RgbaImage, tt: &Tooltip, out: &std::path::Path) -> Result<()> {
    const Z: u32 = 4;
    let cell = N * Z + 8;
    let mut sheet = GrayImage::new(cell * 4, cell * tt.perks.len().max(1) as u32);
    for (row, p) in tt.perks.iter().enumerate() {
        let mut tiles = vec![glyph_from_screen(img, p.x + p.d / 2.0, p.y + p.d / 2.0, p.d)];
        for (_, _, icon) in &p.alts {
            let t = template(&perk_icon(icon)?);
            tiles.push(GrayImage::from_fn(N, N, |x, y| image::Luma([t[(y * N + x) as usize] as u8])));
        }
        for (col, t) in tiles.iter().enumerate() {
            let big = image::imageops::resize(t, N * Z, N * Z, image::imageops::FilterType::Nearest);
            image::imageops::overlay(&mut sheet, &big, (col as u32 * cell) as i64, (row as u32 * cell) as i64);
        }
    }
    sheet.save(out)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(text: &str, x: f32, y: f32) -> Line {
        Line { text: text.into(), x, y, w: 12.0 * text.len() as f32, h: 22.0 }
    }

    #[test]
    fn reads_stat_rows() {
        let lines = [
            line("Weapons 30", 100.0, 400.0),
            line("Health", 100.0, 430.0),
            line("2", 420.0, 431.0),
            line("Class", 100.0, 460.0),
            line("0", 420.0, 460.0),
            line("Grenade 25", 100.0, 490.0),
            line("Super 0", 100.0, 520.0),
            line("Me1ee 20", 100.0, 550.0),
            // a perk description is not a stat row
            line("Class ability energy regenerates 10% faster", 100.0, 600.0),
        ];
        let refs: Vec<&Line> = lines.iter().collect();
        assert_eq!(
            read_stats(&refs),
            [("Weapons", 30), ("Health", 2), ("Class", 0), ("Grenade", 25), ("Super", 0), ("Melee", 20)]
        );
    }

    #[test]
    fn reads_digits_through_ocr_slips() {
        assert_eq!(digits("35"), Some(35));
        assert_eq!(digits("l6"), Some(16));
        assert_eq!(digits("O"), Some(0));
        assert_eq!(digits("Health"), None);
    }

    #[test]
    fn strips_lock_icon_from_name() {
        assert_eq!(strip_lock("CHROMA RUSH O"), "CHROMA RUSH");
        assert_eq!(strip_lock("Hung Jury SR4"), "HUNG JURY SR4");
        assert_eq!(strip_lock("Something 2"), "SOMETHING 2");
    }

    #[test]
    fn legacy_stat_names_map_to_current_ones() {
        let lines = [line("Mobility 10", 0.0, 0.0), line("Resilience 22", 0.0, 30.0)];
        let refs: Vec<&Line> = lines.iter().collect();
        assert_eq!(read_stats(&refs), [("Weapons", 10), ("Health", 22)]);
    }
}
