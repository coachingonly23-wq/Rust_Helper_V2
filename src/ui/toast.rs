use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;
use windows::Win32::Graphics::Dwm::{DWMWA_WINDOW_CORNER_PREFERENCE, DwmSetWindowAttribute};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, InvalidateRect, MONITOR_DEFAULTTONEAREST, MonitorFromPoint, ValidateRect,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::SystemInformation::GetTickCount64;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GWLP_USERDATA, GetCursorPos, GetWindowLongPtrW,
    HWND_TOPMOST, KillTimer, LWA_ALPHA, PostMessageW, RegisterClassExW, SW_HIDE, SW_SHOWNOACTIVATE,
    SWP_NOACTIVATE, SetLayeredWindowAttributes, SetTimer, SetWindowLongPtrW, SetWindowPos,
    ShowWindow, WM_APP, WM_DESTROY, WM_ERASEBKGND, WM_NCCREATE, WM_PAINT, WM_SIZE, WM_TIMER,
    WNDCLASSEXW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_EX_TRANSPARENT, WS_POPUP,
};
use windows::core::w;

use crate::ui::d2d::{D2dShared, HwndCanvas, draw_round_rect, draw_text, fill_round_rect};
use crate::ui::theme::{Theme, current_theme};

const IDT_TOAST_TICK: usize = 201;
const IDT_TOAST_FAILSAFE: usize = 202;
const WM_APP_TOAST_HIDE: u32 = WM_APP + 31;
const TOAST_HOLD_MS: u64 = 1200;
const TOAST_FADE_MS: u64 = 300;
const TOAST_MIN_W: f32 = 220.0;
const TOAST_MAX_W: f32 = 380.0;
const TOAST_H: i32 = 46;

struct ToastState {
    shared: Rc<D2dShared>,
    canvas: HwndCanvas,
    text: String,
    dip_w: f32,
    accent_kind: u8,
    shown_at_ms: u64,
    show_gen: Arc<AtomicU64>,
    fading: bool,
    visible: bool,
}

pub struct ToastWindow {
    hwnd: HWND,
    state: Rc<RefCell<ToastState>>,
}

impl ToastWindow {
    pub fn create(shared: Rc<D2dShared>) -> Option<Self> {
        let hinst = unsafe { GetModuleHandleW(None) }.ok()?;
        let class_name = w!("RustHelperToastClass");

        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(toast_wndproc),
            hInstance: hinst.into(),
            lpszClassName: class_name,
            ..Default::default()
        };
        unsafe { RegisterClassExW(&raw const wc) };

        let state = Rc::new(RefCell::new(ToastState {
            shared,
            canvas: HwndCanvas::new(),
            text: String::new(),
            dip_w: 240.0,
            accent_kind: 1,
            shown_at_ms: 0,
            show_gen: Arc::new(AtomicU64::new(0)),
            fading: false,
            visible: false,
        }));

