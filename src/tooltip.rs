//! Finds a weapon tooltip in a screenshot and reads its name and perks.
//!
//! Layout constants are measured from a 1440p tooltip (panel 680px wide) and scaled by `s`.

use crate::data::{Index, Weapon, perk_icon};
use crate::ocr::{Line, Ocr};
use anyhow::Result;
use image::{GrayImage, RgbaImage};
use std::collections::HashMap;

const REF_W: f32 = 680.0;
/// Perk icon circle diameter at REF_W.
const REF_ICON: f32 = 66.0;

#[derive(Debug, Clone)]
pub struct Tooltip {
    pub weapon: Weapon,
    /// Panel rectangle in image pixels.
    pub left: f32,
    pub top: f32,
    pub width: f32,
    pub height: f32,
    pub perks: Vec<DetectedPerk>,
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

pub struct Recognizer {
    pub index: Index,
    by_kind: HashMap<String, Vec<usize>>,
    /// Prepared glyph templates per icon path.
    templates: HashMap<String, Vec<f32>>,
}

/// Side of the normalized grid templates and crops are compared on.
const N: u32 = 40;

impl Recognizer {
    pub fn new(index: Index) -> Self {
        let mut by_kind: HashMap<String, Vec<usize>> = HashMap::new();
        for (i, w) in index.weapons.iter().enumerate() {
            by_kind.entry(norm(&w.kind)).or_default().push(i);
        }
        by_kind.remove("");
        Self { index, by_kind, templates: HashMap::new() }
    }

    /// OCRs `img` and returns the first weapon tooltip it finds.
    pub fn find(&mut self, ocr: &Ocr, img: &RgbaImage) -> Result<Option<Tooltip>> {
        let lines = ocr.read(img)?;
        self.find_in(img, &lines)
    }

    pub fn find_in(&mut self, img: &RgbaImage, lines: &[Line]) -> Result<Option<Tooltip>> {
        for (ti, tl) in lines.iter().enumerate() {
            let Some(kind) = self.kind_of(tl) else { continue };
            let Some((weapon, name_line)) = self.name_above(lines, ti, tl, &kind) else { continue };

            // Panel geometry. Prefer the type line's left edge and the rarity word's right edge.
            let tier_word = lines.iter().find(|l| {
                (l.y - tl.y).abs() < tl.h && l.x > tl.right() && norm(&l.text) == norm(&weapon.tier)
            });
            let (left, width) = match tier_word {
                Some(t) => {
                    let w = (t.right() - tl.x) * REF_W / 598.0;
                    (tl.x - 25.0 * w / REF_W, w)
                }
                None => {
                    let w = tl.h / 27.0 * REF_W;
                    (tl.x - 25.0 * w / REF_W, w)
                }
            };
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
            let flavor_key: String = weapon.flavor.chars().take(20).collect();
            let flavor = below.iter().copied().find(|l| {
                l.y > grid_top && !flavor_key.is_empty() && similar(&l.text.chars().take(20).collect::<String>(), &flavor_key) > 0.7
            });
            let grid_bottom = match flavor {
                Some(l) => l.y - 20.0 * s,
                None => grid_top + 200.0 * s,
            };
            let height = flavor.map(|l| l.bottom() + 40.0 * s).unwrap_or(grid_bottom + 60.0 * s) - top;
            let perks = self.read_perks(img, &weapon, left, grid_top, width, grid_bottom - grid_top, s)?;
            return Ok(Some(Tooltip { weapon, left, top, width, height, perks }));
        }
        Ok(None)
    }

    fn kind_of(&self, l: &Line) -> Option<String> {
        // "Submachine Gun I Rev. 1" / "Submachine Gun | Rev. 1": the kind is before the separator.
        let t = norm(&l.text);
        let mut best: Option<(usize, &String)> = None;
        for k in self.by_kind.keys() {
            if t.starts_with(k.as_str()) && best.is_none_or(|(n, _)| k.len() > n) {
                best = Some((k.len(), k));
            }
        }
        best.map(|(_, k)| k.clone())
    }

