//! The overlay: a click-through, always-on-top window that sits next to the in-game tooltip.
//! A worker thread captures the screen around the cursor, recognizes the tooltip and ranks it.

use crate::rank::{self, ArmorRank, Certainty, Rank, Verdict};
use crate::tooltip::{Found, Recognizer};
use crate::{data, ocr, win};
use anyhow::Result;
use eframe::egui::{self, Color32, RichText};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Clone)]
struct Shown {
    name: String,
    body: Body,
    /// Where the badge goes: top-left and width in physical screen pixels, beside the tooltip.
    x: i32,
    y: i32,
    w_px: i32,
    /// Monitor top and bottom, to keep the badge on screen.
    mon_y: (i32, i32),
}

impl Shown {
    /// Top edge for a badge `h` pixels tall: beside the tooltip's top, but never off the monitor.
    fn top(&self, h: i32) -> i32 {
        self.y.min(self.mon_y.1 - h).max(self.mon_y.0)
    }
}

#[derive(Clone)]
enum Body {
    /// `columns`: the perks read, grouped like the tooltip's perk grid (left to right, each
    /// column top to bottom), as (name, doubtful).
    Weapon { rank: Rank, columns: Vec<Vec<(String, bool)>> },
    Armor { rank: ArmorRank, stats: Vec<(&'static str, u32)>, certainty: Certainty },
    /// Found a tooltip, waiting for consecutive readings to agree.
    Reading,
}

impl Body {
    /// Everything the badge would say, to tell whether consecutive readings agree.
    fn key(&self, name: &str) -> String {
        match self {
            Body::Weapon { rank, columns } => {
                format!("{name}|{:?}|{}|{:?}|{columns:?}", rank.verdict, rank.grade, rank.certainty)
            }
            Body::Armor { rank, stats, certainty } => format!("{name}|{:?}|{}|{stats:?}|{certainty:?}", rank.verdict, rank.grade),
            Body::Reading => format!("{name}|reading"),
        }
    }

    fn certainty(&self) -> Option<&Certainty> {
        match self {
            Body::Weapon { rank, .. } => Some(&rank.certainty),
            Body::Armor { certainty, .. } => Some(certainty),
            Body::Reading => None,
        }
    }
}

/// Consecutive identical readings (~120 ms apart) before a badge is shown.
const STABLE: u32 = 3;

#[derive(Default)]
struct State {
    shown: Option<Shown>,
    status: String,
    /// Badge height in physical pixels, as last laid out by the UI.
    height_px: i32,
}

pub struct Options {
    /// Run even when Destiny 2 isn't the foreground window (for testing on screenshots).
    pub always: bool,
    /// Hide the overlay from every screen capture (also hides it from screen shares).
    pub hide_from_capture: bool,
    /// Recognize this image instead of the screen, as if it were at the cursor (preview/testing).
    pub demo: Option<String>,
}

const TITLE: &str = "d2-roll-overlay";

pub fn run(opts: Options) -> Result<()> {
    // Styles the window at creation (see `win`); must outlive window creation.
    let _hook = win::CreateHook::new(TITLE);
    let state = Arc::new(Mutex::new(State { status: "loading data…".into(), ..Default::default() }));
    let native = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(TITLE)
            .with_decorations(false)
            .with_transparent(true)
            .with_always_on_top()
            .with_mouse_passthrough(true)
            .with_taskbar(false)
            .with_active(false)
            .with_resizable(false)
            .with_inner_size([W, 220.0])
            .with_position([0.0, 0.0])
            // Hidden until there is a tooltip; the worker shows and hides it.
            .with_visible(false),
        wgpu_options: see_through_dx12(),
        ..Default::default()
    };
    eframe::run_native(
        TITLE,
        native,
        Box::new(move |cc| {
            let hwnd = window_handle(cc);
            if let Some(h) = hwnd {
                win::finish(h);
                if opts.hide_from_capture {
                    exclude_from_capture(h);
                }
            }
            let ctx = cc.egui_ctx.clone();
            let st = state.clone();
            let always = opts.always;
            let demo = opts.demo.clone();
            std::thread::spawn(move || {
                if let Err(e) = worker(&ctx, &st, always, hwnd, demo.as_deref()) {
                    st.lock().unwrap().status = format!("error: {e:#}");
                    ctx.request_repaint();
                }
            });
            Ok(Box::new(App { state, hwnd }))
        }),
    )
    .map_err(|e| anyhow::anyhow!("{e}"))
}

/// DX12 presenting through DirectComposition: the only way a wgpu window can be see-through on
/// Windows (Vulkan can't). Same as IrChad. `WGPU_BACKEND` and `WGPU_DX12_PRESENTATION_SYSTEM`
/// still override it.
fn see_through_dx12() -> eframe::egui_wgpu::WgpuConfiguration {
    use eframe::egui_wgpu::{WgpuSetup, WgpuSetupCreateNew};
    use eframe::wgpu;
    let mut setup = WgpuSetupCreateNew::without_display_handle();
    let desc = &mut setup.instance_descriptor;
    desc.backends = wgpu::Backends::from_env().unwrap_or(wgpu::Backends::DX12);
    desc.backend_options.dx12.presentation_system =
        wgpu::Dx12SwapchainKind::from_env().unwrap_or(wgpu::Dx12SwapchainKind::DxgiFromVisual);
    eframe::egui_wgpu::WgpuConfiguration { wgpu_setup: WgpuSetup::CreateNew(setup), ..Default::default() }
}

fn window_handle(cc: &eframe::CreationContext) -> Option<isize> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match cc.window_handle().ok()?.as_raw() {
        RawWindowHandle::Win32(w) => Some(w.hwnd.get()),
        _ => None,
    }
}