        let raw_ptr = Rc::into_raw(Rc::clone(&state));
        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_LAYERED
                    | WS_EX_TOPMOST
                    | WS_EX_NOACTIVATE
                    | WS_EX_TOOLWINDOW
                    | WS_EX_TRANSPARENT,
                class_name,
                w!(""),
                WS_POPUP,
                0,
                0,
                240,
                TOAST_H,
                None,
                None,
                Some(hinst.into()),
                Some(raw_ptr.cast()),
            )
        };
        let Ok(hwnd) = hwnd else {
            unsafe {
                drop(Rc::from_raw(raw_ptr));
            }
            return None;
        };

        let round_pref = 2u32; // DWMWCP_ROUND
        unsafe {
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                (&raw const round_pref).cast(),
                4,
            );
            let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 235, LWA_ALPHA);
        }

        Some(Self { hwnd, state })
    }

    pub fn show(&self, text: &str, accent_kind: u8) {
        let now = unsafe { GetTickCount64() };
        let dip_w = ((text.chars().count() as f32) * 7.8 + 44.0).clamp(TOAST_MIN_W, TOAST_MAX_W);
        let (tok, gen_arc) = {
            let mut st = self.state.borrow_mut();
            st.text = text.to_string();
            st.dip_w = dip_w;
            st.accent_kind = accent_kind;
            st.shown_at_ms = now;
            st.fading = false;
            st.visible = true;
            let next = st.show_gen.fetch_add(1, Ordering::AcqRel) + 1;
            (next, Arc::clone(&st.show_gen))
        };

        let mut pt = POINT::default();
        unsafe {
            let _ = GetCursorPos(&raw mut pt);
        }
        let mut work = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1032,
        };
        let hmon = unsafe { MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST) };
        let mut mi = windows::Win32::Graphics::Gdi::MONITORINFO {
            cbSize: std::mem::size_of::<windows::Win32::Graphics::Gdi::MONITORINFO>() as u32,
            ..Default::default()
        };
        if !hmon.0.is_null() && unsafe { GetMonitorInfoW(hmon, &raw mut mi) }.as_bool() {
            work = mi.rcWork;
        }

        let dpi = unsafe { GetDpiForWindow(self.hwnd) };
        let scale = if dpi == 0 { 1.0 } else { dpi as f32 / 96.0 };
        let px_w = (dip_w * scale).round() as i32;
        let px_h = (TOAST_H as f32 * scale).round() as i32;
        let x = work.left + ((work.right - work.left) - px_w) / 2;
        let y = work.bottom - px_h - (72.0 * scale).round() as i32;

        unsafe {
            let _ = KillTimer(Some(self.hwnd), IDT_TOAST_TICK);
            let _ = KillTimer(Some(self.hwnd), IDT_TOAST_FAILSAFE);
            let _ = SetLayeredWindowAttributes(self.hwnd, COLORREF(0), 235, LWA_ALPHA);
            let _ = SetWindowPos(
                self.hwnd,
                Some(HWND_TOPMOST),
                x,
                y,
                px_w,
                px_h,
                SWP_NOACTIVATE,
            );
            let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
            if SetTimer(Some(self.hwnd), IDT_TOAST_TICK, 120, None) == 0 {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            } else {
                let _ = SetTimer(
                    Some(self.hwnd),
                    IDT_TOAST_FAILSAFE,
                    (TOAST_HOLD_MS + TOAST_FADE_MS + 350) as u32,
                    None,
                );
            }
            let _ = InvalidateRect(Some(self.hwnd), None, false);
        }
        // Posted-message failsafe: guarantees auto-hide even if Windows starves WM_TIMER.
        let target_raw = self.hwnd.0 as usize;
        let _ = std::thread::Builder::new()
            .name("toast-hide".into())
            .spawn(move || {
                std::thread::sleep(Duration::from_millis(TOAST_HOLD_MS + TOAST_FADE_MS + 100));
                if gen_arc.load(Ordering::Acquire) == tok {
                    let h = HWND(target_raw as *mut core::ffi::c_void);
                    unsafe {
                        let _ = PostMessageW(
                            Some(h),
                            WM_APP_TOAST_HIDE,
                            WPARAM(tok as usize),
                            LPARAM(0),
                        );
                    }
                }
            });
    }

    pub fn hide_now(&self) {
        if let Ok(mut st) = self.state.try_borrow_mut() {
            st.show_gen.fetch_add(1, Ordering::AcqRel);
            st.visible = false;
            st.fading = false;
            st.canvas.drop_target();
        }
        unsafe {
            let _ = KillTimer(Some(self.hwnd), IDT_TOAST_TICK);
            let _ = KillTimer(Some(self.hwnd), IDT_TOAST_FAILSAFE);
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
    }
}

