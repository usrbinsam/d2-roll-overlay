//! Scores a detected roll against the wishlist.

use crate::data::{Roll, Weapon};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Keep,
    Delete,
    NoData,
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
    } else if trash || score < 0.6 {
        Verdict::Delete
    } else {
        Verdict::Keep
    };
    Rank { grade: g, verdict, score, pve, pvp, trash }
}
