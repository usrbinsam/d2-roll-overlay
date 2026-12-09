mod config;
mod data;
mod ocr;
mod overlay;
mod rank;
mod tooltip;
mod win;

use anyhow::Result;

fn analyze(path: &str) -> Result<()> {
    let img = image::open(path)?.to_rgba8();
    let mut rec = tooltip::Recognizer::new(data::load()?);
    let ocr = ocr::Ocr::new()?;
    let t0 = std::time::Instant::now();
    let tt = match rec.find(&ocr, &img)? {
        None => {
            println!("no weapon or armor tooltip found ({:?})", t0.elapsed());
            return Ok(());
        }
        Some(tooltip::Found::Armor(a)) => {
            println!("{} ({}, {}) in {:?}", a.armor.name, a.armor.kind, a.armor.tier, t0.elapsed());
            println!("panel at ({:.0},{:.0}) {:.0}x{:.0}", a.left, a.top, a.width, a.height);
            println!("  read: archetype {:?}, tier {:?}, stats {:?}", a.archetype, a.tier, a.stats);
            let r = rank::rank_armor(&a.armor.tier, &a.stats, a.archetype, a.tier);
            println!(
                "=> {:?}, grade {} (total {}){}{}",
                r.verdict,
                r.grade,
                r.total,
                r.archetype.map(|a| format!(", {a}: {}", r.focus.join(" / "))).unwrap_or_default(),
                if r.legacy { ", legacy roll" } else { "" },
            );
            return Ok(());
        }
        Some(tooltip::Found::Weapon(t)) => t,
    };
    println!("{} ({}, {}) in {:?}", tt.weapon.name, tt.weapon.kind, tt.weapon.tier, t0.elapsed());
    println!("panel at ({:.0},{:.0}) {:.0}x{:.0}", tt.left, tt.top, tt.width, tt.height);
    for p in &tt.perks {
        let alts: Vec<String> = p.alts.iter().skip(1).map(|(n, s, _)| format!("{n} {s:.2}")).collect();
        let flag = if p.uncertain { " (uncertain)" } else { "" };
        println!("  {:<24} {:.2}{flag}   next: {}", p.name, p.score, alts.join(", "));
    }
    let r = rank::rank_reading(&tt.weapon, &tt.perks, tt.missed_perks());
    println!("=> {:?}, grade {} (score {:.2}){}", r.verdict, r.grade, r.score, if r.trash { ", trash-listed" } else { "" });
    println!("  certainty {:?}", r.certainty);
    for (label, b) in [("PvE", &r.pve), ("PvP", &r.pvp)] {
        if let Some(b) = b {
            println!("  {label} {} ({:.2}): has {:?}, wants {:?}", b.grade, b.score, b.have, b.missing);
        }
    }
    if std::env::var_os("D2_DEBUG").is_some() {
        tooltip::debug_sheet(&img, &tt, std::path::Path::new("debug-sheet.png"))?;
        println!("wrote debug-sheet.png");
    }
    Ok(())
}