    fn name_above<'a>(&self, lines: &'a [Line], ti: usize, tl: &Line, kind: &str) -> Option<(Weapon, &'a Line)> {
        // Name lines: directly above the type line, left-aligned with it, taller text.
        let mut above: Vec<&Line> = lines
            .iter()
            .enumerate()
            .filter(|&(i, l)| i != ti && l.bottom() <= tl.y + 4.0 && tl.y - l.bottom() < tl.h * 6.0 && (l.x - tl.x).abs() < tl.h * 1.5)
            .map(|(_, l)| l)
            .collect();
        above.sort_by(|a, b| b.y.total_cmp(&a.y)); // nearest first
        let candidates = &self.by_kind[kind];
        let mut best: Option<(f64, usize, &Line)> = None;
        // Try the nearest line, then it joined with the one above (two-line names).
        let mut text = String::new();
        for (n, l) in above.iter().take(3).enumerate() {
            text = if n == 0 { l.text.clone() } else { format!("{} {}", l.text, text) };
            for &wi in candidates {
                let sc = similar(&text, &self.index.weapons[wi].name);
                if best.is_none_or(|(b, _, _)| sc > b) {
                    best = Some((sc, wi, l));
                }
            }
        }
        let (sc, wi, top_line) = best?;
        (sc >= 0.8).then(|| (self.index.weapons[wi].clone(), top_line))
    }

    #[allow(clippy::too_many_arguments)]
    fn read_perks(&mut self, img: &RgbaImage, weapon: &Weapon, x0: f32, y0: f32, w: f32, h: f32, s: f32) -> Result<Vec<DetectedPerk>> {
        let circles = find_circles(img, x0, y0, w, h, s);
        let mut out = Vec::new();
        for (cx, cy, d) in circles {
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
            let Some((name, score, _)) = scored.first().cloned() else { continue };
            let margin = scored.get(1).map_or(1.0, |r| score - r.1);
            if score >= 0.5 {
                let uncertain = margin < 0.04;
                out.push(DetectedPerk { name, score, uncertain, x: cx - d / 2.0, y: cy - d / 2.0, d, alts: scored });
            }
        }
        Ok(out)
    }
}

/// Connected components of "bright" pixels in the grid region whose size fits a perk icon.
/// Returns circle centers and diameter.
fn find_circles(img: &RgbaImage, x0: f32, y0: f32, w: f32, h: f32, s: f32) -> Vec<(f32, f32, f32)> {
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
    let rows = cluster(seeds.iter().map(|s| s.1).collect());
    let mut cols = cluster(seeds.iter().map(|s| s.0).collect());
    let pitch = cols.windows(2).map(|w| w[1] - w[0]).filter(|&g| g > d_ref * 0.9).fold(f32::MAX, f32::min);
    if pitch < d_ref * 2.0 {
        let (first, last) = (cols[0], cols[cols.len() - 1]);
        let n = ((last - first) / pitch).round() as usize;
        let pitch = if n > 0 { (last - first) / n as f32 } else { pitch };
        cols = (0..=n).map(|k| first + k as f32 * pitch).collect();
    }
    let r = d_ref / 2.0 - 3.0;
    let mut out = Vec::new();
    for &cy in &rows {
        for &cx in &cols {
            let (mut on, mut total) = (0u32, 0u32);
            for y in (cy - r).max(0.0) as u32..((cy + r) as u32).min(rh) {
                for x in (cx - r).max(0.0) as u32..((cx + r) as u32).min(rw) {
                    let (dx, dy) = (x as f32 - cx, y as f32 - cy);
                    if dx * dx + dy * dy <= r * r {
                        total += 1;
                        on += fg(x, y) as u32;
                    }
                }
            }
            if total > 0 && on as f32 / total as f32 > 0.05 {
                out.push((x0 as f32 + cx, y0 as f32 + cy, d_ref));
            }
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