/// Removes the overlay from all screen captures, screen shares included.
fn exclude_from_capture(hwnd: isize) {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{SetWindowDisplayAffinity, WDA_EXCLUDEFROMCAPTURE};
    unsafe {
        let _ = SetWindowDisplayAffinity(HWND(hwnd as _), WDA_EXCLUDEFROMCAPTURE);
    }
}

/// Blacks out our own window in a capture whose top-left is at `origin` (screen pixels),
/// so the recognizer never reads the overlay's text. Unlike `exclude_from_capture`,
/// this keeps the overlay visible in screen shares and recordings.
fn mask_own_window(img: &mut image::RgbaImage, hwnd: isize, origin: (i32, i32)) {
    use windows::Win32::Foundation::{HWND, RECT};
    use windows::Win32::UI::WindowsAndMessaging::{GetWindowRect, IsWindowVisible};
    // A hidden window keeps its last rect, which may now lie over the next tooltip.
    if !unsafe { IsWindowVisible(HWND(hwnd as _)) }.as_bool() {
        return;
    }
    let mut r = RECT::default();
    if unsafe { GetWindowRect(HWND(hwnd as _), &mut r) }.is_err() {
        return;
    }
    let (w, h) = (img.width() as i32, img.height() as i32);
    let (x0, x1) = ((r.left - origin.0).clamp(0, w), (r.right - origin.0).clamp(0, w));
    let (y0, y1) = ((r.top - origin.1).clamp(0, h), (r.bottom - origin.1).clamp(0, h));
    for y in y0..y1 {
        for x in x0..x1 {
            img.put_pixel(x as u32, y as u32, image::Rgba([0, 0, 0, 255]));
        }
    }
}

fn destiny_focused() -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowTextW};
    let mut buf = [0u16; 256];
    let n = unsafe { GetWindowTextW(GetForegroundWindow(), &mut buf) };
    String::from_utf16_lossy(&buf[..n.max(0) as usize]).starts_with("Destiny 2")
}

fn cursor() -> (i32, i32) {
    use windows::Win32::Foundation::POINT;
    use windows::Win32::UI::WindowsAndMessaging::GetCursorPos;
    let mut p = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut p);
    }
    (p.x, p.y)
}