/// Saves a full screenshot of the monitor under the cursor after a delay, for bug reports.
fn snap(delay: u64) -> Result<()> {
    eprintln!("capturing in {delay}s — hover an item in game…");
    std::thread::sleep(std::time::Duration::from_secs(delay));
    let mut p = windows::Win32::Foundation::POINT::default();
    unsafe { windows::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut p)? };
    let img = xcap::Monitor::from_point(p.x, p.y)?.capture_image()?;
    let name = format!("snap-{}.png", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.as_secs());
    img.save(&name)?;
    eprintln!("saved {name}");
    Ok(())
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().collect();
    match args.get(1).map(String::as_str) {
        None | Some("--always" | "--hide-from-capture" | "--demo") => {
            let c = config::load()?;
            eprintln!("KEEP weapons graded {} or better, armor {} or better ({})", c.keep_weapons, c.keep_armor, config::path().display());
            overlay::run(overlay::Options {
                always: args.iter().any(|a| a == "--always"),
                hide_from_capture: args.iter().any(|a| a == "--hide-from-capture"),
                demo: args.iter().position(|a| a == "--demo").and_then(|i| args.get(i + 1)).cloned(),
            })?
        }
        Some("update") => {
            data::update()?;
        }
        Some("analyze") if args.len() > 2 => {
            config::load()?;
            analyze(&args[2])?
        }
        Some("snap") => snap(args.get(2).and_then(|s| s.parse().ok()).unwrap_or(5))?,
        _ => eprintln!(
            "usage:\n  d2-roll-overlay              run the overlay (while Destiny 2 is focused)\n  d2-roll-overlay --always     run the overlay regardless of focus (testing)\n  d2-roll-overlay --hide-from-capture  also hide the overlay from screen shares/recordings\n  d2-roll-overlay --demo <png>  show the badge for a screenshot, placed at the cursor\n  d2-roll-overlay update       refresh manifest + wishlist\n  d2-roll-overlay analyze <png>  rank a screenshot (D2_DEBUG=1 for details)\n  d2-roll-overlay snap [secs]  save a screenshot of the screen under the cursor"
        ),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Needs the data index (`d2-roll-overlay update`) and Windows OCR.
    #[test]
    #[ignore = "needs data/ and network for icons"]
    fn prolonged_engagement_screenshot() {
        let img = image::open("tests/fixtures/prolonged_engagement.png").unwrap().to_rgba8();
        let mut rec = tooltip::Recognizer::new(data::load().unwrap());
        let Some(tooltip::Found::Weapon(tt)) = rec.find(&ocr::Ocr::new().unwrap(), &img).unwrap() else {
            panic!("no weapon tooltip");
        };
        assert_eq!(tt.weapon.name, "Prolonged Engagement");
        let names: Vec<&str> = tt.perks.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "Arrowhead Brake", "Appended Mag", "Proximity Power", "Multikill Clip", "Vanguard Determination",
                "Polygonal Rifling", "Light Mag", "Demolitionist", "Tap the Trigger", "Veist Stinger",
            ]
        );
        assert!(tt.perks.iter().all(|p| !p.uncertain));
    }

    /// The full-screen inspect view (right-click an item), where OCR misses the type line.
    #[test]
    #[ignore = "needs data/ and network for icons"]
    fn chroma_rush_inspect_screenshot() {
        let img = image::open("tests/fixtures/chroma_rush_detail.png").unwrap().to_rgba8();
        let mut rec = tooltip::Recognizer::new(data::load().unwrap());
        let Some(tooltip::Found::Weapon(tt)) = rec.find(&ocr::Ocr::new().unwrap(), &img).unwrap() else {
            panic!("no weapon found");
        };
        assert_eq!(tt.weapon.name, "Chroma Rush");
        let names: Vec<&str> = tt.perks.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "Full Bore", "Accurized Rounds", "Dynamic Sway Reduction", "Target Lock", "Splicer Surge", "Kill Tracker",
                "Smallbore", "Tactical Mag", "Stopping Power", "Kinetic Tremors", "Crucible Tracker",
            ]
        );
        assert!(tt.perks.iter().all(|p| !p.uncertain));
    }

    const SPARE_RATIONS: [&str; 13] = [
        "Fluted Barrel", "Tactical Mag", "Snapshot Sights", "Kill Clip", "Gun and Run", "Kill Tracker",
        "Smallbore", "Extended Mag", "Moving Target", "Eye of the Storm", "Crucible Tracker",
        "Firefly", "One for All",
    ];

    fn spare_rations(rec: &mut tooltip::Recognizer, ocr: &ocr::Ocr, file: &str) -> tooltip::Tooltip {
        let img = image::open(format!("tests/fixtures/{file}")).unwrap().to_rgba8();
        let Some(tooltip::Found::Weapon(tt)) = rec.find(ocr, &img).unwrap() else {
            panic!("no weapon found in {file}");
        };
        assert_eq!(tt.weapon.name, "Spare Rations");
        assert!(tt.inspect);
        tt
    }

    /// The cursor parked in an empty grid cell is not a perk.
    #[test]
    #[ignore = "needs data/ and network for icons"]
    fn cursor_in_empty_cell_is_not_a_perk() {
        let (mut rec, ocr) = (tooltip::Recognizer::new(data::load().unwrap()), ocr::Ocr::new().unwrap());
        let tt = spare_rations(&mut rec, &ocr, "spare_rations_cursor_empty_cell.png");
        let names: Vec<&str> = tt.perks.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, SPARE_RATIONS);
    }

    /// Hovering a perk opens the game's tooltip over part of the grid; the earlier reading of the
    /// same view fills the hidden cells back in.
    #[test]
    #[ignore = "needs data/ and network for icons"]
    fn hidden_perks_filled_from_previous_reading() {
        let (mut rec, ocr) = (tooltip::Recognizer::new(data::load().unwrap()), ocr::Ocr::new().unwrap());
        let full = spare_rations(&mut rec, &ocr, "spare_rations_detail.png");
        for file in ["spare_rations_hover_mag.png", "spare_rations_hover_origin.png"] {
            let mut tt = spare_rations(&mut rec, &ocr, file);
            assert!(tt.perks.len() < SPARE_RATIONS.len(), "{file} should hide some perks");
            assert!(tt.fill_from(&full), "{file}");
            let names: Vec<&str> = tt.perks.iter().map(|p| p.name.as_str()).collect();
            assert_eq!(names, SPARE_RATIONS, "{file}");
        }
        // Another weapon's reading is never merged in.
        let other = image::open("tests/fixtures/chroma_rush_detail.png").unwrap().to_rgba8();
        let Some(tooltip::Found::Weapon(other)) = rec.find(&ocr, &other).unwrap() else { panic!() };
        let mut tt = spare_rations(&mut rec, &ocr, "spare_rations_hover_mag.png");
        assert!(!tt.fill_from(&other));
    }

    /// OCR merges the vault's item count ("952") into the name line when the tooltip opens
    /// beside it.
    #[test]
    #[ignore = "needs data/ and network for icons"]
    fn name_merged_with_vault_count() {
        let img = image::open("tests/fixtures/service_revolver_vault_count.png").unwrap().to_rgba8();
        let mut rec = tooltip::Recognizer::new(data::load().unwrap());
        let Some(tooltip::Found::Weapon(tt)) = rec.find(&ocr::Ocr::new().unwrap(), &img).unwrap() else {
            panic!("no weapon tooltip");
        };
        assert_eq!(tt.weapon.name, "Service Revolver");
        assert_eq!(tt.perks.len(), 10);
        assert!(tt.unread.is_empty());
    }

    /// The game's perk popup hides cells; without the earlier reading that must never say DELETE.
    #[test]
    #[ignore = "needs data/ and network for icons"]
    fn covered_perks_are_unsure_not_delete() {
        let (mut rec, ocr) = (tooltip::Recognizer::new(data::load().unwrap()), ocr::Ocr::new().unwrap());
        let tt = spare_rations(&mut rec, &ocr, "spare_rations_hover_mag.png");
        assert!(!tt.unread.is_empty());
        let r = rank::rank_reading(&tt.weapon, &tt.perks, tt.missed_perks());
        assert_eq!(r.verdict, rank::Verdict::Unsure);
        // A clean reading of the same weapon is confident.
        let full = spare_rations(&mut rec, &ocr, "spare_rations_detail.png");
        let r = rank::rank_reading(&full.weapon, &full.perks, full.missed_perks());
        assert_eq!((r.verdict, r.certainty), (rank::Verdict::Keep, rank::Certainty::High));
    }

    /// The square masterwork slot at the end of the first row is not a missed perk.
    #[test]
    #[ignore = "needs data/ and network for icons"]
    fn masterwork_slot_is_not_a_missed_perk() {
        let img = image::open("tests/fixtures/relentless_vault_masterwork.png").unwrap().to_rgba8();
        let mut rec = tooltip::Recognizer::new(data::load().unwrap());
        let Some(tooltip::Found::Weapon(tt)) = rec.find(&ocr::Ocr::new().unwrap(), &img).unwrap() else {
            panic!("no weapon tooltip");
        };
        assert_eq!(tt.weapon.name, "Relentless");
        assert_eq!(tt.missed_perks(), 0);
        let r = rank::rank_reading(&tt.weapon, &tt.perks, tt.missed_perks());
        assert_eq!((r.verdict, r.certainty), (rank::Verdict::Keep, rank::Certainty::High));
    }

    /// The vault tooltip's second row of perks is dim grey rings, none a clean circle on its own.
    #[test]
    #[ignore = "needs data/ and network for icons"]
    fn dim_second_row_in_vault_tooltip() {
        let img = image::open("tests/fixtures/gridskipper_vault_dim_row.png").unwrap().to_rgba8();
        let mut rec = tooltip::Recognizer::new(data::load().unwrap());
        let Some(tooltip::Found::Weapon(tt)) = rec.find(&ocr::Ocr::new().unwrap(), &img).unwrap() else {
            panic!("no weapon tooltip");
        };
        assert_eq!(tt.weapon.name, "Gridskipper");
        let names: Vec<&str> = tt.perks.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "Chambered Compensator", "Appended Mag", "Lone Wolf", "Frenzy", "Splicer Surge",
                "Extended Barrel", "Flared Magwell", "Demolitionist", "Destabilizing Rounds",
            ]
        );
        let r = rank::rank_reading(&tt.weapon, &tt.perks, tt.missed_perks());
        assert_eq!((r.verdict, r.grade), (rank::Verdict::Keep, "S"));
    }

    /// Armor inspect view in "Build Stats" mode: the piece's stats are the green ▲ deltas.
    #[test]
    #[ignore = "needs data/"]
    fn luminopotent_mask_inspect_screenshot() {
        let img = image::open("tests/fixtures/luminopotent_mask_detail.png").unwrap().to_rgba8();
        let mut rec = tooltip::Recognizer::new(data::load().unwrap());
        let Some(tooltip::Found::Armor(a)) = rec.find(&ocr::Ocr::new().unwrap(), &img).unwrap() else {
            panic!("no armor found");
        };
        assert_eq!(a.armor.name, "Luminopotent Mask");
        assert_eq!(a.stats, [("Health", 2), ("Melee", 2), ("Grenade", 6), ("Super", 8), ("Class", 16), ("Weapons", 35)]);
        assert_eq!(a.tier, Some(2));
    }
}
