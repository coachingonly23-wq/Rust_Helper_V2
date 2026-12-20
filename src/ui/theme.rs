use std::sync::atomic::{AtomicU8, Ordering};

use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F;
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
use windows::core::w;

use crate::config::AppConfig;

static THEME_CACHE: AtomicU8 = AtomicU8::new(0);

pub fn invalidate_theme_cache() {
    THEME_CACHE.store(0, Ordering::Release);
}

#[derive(Debug, Clone, Copy)]
pub struct Theme {
    pub dark: bool,
    pub form_back: D2D1_COLOR_F,
    pub card_back: D2D1_COLOR_F,
    pub button_main: D2D1_COLOR_F,
    #[allow(dead_code)]
    pub button_second: D2D1_COLOR_F,
    pub fore_main: D2D1_COLOR_F,
    pub fore_muted: D2D1_COLOR_F,
    pub border_main: D2D1_COLOR_F,
    pub border_second: D2D1_COLOR_F,
    pub accent_eco: D2D1_COLOR_F,
    pub accent_standard: D2D1_COLOR_F,
    pub accent_turbo: D2D1_COLOR_F,
    pub accent_custom: D2D1_COLOR_F,
}

pub const fn rgba(r: u8, g: u8, b: u8, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: r as f32 / 255.0,
        g: g as f32 / 255.0,
        b: b as f32 / 255.0,
        a,
    }
}

pub fn lerp_color(a: D2D1_COLOR_F, b: D2D1_COLOR_F, t: f32) -> D2D1_COLOR_F {
    let t = t.clamp(0.0, 1.0);
    D2D1_COLOR_F {
        r: a.r + (b.r - a.r) * t,
        g: a.g + (b.g - a.g) * t,
        b: a.b + (b.b - a.b) * t,
        a: a.a + (b.a - a.a) * t,
    }
}

pub fn with_alpha(mut c: D2D1_COLOR_F, a: f32) -> D2D1_COLOR_F {
    c.a = a.clamp(0.0, 1.0);
    c
}

pub fn is_dark_theme() -> bool {
    let cached = THEME_CACHE.load(Ordering::Acquire);
    if cached == 1 {
        return false;
    }
    if cached == 2 {
        return true;
    }
    let mode = AppConfig::global()
        .lock()
        .ok()
        .and_then(|cfg| cfg.get_str("ui_mode").map(str::to_ascii_lowercase));
    let dark = match mode.as_deref() {
        Some("dark") => true,
        Some("light") => false,
        _ => read_windows_apps_dark_mode().unwrap_or(true),
    };
    THEME_CACHE.store(if dark { 2 } else { 1 }, Ordering::Release);
    dark
}

pub fn current_theme() -> Theme {
    let dark = is_dark_theme();
    let accent_eco = rgba(16, 210, 145, 1.0);
    let accent_standard = rgba(22, 150, 242, 1.0);
    let accent_turbo = rgba(255, 71, 87, 1.0);
    let accent_custom = rgba(245, 158, 11, 1.0);
    let fore_muted = rgba(148, 163, 184, 1.0);

    if dark {
        Theme {
            dark: true,
            form_back: rgba(18, 21, 28, 1.0),
            card_back: rgba(23, 28, 38, 1.0),
            button_main: rgba(31, 39, 53, 1.0),
            button_second: rgba(26, 32, 44, 1.0),
            fore_main: rgba(238, 242, 248, 1.0),
            fore_muted,
            border_main: rgba(49, 60, 80, 1.0),
            border_second: rgba(39, 48, 66, 1.0),
            accent_eco,
            accent_standard,
            accent_turbo,
            accent_custom,
        }
    } else {
        Theme {
            dark: false,
            form_back: rgba(238, 242, 247, 1.0),
            card_back: rgba(248, 250, 252, 1.0),
            button_main: rgba(255, 255, 255, 1.0),
            button_second: rgba(241, 245, 249, 1.0),
            fore_main: rgba(20, 24, 33, 1.0),
            fore_muted: rgba(100, 116, 139, 1.0),
            border_main: rgba(210, 218, 230, 1.0),
            border_second: rgba(222, 228, 238, 1.0),
            accent_eco,
            accent_standard,
            accent_turbo,
            accent_custom,
        }
    }
}

fn read_windows_apps_dark_mode() -> Option<bool> {
    let mut value = 0u32;
    let mut size = std::mem::size_of::<u32>() as u32;
    let rc = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"),
            w!("AppsUseLightTheme"),
            RRF_RT_REG_DWORD,
            None,
            Some((&raw mut value).cast()),
            Some(&raw mut size),
        )
    };
    (rc == ERROR_SUCCESS && size == std::mem::size_of::<u32>() as u32).then_some(value == 0)
}
