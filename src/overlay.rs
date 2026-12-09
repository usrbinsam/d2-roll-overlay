//! The overlay: a click-through, always-on-top window that sits next to the in-game tooltip.
//! A worker thread captures the screen around the cursor, recognizes the tooltip and ranks it.

use crate::rank::{self, ArmorRank, Rank, Verdict};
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
    Weapon { rank: Rank, perks: Vec<(String, bool)> },
    Armor { rank: ArmorRank, stats: Vec<(&'static str, u32)> },
}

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
    use windows::Win32::UI::WindowsAndMessaging::GetWindowRect;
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
    loop {
        std::thread::sleep(Duration::from_millis(120));
        if demo.is_none() && !always && !destiny_focused() {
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
                set(None, &format!("recognize failed: {e:#}"));
                continue;
            }
        };
        let Some(found) = found else {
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
                let have: Vec<String> = tt.perks.iter().map(|p| p.name.clone()).collect();
                Body::Weapon {
                    rank: rank::rank(&tt.weapon, &have),
                    perks: tt.perks.iter().map(|p| (p.name.clone(), p.uncertain)).collect(),
                }
            }
            Found::Armor(at) => Body::Armor {
                rank: rank::rank_armor(&at.armor.tier, &at.stats, at.archetype, at.tier),
                stats: at.stats,
            },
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
        set(
            Some(Shown {
                name,
                body,
                x: x.round() as i32,
                y: y.round() as i32,
                w_px,
                mon_y: (my_mon, my_mon + mh),
            }),
            "ok",
        );
    }
}

struct App {
    state: Arc<Mutex<State>>,
    hwnd: Option<isize>,
}

const W: f32 = 380.0;
const GOOD: Color32 = Color32::from_rgb(140, 210, 150);
const WANT: Color32 = Color32::from_rgb(200, 170, 110);

fn weapon_details(ui: &mut egui::Ui, rank: &Rank, perks: &[(String, bool)], accent: Color32) {
    if rank.trash {
        ui.label(RichText::new("On the community trash list").color(accent));
    }
    for (label, best) in [("PvE", &rank.pve), ("PvP", &rank.pvp)] {
        let Some(b) = best else { continue };
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(format!("{label} {}", b.grade)).strong().color(NEAR_WHITE));
            if !b.have.is_empty() {
                ui.label(RichText::new(b.have.join(", ")).color(GOOD));
            }
            if !b.missing.is_empty() {
                ui.label(RichText::new(format!("wants {}", b.missing.join(", "))).color(WANT));
            }
        });
    }
    if rank.verdict == Verdict::NoData {
        ui.label(RichText::new("No community wishlist entries for this weapon.").color(Color32::GRAY));
    }
    ui.add_space(2.0);
    let read: Vec<String> = perks.iter().map(|(n, unsure)| if *unsure { format!("{n}?") } else { n.clone() }).collect();
    ui.label(RichText::new(format!("read: {}", read.join(", "))).small().color(Color32::DARK_GRAY));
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

        let (verdict, grade) = match &s.body {
            Body::Weapon { rank, .. } => (rank.verdict, rank.grade),
            Body::Armor { rank, .. } => (rank.verdict, rank.grade),
        };
        let (accent, word) = match verdict {
            Verdict::Keep => (Color32::from_rgb(80, 200, 120), "KEEP"),
            Verdict::Delete => (Color32::from_rgb(230, 80, 70), "DELETE"),
            Verdict::NoData => (Color32::from_rgb(160, 160, 170), "NO DATA"),
        };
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
                match &s.body {
                    Body::Weapon { rank, perks } => weapon_details(ui, rank, perks, accent),
                    Body::Armor { rank, stats } => armor_details(ui, rank, stats),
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