fn worker(ctx: &egui::Context, state: &Mutex<State>, always: bool, hwnd: Option<isize>, demo: Option<&str>) -> Result<()> {
    let demo = demo.map(image::open).transpose()?.map(|i| i.to_rgba8());
    let demo_at = demo.as_ref().map(|_| cursor());
    let mut rec = Recognizer::new(data::load()?);
    let ocr = ocr::Ocr::new()?;
    let visible = std::cell::Cell::new(false);
    let set = |shown: Option<Shown>, status: &str| {
        // Never call into the window while holding the lock: the UI thread takes it every frame.
        let height = state.lock().unwrap().height_px;
        // Place before showing, so it never flashes at its old spot. The UI refines the height.
        if let (Some(h), Some(n)) = (hwnd, &shown) {
            let height = if height > 0 { height } else { n.w_px / 2 };
            win::place(h, n.x, n.top(height), n.w_px, height);
        }
        let want = shown.is_some();
        {
            let mut s = state.lock().unwrap();
            s.shown = shown;
            s.status = status.to_string();
        }
        if want != visible.get() {
            visible.set(want);
            if let Some(h) = hwnd {
                win::show(h, want);
            }
        }
        if want {
            ctx.request_repaint();
        }
    };
    set(None, "ready");
    // The last inspect-view reading, so perks hidden under the game's perk tooltip while the
    // cursor hovers the grid keep counting (see `Tooltip::fill_from`).
    let mut last_inspect: Option<(crate::tooltip::Tooltip, std::time::Instant)> = None;
    // The latest reading and how many frames in a row it has come out the same.
    let mut pending: Option<(String, u32)> = None;
    // The reading the badge currently shows.
    let mut shown_key: Option<String> = None;
    loop {
        std::thread::sleep(Duration::from_millis(120));
        if demo.is_none() && !always && !destiny_focused() {
            (pending, shown_key) = (None, None);
            set(None, "waiting for Destiny 2");
            continue;
        }
        // Demo: pinned where the cursor was at startup, so the badge holds still.
        let (cx, cy) = match demo_at {
            Some(p) => p,
            None => cursor(),
        };
        let Ok(mon) = xcap::Monitor::from_point(cx, cy) else { continue };
        let (mx, my, mw, mh) = (mon.x()?, mon.y()?, mon.width()? as i32, mon.height()? as i32);
        let my_mon = my;
        // The tooltip opens beside the hovered item, so only look within ~1.2 tooltip
        // widths of the cursor (a tooltip is ~0.47 × screen height wide).
        let reach = (mh as f32 * 0.47 * 2.4) as i32;
        let x0 = (cx - mx - reach).clamp(0, mw);
        let x1 = (cx - mx + reach).clamp(0, mw);
        if x1 - x0 < 64 {
            continue;
        }
        // Demo: pretend the image sits at the cursor.
        let (x0, my) = match &demo {
            Some(_) => (cx - mx, cy),
            None => (x0, my),
        };
        let capture = match &demo {
            Some(d) => Ok(d.clone()),
            None => mon.capture_region(x0 as u32, 0, (x1 - x0) as u32, mh as u32),
        };
        let mut img = match capture {
            Ok(i) => i,
            Err(e) => {
                (pending, shown_key) = (None, None);
                set(None, &format!("capture failed: {e}"));
                continue;
            }
        };
        if let Some(h) = hwnd
            && demo.is_none()
        {
            mask_own_window(&mut img, h, (mx + x0, my));
        }
        let found = match rec.find(&ocr, &img) {
            Ok(f) => f,
            Err(e) => {
                (pending, shown_key) = (None, None);
                set(None, &format!("recognize failed: {e:#}"));
                continue;
            }
        };
        let Some(found) = found else {
            (pending, shown_key) = (None, None);
            set(None, "no tooltip");
            continue;
        };
        let (t_left, t_top, t_width, _) = found.rect();
        let name = found.name().to_string();
        let body = match found {
            Found::Weapon(mut tt) => {
                if tt.inspect {
                    // A brief gap (one missed frame) keeps the memory; closing the view and
                    // opening another copy takes longer, and a disagreeing cell resets it anyway.
                    if let Some((prev, at)) = &last_inspect
                        && at.elapsed() < Duration::from_secs(3)
                    {
                        tt.fill_from(prev);
                    }
                    last_inspect = Some((tt.clone(), std::time::Instant::now()));
                }
                Body::Weapon { rank: rank::rank_reading(&tt.weapon, &tt.perks, tt.missed_perks()), columns: perk_columns(&tt.perks) }
            }
            Found::Armor(at) => {
                let mut r = rank::rank_armor(&at.armor.tier, &at.stats, at.archetype, at.tier);
                // A printed tier decides the grade on its own; otherwise every stat matters.
                let n = at.stats.len();
                let certainty = if at.tier.is_some() || n == rank::STATS.len() || n == 0 {
                    Certainty::High
                } else if r.verdict == Verdict::Delete {
                    r.verdict = Verdict::Unsure;
                    Certainty::Low(format!("only {n} of 6 stats read"))
                } else {
                    Certainty::Medium(format!("only {n} of 6 stats read"))
                };
                Body::Armor { rank: r, stats: at.stats, certainty }
            }
        };
        // Beside the tooltip, on whichever side has room (all physical pixels).
        let ox = (mx + x0) as f32;
        let (left, right) = (ox + t_left, ox + t_left + t_width);
        let w_px = (W * mon.scale_factor().unwrap_or(1.0)).round() as i32;
        let gap = 12.0;
        let x = if right + gap + w_px as f32 <= (mx + mw) as f32 {
            right + gap
        } else {
            (left - gap - w_px as f32).max(mx as f32)
        };
        let y = (my as f32 + t_top).max(my as f32);
        let at = |name: String, body: Body| Shown {
            name,
            body,
            x: x.round() as i32,
            y: y.round() as i32,
            w_px,
            mon_y: (my_mon, my_mon + mh),
        };
        // Only show a verdict once it has read the same way on STABLE frames in a row: one bad
        // frame (fade-in, cursor over an icon) never reaches the screen.
        let key = body.key(&name);
        if pending.as_ref().is_some_and(|(k, _)| *k == key) {
            pending.as_mut().unwrap().1 += 1;
        } else {
            pending = Some((key.clone(), 1));
        }
        if pending.as_ref().unwrap().1 < STABLE {
            // Keep the badge only while this frame reads exactly what it shows. Matching on the
            // name alone isn't enough: deleting an item slides the next one into the same slot,
            // and it may be another copy of the same weapon with different perks. Otherwise
            // say it's still reading, never the previous item's verdict.
            if shown_key.as_ref() != Some(&key) {
                shown_key = None;
                set(Some(at(name, Body::Reading)), "settling");
            }
            continue;
        }
        shown_key = Some(key);
        set(Some(at(name, body)), "ok");
    }
}