impl Drop for ToastWindow {
    fn drop(&mut self) {
        if let Ok(st) = self.state.try_borrow() {
            st.show_gen.fetch_add(1, Ordering::AcqRel);
        }
        unsafe {
            let _ = KillTimer(Some(self.hwnd), IDT_TOAST_TICK);
            let _ = KillTimer(Some(self.hwnd), IDT_TOAST_FAILSAFE);
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

fn invalidate_toast(hwnd: HWND, state: &RefCell<ToastState>) {
    let Ok(mut st) = state.try_borrow_mut() else {
        let _ = unsafe { ValidateRect(Some(hwnd), None) };
        return;
    };
    let theme = current_theme();
    let shared = Rc::clone(&st.shared);
    let text = st.text.clone();
    let dip_w = st.dip_w;
    let accent = accent_for(&theme, st.accent_kind);

    if let Ok((rt, brush)) = st.canvas.ensure_target(&shared, hwnd) {
        unsafe {
            rt.BeginDraw();
            rt.Clear(Some(&raw const theme.form_back));
        }
        let rect = D2D_RECT_F {
            left: 1.0,
            top: 1.0,
            right: dip_w - 1.0,
            bottom: (TOAST_H - 1) as f32,
        };
        fill_round_rect(rt, brush, rect, 10.0, theme.card_back);
        draw_round_rect(rt, brush, rect, 10.0, 1.5, accent);
        draw_text(
            rt,
            brush,
            &shared.text.body_center,
            rect,
            &text,
            theme.fore_main,
        );
        if unsafe { rt.EndDraw(None, None) }.is_err() {
            st.canvas.drop_target();
        }
    }
    let _ = unsafe { ValidateRect(Some(hwnd), None) };
}

fn accent_for(theme: &Theme, kind: u8) -> windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F {
    match kind {
        0 => theme.accent_eco,
        2 => theme.accent_turbo,
        3 => theme.accent_custom,
        _ => theme.accent_standard,
    }
}

unsafe extern "system" fn toast_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_NCCREATE {
        let cs = unsafe {
            &*(lparam.0 as *const windows::Win32::UI::WindowsAndMessaging::CREATESTRUCTW)
        };
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize);
        }
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }

    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const RefCell<ToastState>;
    if ptr.is_null() {
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }

    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_SIZE => {
            if let Ok(mut st) = unsafe { &*ptr }.try_borrow_mut() {
                st.canvas.resize(hwnd);
            }
            LRESULT(0)
        }
        WM_PAINT => {
            let state = unsafe { &*ptr };
            invalidate_toast(hwnd, state);
            LRESULT(0)
        }
        WM_TIMER if wparam.0 == IDT_TOAST_TICK => {
            let now = unsafe { GetTickCount64() };
            let state = unsafe { &*ptr };
            let Ok((shown_at, already_fading)) =
                state.try_borrow().map(|st| (st.shown_at_ms, st.fading))
            else {
                return LRESULT(0);
            };
            let elapsed = now.saturating_sub(shown_at);
            if elapsed >= TOAST_HOLD_MS + TOAST_FADE_MS {
                if let Ok(mut st) = state.try_borrow_mut() {
                    st.visible = false;
                    st.fading = false;
                    st.canvas.drop_target();
                }
                unsafe {
                    let _ = KillTimer(Some(hwnd), IDT_TOAST_TICK);
                    let _ = KillTimer(Some(hwnd), IDT_TOAST_FAILSAFE);
                    let _ = ShowWindow(hwnd, SW_HIDE);
                }
            } else if elapsed > TOAST_HOLD_MS {
                if !already_fading {
                    if let Ok(mut st) = state.try_borrow_mut() {
                        st.fading = true;
                    }
                    unsafe {
                        let _ = SetTimer(Some(hwnd), IDT_TOAST_TICK, 16, None);
                    }
                }
                let fade = 1.0 - (elapsed - TOAST_HOLD_MS) as f32 / TOAST_FADE_MS as f32;
                let alpha = (fade.clamp(0.0, 1.0) * 235.0) as u8;
                unsafe {
                    let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), alpha, LWA_ALPHA);
                }
            }
            LRESULT(0)
        }
        WM_TIMER if wparam.0 == IDT_TOAST_FAILSAFE => {
            let state = unsafe { &*ptr };
            if let Ok(mut st) = state.try_borrow_mut() {
                st.visible = false;
                st.fading = false;
                st.canvas.drop_target();
            }
            unsafe {
                let _ = KillTimer(Some(hwnd), IDT_TOAST_TICK);
                let _ = KillTimer(Some(hwnd), IDT_TOAST_FAILSAFE);
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
            LRESULT(0)
        }
        WM_APP_TOAST_HIDE => {
            let state = unsafe { &*ptr };
            let matches_gen = state
                .try_borrow()
                .map(|st| st.show_gen.load(Ordering::Acquire) == wparam.0 as u64)
                .unwrap_or(false);
            if matches_gen {
                if let Ok(mut st) = state.try_borrow_mut() {
                    st.visible = false;
                    st.fading = false;
                    st.canvas.drop_target();
                }
                unsafe {
                    let _ = KillTimer(Some(hwnd), IDT_TOAST_TICK);
                    let _ = KillTimer(Some(hwnd), IDT_TOAST_FAILSAFE);
                    let _ = ShowWindow(hwnd, SW_HIDE);
                }
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            unsafe {
                let _ = KillTimer(Some(hwnd), IDT_TOAST_TICK);
                let _ = KillTimer(Some(hwnd), IDT_TOAST_FAILSAFE);
                drop(Rc::from_raw(ptr));
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            }
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}
