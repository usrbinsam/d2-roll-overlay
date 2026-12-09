//! Scores a detected roll against the wishlist.

use crate::data::{Roll, Weapon};
use crate::tooltip::{DetectedPerk, perk_columns};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Keep,
    Delete,
    NoData,
    /// The reading could be wrong in a way that changes Keep/Delete.
    Unsure,
}

/// How far to trust a reading.
#[derive(Debug, Clone, PartialEq)]
pub enum Certainty {
    High,
    /// Something was read with low confidence, but no plausible misread changes the verdict.
    Medium(String),
    /// A plausible misread or a missed perk could change the verdict.
    Low(String),
}

/// Correct matches score ~0.7–0.9 and lead the runner-up by 0.1+; below either, a perk is
/// doubtful and only counts toward the verdict if every plausible alternative agrees.
const SOLID_SCORE: f32 = 0.65;
const SOLID_MARGIN: f32 = 0.08;
/// Barrel, mag, two traits: fewer columns than this means some weren't read.
const MIN_COLUMNS: usize = 4;

pub fn doubtful(p: &DetectedPerk) -> bool {
    p.uncertain || p.score < SOLID_SCORE || p.margin() < SOLID_MARGIN
}

/// Why the perk grid looks incompletely read, if it does: too few columns, or a hole
/// between columns wider than the grid's pitch.
fn missing_columns(perks: &[DetectedPerk]) -> Option<String> {
    let cols = perk_columns(perks);
    if cols.len() < MIN_COLUMNS {
        return Some(format!("only {} perk columns read", cols.len()));
    }
    let xs: Vec<f32> = cols.iter().map(|c| c[0].x).collect();
    let gaps: Vec<f32> = xs.windows(2).map(|w| w[1] - w[0]).collect();
    let pitch = gaps.iter().copied().fold(f32::MAX, f32::min);
    gaps.iter().any(|&g| g > pitch * 1.6).then(|| "a perk column wasn't read".to_string())
}

/// Ranks what the recognizer read, downgrading to `Unsure` when a doubtful perk (swapped for
/// its runner-up icon, or dropped), a missed column, or `unread` icon cells that matched no
/// perk could flip Keep/Delete.
pub fn rank_reading(weapon: &Weapon, perks: &[DetectedPerk], unread: usize) -> Rank {
    let have: Vec<String> = perks.iter().map(|p| p.name.clone()).collect();
    let mut r = rank(weapon, &have);
    if r.verdict == Verdict::NoData {
        return r;
    }
    let doubts: Vec<&DetectedPerk> = perks.iter().filter(|p| doubtful(p)).collect();
    let mut flip: Option<String> = None;
    for p in &doubts {
        let without: Vec<String> = have.iter().filter(|n| **n != p.name).cloned().collect();
        let mut variants = vec![(without.clone(), format!("{}? may be misread", p.name))];
        if let Some((alt, _, _)) = p.alts.get(1) {
            let mut v = without;
            v.push(alt.clone());
            variants.push((v, format!("{}? could be {alt}", p.name)));
        }
        if let Some((_, why)) = variants.into_iter().find(|(v, _)| rank(weapon, v).verdict != r.verdict) {
            flip = Some(why);
            break;
        }
    }
    let missing = match unread {
        0 => missing_columns(perks),
        1 => Some("1 perk icon couldn't be identified".to_string()),
        n => Some(format!("{n} perk icons couldn't be identified")),
    };
    r.certainty = match (flip, missing) {
        (Some(why), _) => {
            r.verdict = Verdict::Unsure;
            Certainty::Low(why)
        }
        // Unread perks can only add to the score, so a Keep stands; a Delete might not.
        (None, Some(why)) if r.verdict == Verdict::Delete => {
            r.verdict = Verdict::Unsure;
            Certainty::Low(why)
        }
        (None, Some(why)) => Certainty::Medium(why),
        (None, None) if !doubts.is_empty() => {
            let n = doubts.len();
            Certainty::Medium(format!("{n} perk{} unclear, verdict holds either way", if n == 1 { "" } else { "s" }))
        }
        (None, None) => Certainty::High,
    };
    r
}

#[derive(Debug, Clone)]
pub struct Rank {
    pub grade: &'static str,
    pub verdict: Verdict,
    /// 0..=1, weighted fraction of the best wishlist roll this item has.
    pub score: f32,
    pub pve: Option<Best>,
    pub pvp: Option<Best>,
    pub trash: bool,
    /// Perks on this item that are part of a best-matching wishlist roll (overall, PvE or PvP).
    pub counts: Vec<String>,
    pub certainty: Certainty,
}