struct App {
    state: Arc<Mutex<State>>,
    hwnd: Option<isize>,
}

const W: f32 = 420.0;
/// Body text size; egui's default (~12.5) is hard to read over a game from a normal distance.
const TEXT: f32 = 16.0;
const GOOD: Color32 = Color32::from_rgb(140, 210, 150);
const WANT: Color32 = Color32::from_rgb(200, 170, 110);
const DIM: Color32 = Color32::from_rgb(175, 175, 185);

/// The perks read, by grid column, as (name, doubtful).
fn perk_columns(perks: &[crate::tooltip::DetectedPerk]) -> Vec<Vec<(String, bool)>> {
    crate::tooltip::perk_columns(perks)
        .into_iter()
        .map(|c| c.into_iter().map(|p| (p.name.clone(), rank::doubtful(p))).collect())
        .collect()
}

/// One perk as read, in a box of fixed width so the list lines up as a table: outlined in green
/// when it counts toward the grade, `?` when unsure.
fn perk_chip(ui: &mut egui::Ui, name: &str, uncertain: bool, counts: bool, width: f32) {
    let text = if uncertain { format!("{name}?") } else { name.to_string() };
    let (color, stroke) = if counts { (GOOD, egui::Stroke::new(1.5, GOOD)) } else { (DIM, egui::Stroke::new(1.0, Color32::from_gray(70))) };
    let margin = egui::Margin::symmetric(5, 1);
    egui::Frame::new().stroke(stroke).corner_radius(4.0).inner_margin(margin).show(ui, |ui| {
        ui.set_width(width - margin.sum().x - 2.0 * stroke.width);
        let t = RichText::new(text).size(TEXT - 1.0).color(color);
        ui.label(if counts { t.strong() } else { t });
    });
}

