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
    let Some(tt) = rec.find(&ocr, &img)? else {
        println!("no weapon tooltip found ({:?})", t0.elapsed());
        return Ok(());
    };
    println!("{} ({}, {}) in {:?}", tt.weapon.name, tt.weapon.kind, tt.weapon.tier, t0.elapsed());
    println!("panel at ({:.0},{:.0}) {:.0}x{:.0}", tt.left, tt.top, tt.width, tt.height);
    for p in &tt.perks {
        let alts: Vec<String> = p.alts.iter().skip(1).map(|(n, s, _)| format!("{n} {s:.2}")).collect();
        let flag = if p.uncertain { " (uncertain)" } else { "" };
        println!("  {:<24} {:.2}{flag}   next: {}", p.name, p.score, alts.join(", "));
    }
    let have: Vec<String> = tt.perks.iter().map(|p| p.name.clone()).collect();
    let r = rank::rank(&tt.weapon, &have);
    println!("=> {:?}, grade {} (score {:.2}){}", r.verdict, r.grade, r.score, if r.trash { ", trash-listed" } else { "" });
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
        None | Some("--always" | "--hide-from-capture" | "--demo") => overlay::run(overlay::Options {
            always: args.iter().any(|a| a == "--always"),
            hide_from_capture: args.iter().any(|a| a == "--hide-from-capture"),
            demo: args.iter().position(|a| a == "--demo").and_then(|i| args.get(i + 1)).cloned(),
        })?,
        Some("update") => {
            data::update()?;
        }
        Some("analyze") if args.len() > 2 => analyze(&args[2])?,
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
        let tt = rec.find(&ocr::Ocr::new().unwrap(), &img).unwrap().expect("tooltip");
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
}
