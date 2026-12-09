//! Win32 plumbing that makes the eframe window a real overlay: see-through where egui draws
//! nothing, no frame or DWM drop shadow, click-through, never activated, out of Alt+Tab.
//!
//! Adapted from IrChad's game overlay (chad-desktop/src/platform/overlay.rs). The key points:
//! - winit keeps `WS_CAPTION`/system menu on undecorated windows and DWM shadows those, so the
//!   window procedure is wrapped to force a plain `WS_POPUP`.
//! - The layered/transparent extended style and a white color key are set once, on `WM_CREATE`
//!   (via a CBT hook), and frozen: restyling a window that's already up can leave DWM showing
//!   its white redirection surface. That surface sits above wgpu's DirectComposition content and
//!   the key hides it. Consequence: the overlay must never draw pure white.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::UI::WindowsAndMessaging as wm;

/// The color key (COLORREF white).
const WHITE: u32 = 0x00ff_ffff;

static HOOK_TITLE: std::sync::Mutex<Vec<u16>> = std::sync::Mutex::new(Vec::new());
static CREATED_UNDER_HOOK: AtomicBool = AtomicBool::new(false);
static EX_FROZEN: AtomicBool = AtomicBool::new(false);
static WINIT_PROC: AtomicUsize = AtomicUsize::new(0);

/// While alive, a window this thread creates titled `title` is styled as the overlay on
/// `WM_CREATE`, before winit or wgpu touch it. Create it before `eframe::run_native`.
pub struct CreateHook(wm::HHOOK);

impl CreateHook {
    pub fn new(title: &str) -> Self {
        use windows_sys::Win32::System::Threading::GetCurrentThreadId;
        *HOOK_TITLE.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = title.encode_utf16().collect();
        // SAFETY: a hook on our own thread, removed on drop; `on_create` matches HOOKPROC.
        Self(unsafe { wm::SetWindowsHookExW(wm::WH_CBT, Some(on_create), std::ptr::null_mut(), GetCurrentThreadId()) })
    }
}

impl Drop for CreateHook {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: the hook `new` installed.
            unsafe { wm::UnhookWindowsHookEx(self.0) };
        }
    }
}

unsafe extern "system" fn on_create(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    // SAFETY: for HCBT_CREATEWND, wParam is the new window and lParam a valid CBT_CREATEWNDW
    // for the duration of the call; the name is read up to its NUL, no further than our title.
    unsafe {
        if code == wm::HCBT_CREATEWND as i32 {
            let cs = (*(lp as *const wm::CBT_CREATEWNDW)).lpcs;
            let want = HOOK_TITLE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let name = if cs.is_null() { std::ptr::null() } else { (*cs).lpszName };
            // A class atom or ordinal is a small number, not a string.
            let ours = name as usize > 0xffff && {
                let mut i = 0;
                while i < want.len() && *name.add(i) == want[i] {
                    i += 1;
                }
                i == want.len() && *name.add(i) == 0
            };
            if ours {
                wrap_proc(wp as HWND);
                CREATED_UNDER_HOOK.store(true, Relaxed);
            }
        }
        wm::CallNextHookEx(std::ptr::null_mut(), code, wp, lp)
    }
}

/// Puts `no_caption` in front of winit's window procedure, once.
///
/// # Safety
/// `w` is a window of this thread.
unsafe fn wrap_proc(w: HWND) {
    let mine = no_caption as *const () as isize;
    // SAFETY: per the contract; winit's procedure is kept for `no_caption` to call.
    unsafe {
        let prev = wm::GetWindowLongPtrW(w, wm::GWLP_WNDPROC);
        if prev != mine {
            WINIT_PROC.store(prev as usize, Relaxed);
            CREATED_UNDER_HOOK.store(false, Relaxed);
            EX_FROZEN.store(false, Relaxed);
            wm::SetWindowLongPtrW(w, wm::GWLP_WNDPROC, mine);
        }
    }
}

const FRAME: u32 = wm::WS_CAPTION | wm::WS_SYSMENU | wm::WS_THICKFRAME | wm::WS_MINIMIZEBOX | wm::WS_MAXIMIZEBOX;