#[derive(Debug, Clone)]
pub struct Best {
    pub score: f32,
    pub grade: &'static str,
    pub have: Vec<String>,
    pub missing: Vec<String>,
}

pub fn grade(score: f32) -> &'static str {
    match score {
        s if s >= 0.999 => "S",
        s if s >= 0.8 => "A",
        s if s >= 0.6 => "B",
        s if s >= 0.33 => "C",
        _ => "D",
    }
}

/// Traits (the last two perks of a wishlist roll; voltron lists barrel, mag, trait, trait)
/// weigh double: they make or break a weapon, barrels and mags are nice-to-have.
fn roll_score(roll: &Roll, have: &[String]) -> f32 {
    if roll.perks.is_empty() {
        return 1.0;
    }
    let n = roll.perks.len();
    let (mut got, mut total) = (0.0, 0.0);
    for (i, p) in roll.perks.iter().enumerate() {
        let w = if n >= 3 && i + 2 >= n { 2.0 } else { 1.0 };
        total += w;
        if have.contains(p) {
            got += w;
        }
    }
    got / total
}

fn best_of<'a>(rolls: impl Iterator<Item = &'a Roll>, have: &[String]) -> Option<Best> {
    let (score, roll) = rolls
        .map(|r| (roll_score(r, have), r))
        .max_by(|a, b| a.0.total_cmp(&b.0).then(b.1.perks.len().cmp(&a.1.perks.len())))?;
    Some(Best {
        score,
        grade: grade(score),
        have: roll.perks.iter().filter(|p| have.contains(p)).cloned().collect(),
        missing: roll.perks.iter().filter(|p| !have.contains(p)).cloned().collect(),
    })
}

pub fn rank(weapon: &Weapon, have: &[String]) -> Rank {
    let trash = weapon.trash.iter().any(|t| !t.is_empty() && t.iter().all(|p| have.contains(p)));
    let tagged = |tag: &'static str| move |r: &&Roll| r.tags.iter().any(|t| t == tag);
    let pve = best_of(weapon.rolls.iter().filter(tagged("pve")), have);
    let pvp = best_of(weapon.rolls.iter().filter(tagged("pvp")), have);
    let any = best_of(weapon.rolls.iter(), have);
    let score = any.as_ref().map_or(0.0, |b| b.score);
    let g = if any.is_some() { grade(score) } else { "?" };
    let verdict = if any.is_none() {
        Verdict::NoData
    } else if trash || !crate::config::get().keeps_weapon(g) {
        Verdict::Delete
    } else {
        Verdict::Keep
    };
    let mut counts: Vec<String> = Vec::new();
    for b in [&any, &pve, &pvp].into_iter().flatten() {
        for p in &b.have {
            if !counts.contains(p) {
                counts.push(p.clone());
            }
        }
    }
    Rank { grade: g, verdict, score, pve, pvp, trash, counts, certainty: Certainty::High }
}

// ---- armor ----

/// The six armor stats, in tooltip order. Pre-Edge of Fate armor shows the same values under
/// these names (Mobility → Weapons, Resilience → Health, …).
pub const STATS: [&str; 6] = ["Weapons", "Health", "Class", "Grenade", "Super", "Melee"];
pub const LEGACY_STATS: [&str; 6] = ["Mobility", "Resilience", "Recovery", "Discipline", "Intellect", "Strength"];

/// Armor 3.0 archetypes: (name, primary stat, secondary stat). The tertiary stat is random.
pub const ARCHETYPES: [(&str, &str, &str); 6] = [
    ("Brawler", "Melee", "Health"),
    ("Bulwark", "Health", "Class"),
    ("Grenadier", "Grenade", "Super"),
    ("Gunner", "Weapons", "Grenade"),
    ("Paragon", "Super", "Melee"),
    ("Specialist", "Class", "Weapons"),
];

/// Below this, the three off-focus stats of an archetype piece (0 at base; masterworking adds a
/// few points each) can't be mistaken for a legacy roll that spreads points over all six.
const OFF_FOCUS_MAX: u32 = 15;

#[derive(Debug, Clone)]
pub struct ArmorRank {
    pub grade: &'static str,
    pub verdict: Verdict,
    pub archetype: Option<&'static str>,
    /// Primary, secondary, tertiary: the stats the piece is built around (archetype armor only).
    pub focus: Vec<&'static str>,
    pub total: u32,
    pub tier: Option<u8>,
    /// Pre-Armor 3.0 roll: points spread over all six stats, no archetype.
    pub legacy: bool,
    pub exotic: bool,
}