/// The perks read, one row per tooltip column (numbered from the left), two boxes per line.
fn perk_table(ui: &mut egui::Ui, columns: &[Vec<(String, bool)>], counts: &[String]) {
    const GUTTER: f32 = 14.0;
    const GAP: f32 = 4.0;
    const PER_LINE: usize = 2;
    let chip_w = (ui.available_width() - GUTTER - GAP * PER_LINE as f32) / PER_LINE as f32;
    for (i, col) in columns.iter().enumerate() {
        for (j, line) in col.chunks(PER_LINE).enumerate() {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing = egui::vec2(GAP, 3.0);
                let n = if j == 0 { format!("{}", i + 1) } else { String::new() };
                ui.add_sized([GUTTER, 18.0], egui::Label::new(RichText::new(n).size(TEXT - 3.0).color(DIM)));
                for (name, unsure) in line {
                    perk_chip(ui, name, *unsure, counts.contains(name), chip_w);
                }
            });
        }
    }
}

fn weapon_details(ui: &mut egui::Ui, rank: &Rank, columns: &[Vec<(String, bool)>], accent: Color32) {
    if rank.trash {
        ui.label(RichText::new("On the community trash list").size(TEXT).color(accent));
    }
    for (label, best) in [("PvE", &rank.pve), ("PvP", &rank.pvp)] {
        let Some(b) = best else { continue };
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(format!("{label} {}", b.grade)).size(TEXT).strong().color(NEAR_WHITE));
            if !b.missing.is_empty() {
                ui.label(RichText::new(format!("wants {}", b.missing.join(", "))).size(TEXT).color(WANT));
            }
        });
    }
    if rank.verdict == Verdict::NoData {
        ui.label(RichText::new("No community wishlist entries for this weapon.").size(TEXT).color(Color32::GRAY));
    }
    ui.add_space(4.0);
    perk_table(ui, columns, &rank.counts);
}

fn armor_details(ui: &mut egui::Ui, rank: &ArmorRank, stats: &[(&'static str, u32)]) {
    let mut summary: Vec<String> = Vec::new();
    if rank.exotic {
        summary.push("Exotic".into());
    }
    match (rank.archetype, rank.legacy) {
        (Some(a), _) => summary.push(a.into()),
        (None, true) => summary.push("Legacy roll".into()),
        _ => {}
    }
    if let Some(t) = rank.tier {
        summary.push(format!("Tier {t}"));
    }
    if !stats.is_empty() {
        summary.push(format!("total {}", rank.total));
    }
    if !summary.is_empty() {
        ui.label(RichText::new(summary.join(" · ")).strong().color(NEAR_WHITE));
    }
    if stats.is_empty() {
        ui.label(RichText::new("Couldn't read this piece's stats.").color(Color32::GRAY));
        return;
    }
    // Focus stats first (primary, secondary, tertiary), then the rest.
    let mut ordered: Vec<&(&str, u32)> = rank.focus.iter().filter_map(|f| stats.iter().find(|s| s.0 == *f)).collect();
    ordered.extend(stats.iter().filter(|s| !rank.focus.contains(&s.0)));
    ui.horizontal_wrapped(|ui| {
        for (name, v) in ordered {
            let color = if rank.focus.contains(name) { GOOD } else { Color32::GRAY };
            ui.label(RichText::new(format!("{name} {v}")).color(color));
        }
    });
}
fn certainty_line(ui: &mut egui::Ui, c: &Certainty) {
    let (level, color, why) = match c {
        Certainty::High => ("High", GOOD, None),
        Certainty::Medium(w) => ("Medium", WANT, Some(w)),
        Certainty::Low(w) => ("Low", Color32::from_rgb(230, 110, 90), Some(w)),
    };
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new("Certainty").size(TEXT - 1.0).color(DIM));
        ui.label(RichText::new(level).size(TEXT - 1.0).strong().color(color));
        if let Some(w) = why {
            ui.label(RichText::new(format!("({w})")).size(TEXT - 1.0).color(DIM));
        }
    });
}

