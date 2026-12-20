use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW,
    Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, DestroyMenu, GetCursorPos, HICON, HMENU, LoadIconW, MF_CHECKED,
    MF_SEPARATOR, MF_STRING, MF_UNCHECKED, PostMessageW, RegisterWindowMessageW,
    SetForegroundWindow, TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_RIGHTALIGN, TPM_RIGHTBUTTON,
    TPM_TOPALIGN, TrackPopupMenu, WM_APP, WM_NULL,
};
use windows::core::{PCWSTR, w};

pub const WM_APP_TRAY: u32 = WM_APP + 1;

pub const MENU_OPEN: usize = 1001;
pub const MENU_SILENT: usize = 1002;
pub const MENU_BALANCED: usize = 1003;
pub const MENU_TURBO: usize = 1004;
pub const MENU_GPU_ECO: usize = 1005;
pub const MENU_GPU_STANDARD: usize = 1006;
pub const MENU_SHOW_USAGE: usize = 1007;
pub const MENU_GPU_OPTIMIZED: usize = 1008;
pub const MENU_TOGGLE_OVERLAY: usize = 1009;
pub const MENU_QUIT: usize = 1099;

pub struct TrayController {
    hwnd: HWND,
    icon: HICON,
    added: bool,
    pub taskbar_created_msg: u32,
}

impl TrayController {
    pub fn new(hwnd: HWND) -> Self {
        let hinst: Option<HINSTANCE> = unsafe { GetModuleHandleW(None) }.ok().map(Into::into);
        #[allow(clippy::manual_dangling_ptr)]
        let icon = unsafe { LoadIconW(hinst, PCWSTR(std::ptr::without_provenance::<u16>(1))) }
            .unwrap_or_default();
        let taskbar_created_msg = unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) };

        let mut tray = Self {
            hwnd,
            icon,
            added: false,
            taskbar_created_msg,
        };
        tray.add_or_update("Rust Helper — FX506HF");
        tray
    }

    pub fn add_or_update(&mut self, tooltip: &str) {
        let mut nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.hwnd,
            uID: 1,
            uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
            uCallbackMessage: WM_APP_TRAY,
            hIcon: self.icon,
            ..Default::default()
        };

        let max_units = nid.szTip.len().saturating_sub(1);
        let mut utf16 = Vec::with_capacity(max_units);
        for ch in tooltip.chars() {
            let mut enc = [0u16; 2];
            let units = ch.encode_utf16(&mut enc);
            if utf16.len() + units.len() > max_units {
                break;
            }
            utf16.extend_from_slice(units);
        }
        nid.szTip[..utf16.len()].copy_from_slice(&utf16);

        let msg = if self.added { NIM_MODIFY } else { NIM_ADD };
        if unsafe { Shell_NotifyIconW(msg, &raw const nid) }.as_bool() {
            self.added = true;
        }
    }

    pub fn readd(&mut self, tooltip: &str) {
        self.added = false;
        self.add_or_update(tooltip);
    }

    pub fn show_context_menu_for(
        hwnd: HWND,
        current_mode: i32,
        is_eco: bool,
        gpu_auto: bool,
        overlay_on: bool,
        show_usage: bool,
    ) {
        let Ok(menu) = (unsafe { CreatePopupMenu() }) else {
            return;
        };
        struct MenuGuard(HMENU);
        impl Drop for MenuGuard {
            fn drop(&mut self) {
                unsafe {
                    let _ = DestroyMenu(self.0);
                }
            }
        }
        let _guard = MenuGuard(menu);

        unsafe {
            let _ = AppendMenuW(menu, MF_STRING, MENU_OPEN, w!("Open Rust Helper"));
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
            let _ = AppendMenuW(
                menu,
                MF_STRING
                    | if current_mode == 2 {
                        MF_CHECKED
                    } else {
                        MF_UNCHECKED
                    },
                MENU_SILENT,
                w!("Silent"),
            );
            let _ = AppendMenuW(
                menu,
                MF_STRING
                    | if current_mode == 0 {
                        MF_CHECKED
                    } else {
                        MF_UNCHECKED
                    },
                MENU_BALANCED,
                w!("Balanced"),
            );
            let _ = AppendMenuW(
                menu,
                MF_STRING
                    | if current_mode == 1 {
                        MF_CHECKED
                    } else {
                        MF_UNCHECKED
                    },
                MENU_TURBO,
                w!("Turbo"),
            );
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
            let _ = AppendMenuW(
                menu,
                MF_STRING
                    | if !gpu_auto && is_eco {
                        MF_CHECKED
                    } else {
                        MF_UNCHECKED
                    },
                MENU_GPU_ECO,
                w!("GPU: Eco"),
            );
            let _ = AppendMenuW(
                menu,
                MF_STRING
                    | if !gpu_auto && !is_eco {
                        MF_CHECKED
                    } else {
                        MF_UNCHECKED
                    },
                MENU_GPU_STANDARD,
                w!("GPU: Standard"),
            );
            let _ = AppendMenuW(
                menu,
                MF_STRING | if gpu_auto { MF_CHECKED } else { MF_UNCHECKED },
                MENU_GPU_OPTIMIZED,
                w!("GPU: Optimized"),
            );
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
            let _ = AppendMenuW(
                menu,
                MF_STRING | if overlay_on { MF_CHECKED } else { MF_UNCHECKED },
                MENU_TOGGLE_OVERLAY,
                w!("Hardware Overlay"),
            );
            let _ = AppendMenuW(
                menu,
                MF_STRING | if show_usage { MF_CHECKED } else { MF_UNCHECKED },
                MENU_SHOW_USAGE,
                w!("Show CPU / GPU Usage (%)"),
            );
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
            let _ = AppendMenuW(menu, MF_STRING, MENU_QUIT, w!("Quit"));

            let mut pt = POINT::default();
            let _ = GetCursorPos(&raw mut pt);
            let mut mi = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            let hmon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
            let (align_x, align_y) =
                if !hmon.0.is_null() && GetMonitorInfoW(hmon, &raw mut mi).as_bool() {
                    let mid_x = (mi.rcWork.left + mi.rcWork.right) / 2;
                    let mid_y = (mi.rcWork.top + mi.rcWork.bottom) / 2;
                    (
                        if pt.x > mid_x {
                            TPM_RIGHTALIGN
                        } else {
                            TPM_LEFTALIGN
                        },
                        if pt.y < mid_y {
                            TPM_TOPALIGN
                        } else {
                            TPM_BOTTOMALIGN
                        },
                    )
                } else {
                    (TPM_LEFTALIGN, TPM_BOTTOMALIGN)
                };
            let _ = SetForegroundWindow(hwnd);
            let _ = TrackPopupMenu(
                menu,
                align_x | align_y | TPM_RIGHTBUTTON,
                pt.x,
                pt.y,
                None,
                hwnd,
                None,
            );
            let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
        }
    }
}

impl Drop for TrayController {
    fn drop(&mut self) {
        if self.added {
            let nid = NOTIFYICONDATAW {
                cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
                hWnd: self.hwnd,
                uID: 1,
                ..Default::default()
            };
            unsafe {
                let _ = Shell_NotifyIconW(NIM_DELETE, &raw const nid);
            }
        }
    }
}