/// Grades armor on what the tooltip shows. The tier, when read, decides it. Otherwise archetype
/// pieces grade on primary + secondary + tertiary (a Tier 5 piece has 30 + 25 + 20 = 75), and
/// legacy pieces on their total, capped at B because they can't match a high-tier archetype piece.
/// Exotics are always KEEP: they're one of a kind.
pub fn rank_armor(tier_name: &str, stats: &[(&'static str, u32)], archetype: Option<&'static str>, tier: Option<u8>) -> ArmorRank {
    let exotic = tier_name.eq_ignore_ascii_case("exotic");
    let total: u32 = stats.iter().map(|s| s.1).sum();
    let mut sorted = stats.to_vec();
    sorted.sort_by_key(|s| std::cmp::Reverse(s.1));
    let value = |name: &str| stats.iter().find(|s| s.0 == name).map_or(0, |s| s.1);

    let archetype = archetype.or_else(|| {
        if sorted.len() < STATS.len() || sorted[3..].iter().map(|s| s.1).sum::<u32>() > OFF_FOCUS_MAX {
            return None;
        }
        let (a, b) = (sorted[0].0, sorted[1].0);
        ARCHETYPES.iter().find(|t| (t.1 == a && t.2 == b) || (t.1 == b && t.2 == a)).map(|t| t.0)
    });
    let focus: Vec<&'static str> = match archetype.and_then(|a| ARCHETYPES.iter().find(|t| t.0 == a)) {
        Some(&(_, p, s)) => {
            let tertiary = sorted.iter().find(|x| x.0 != p && x.0 != s && x.1 > 0).map(|x| x.0);
            [Some(p), Some(s), tertiary].into_iter().flatten().collect()
        }
        None => vec![],
    };
    let legacy = archetype.is_none() && stats.len() == STATS.len();

    let grade = match tier {
        Some(5..) => "S",
        Some(4) => "A",
        Some(3) => "B",
        Some(2) => "C",
        Some(_) => "D",
        None if !focus.is_empty() => match focus.iter().map(|f| value(f)).sum::<u32>() {
            s if s >= 75 => "S",
            s if s >= 68 => "A",
            s if s >= 60 => "B",
            s if s >= 52 => "C",
            _ => "D",
        },
        None if legacy => match total {
            t if t >= 64 => "B",
            t if t >= 58 => "C",
            _ => "D",
        },
        None => "?",
    };
    let verdict = if exotic {
        Verdict::Keep
    } else {
        match grade {
            "?" => Verdict::NoData,
            g if crate::config::get().keeps_armor(g) => Verdict::Keep,
            _ => Verdict::Delete,
        }
    };
    ArmorRank { grade, verdict, archetype, focus, total, tier, legacy, exotic }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stats(v: [u32; 6]) -> Vec<(&'static str, u32)> {
        STATS.iter().copied().zip(v).collect()
    }

    #[test]
    fn infers_archetype_and_grades_focus() {
        // Gunner: Weapons 30, Grenade 25, tertiary Melee 20.
        let r = rank_armor("Legendary", &stats([30, 0, 0, 25, 0, 20]), None, None);
        assert_eq!(r.archetype, Some("Gunner"));
        assert_eq!(r.focus, ["Weapons", "Grenade", "Melee"]);
        assert_eq!((r.grade, r.verdict), ("S", Verdict::Keep));

        // Masterwork points on the off-focus stats don't hide the archetype.
        let r = rank_armor("Legendary", &stats([20, 5, 5, 16, 5, 11]), None, None);
        assert_eq!(r.archetype, Some("Gunner"));
        assert_eq!((r.grade, r.verdict), ("D", Verdict::Delete));
    }

    #[test]
    fn tier_overrides_stats() {
        let r = rank_armor("Legendary", &stats([20, 0, 0, 16, 0, 11]), Some("Gunner"), Some(4));
        assert_eq!(r.grade, "A");
    }

    #[test]
    fn legacy_roll() {
        let r = rank_armor("Legendary", &stats([2, 20, 16, 10, 12, 6]), None, None);
        assert!(r.legacy && r.archetype.is_none());
        assert_eq!((r.grade, r.verdict), ("B", Verdict::Keep));
        assert_eq!(rank_armor("Legendary", &stats([2, 10, 16, 10, 12, 6]), None, None).grade, "D");
    }

    #[test]
    fn exotics_are_kept_and_unread_stats_are_no_data() {
        assert_eq!(rank_armor("Exotic", &stats([2, 10, 16, 10, 12, 6]), None, None).verdict, Verdict::Keep);
        assert_eq!(rank_armor("Legendary", &[], None, None).verdict, Verdict::NoData);
    }
}