/// winit's window procedure minus non-client painting, with the overlay's styles kept.
unsafe extern "system" fn no_caption(w: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let prev = WINIT_PROC.load(Relaxed);
    // SAFETY: `prev` is the procedure this window had before ours replaced it. For
    // WM_STYLECHANGING, lParam is a valid, writable STYLESTRUCT.
    unsafe {
        let winit: wm::WNDPROC = std::mem::transmute::<usize, wm::WNDPROC>(prev);
        if winit.is_none() {
            return wm::DefWindowProcW(w, msg, wp, lp);
        }
        match msg {
            wm::WM_NCPAINT => 0,
            wm::WM_MOUSEACTIVATE => wm::MA_NOACTIVATE as isize,
            // -1 tells DefWindowProc not to repaint the frame; winit still sees focus changes.
            wm::WM_NCACTIVATE => wm::CallWindowProcW(winit, w, msg, wp, -1),
            wm::WM_CREATE => {
                let r = wm::CallWindowProcW(winit, w, msg, wp, lp);
                if CREATED_UNDER_HOOK.load(Relaxed) {
                    let want = wm::WS_EX_LAYERED | wm::WS_EX_TRANSPARENT | wm::WS_EX_TOOLWINDOW | wm::WS_EX_NOACTIVATE;
                    let ex = (wm::GetWindowLongPtrW(w, wm::GWL_EXSTYLE) | want as isize) & !(wm::WS_EX_APPWINDOW as isize);
                    wm::SetWindowLongPtrW(w, wm::GWL_EXSTYLE, ex);
                    wm::SetLayeredWindowAttributes(w, WHITE, 0, wm::LWA_COLORKEY);
                    EX_FROZEN.store(true, Relaxed);
                }
                r
            }
            wm::WM_STYLECHANGING => {
                let s = &mut *(lp as *mut wm::STYLESTRUCT);
                if wp as i32 == wm::GWL_EXSTYLE && EX_FROZEN.load(Relaxed) {
                    s.styleNew = s.styleOld;
                } else if wp as i32 == wm::GWL_STYLE {
                    s.styleNew = (s.styleNew & !FRAME) | wm::WS_POPUP;
                }
                wm::CallWindowProcW(winit, w, msg, wp, lp)
            }
            _ => wm::CallWindowProcW(winit, w, msg, wp, lp),
        }
    }
}

/// One-time finishing after creation: plain popup style, no DWM border or rounded corners.
pub fn finish(hwnd: isize) {
    use windows_sys::Win32::Graphics::Dwm::{
        DWMWA_BORDER_COLOR, DWMWA_COLOR_NONE, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DONOTROUND, DwmSetWindowAttribute,
    };
    let w = hwnd as HWND;
    // SAFETY: plain Win32 calls on our own window; pointers outlive their calls and the
    // attribute sizes match their types.
    unsafe {
        let style = wm::GetWindowLongPtrW(w, wm::GWL_STYLE);
        if style & FRAME as isize != 0 || style & wm::WS_POPUP as isize == 0 {
            wm::SetWindowLongPtrW(w, wm::GWL_STYLE, (style & !(FRAME as isize)) | wm::WS_POPUP as isize);
            wm::SetWindowPos(
                w,
                std::ptr::null_mut(),
                0,
                0,
                0,
                0,
                wm::SWP_NOMOVE | wm::SWP_NOSIZE | wm::SWP_NOZORDER | wm::SWP_NOACTIVATE | wm::SWP_FRAMECHANGED,
            );
        }
        let (mut key, mut alpha, mut flags) = (0u32, 0u8, 0u32);
        let keyed = wm::GetLayeredWindowAttributes(w, &mut key, &mut alpha, &mut flags) != 0
            && flags & wm::LWA_COLORKEY != 0
            && key == WHITE;
        if !keyed {
            wm::SetLayeredWindowAttributes(w, WHITE, 0, wm::LWA_COLORKEY);
        }
        let none = DWMWA_COLOR_NONE;
        DwmSetWindowAttribute(w, DWMWA_BORDER_COLOR as u32, (&raw const none).cast(), size_of::<u32>() as u32);
        let square = DWMWCP_DONOTROUND;
        DwmSetWindowAttribute(w, DWMWA_WINDOW_CORNER_PREFERENCE as u32, (&raw const square).cast(), size_of::<i32>() as u32);
    }
}

/// Moves/resizes in physical pixels (egui would scale by the wrong monitor on mixed-DPI
/// setups), keeping it topmost. No-op when already there. Asynchronous, so it never blocks
/// on the window's thread (calls from the worker are queued in order with `show`).
pub fn place(hwnd: isize, x: i32, y: i32, w: i32, h: i32) {
    use windows_sys::Win32::Foundation::RECT;
    let win = hwnd as HWND;
    // SAFETY: plain Win32 calls on our own window.
    unsafe {
        let mut r = RECT { left: 0, top: 0, right: 0, bottom: 0 };
        let there = wm::GetWindowRect(win, &mut r) != 0 && [r.left, r.top, r.right - r.left, r.bottom - r.top] == [x, y, w, h];
        if !there {
            wm::SetWindowPos(win, wm::HWND_TOPMOST, x, y, w, h, wm::SWP_NOACTIVATE | wm::SWP_ASYNCWINDOWPOS);
        }
    }
}

/// Shows (without activating) or hides the window. Safe to call from any thread.
pub fn show(hwnd: isize, visible: bool) {
    let cmd = if visible { wm::SW_SHOWNOACTIVATE } else { wm::SW_HIDE };
    // SAFETY: async variant, doesn't block on the window's thread.
    unsafe {
        wm::ShowWindowAsync(hwnd as HWND, cmd);
    }
}