/// Pure white is the color key (`win`) and would be see-through, so text never uses it.
const NEAR_WHITE: Color32 = Color32::from_rgb(250, 250, 250);

impl eframe::App for App {
    fn clear_color(&self, _: &egui::Visuals) -> [f32; 4] {
        [0.0; 4]
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let shown = self.state.lock().unwrap().shown.clone();
        let Some(s) = shown else {
            // Nothing to show. eframe makes the window visible after its first frame regardless of
            // `with_visible(false)`, so hide it here too; the worker shows it again when needed.
            if let Some(h) = self.hwnd {
                win::show(h, false);
            }
            return;
        };
        let ppp = ctx.pixels_per_point();
        ui.style_mut().text_styles.insert(egui::TextStyle::Body, egui::FontId::proportional(TEXT));

        let (verdict, grade) = match &s.body {
            Body::Weapon { rank, .. } => (Some(rank.verdict), rank.grade),
            Body::Armor { rank, .. } => (Some(rank.verdict), rank.grade),
            Body::Reading => (None, ""),
        };
        let (accent, word) = match verdict {
            Some(Verdict::Keep) => (Color32::from_rgb(80, 200, 120), "KEEP"),
            Some(Verdict::Delete) => (Color32::from_rgb(230, 80, 70), "DELETE"),
            Some(Verdict::NoData) => (Color32::from_rgb(160, 160, 170), "NO DATA"),
            Some(Verdict::Unsure) => (WANT, "UNSURE"),
            None => (Color32::from_rgb(110, 110, 120), "READING..."),
        };
        // An unsure grade is only a best guess.
        let grade = if verdict == Some(Verdict::Unsure) { format!("{grade}?") } else { grade.to_string() };
        egui::Frame::new()
            .fill(Color32::from_rgba_unmultiplied(16, 14, 20, 235))
            .stroke(egui::Stroke::new(2.0, accent))
            .corner_radius(6.0)
            .inner_margin(10.0)
            .show(ui, |ui| {
                ui.set_width(W - 24.0);
                ui.horizontal(|ui| {
                    ui.label(RichText::new(word).size(26.0).strong().color(accent));
                    ui.label(RichText::new(grade).size(26.0).strong().color(NEAR_WHITE));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(RichText::new(&s.name).color(Color32::GRAY));
                    });
                });
                if verdict != Some(Verdict::NoData)
                    && let Some(c) = s.body.certainty()
                {
                    certainty_line(ui, c);
                }
                match &s.body {
                    Body::Weapon { rank, columns } => weapon_details(ui, rank, columns, accent),
                    Body::Armor { rank, stats, .. } => armor_details(ui, rank, stats),
                    Body::Reading => {}
                }
            });
        // Fit the window to the content (physical pixels; `win::place` skips no-ops).
        let height_px = ((ui.min_rect().height() + 4.0).max(40.0) * ppp).round() as i32;
        self.state.lock().unwrap().height_px = height_px;
        if let Some(h) = self.hwnd {
            win::place(h, s.x, s.top(height_px), s.w_px, height_px);
        }
    }
}
