#![allow(dead_code)] // Consumed when WM_POWERBROADCAST / Extra toggles connect in Phases 5-6

use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};

use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::System::Power::{
    PowerReadACValueIndex, PowerReadDCValueIndex, PowerSetActiveScheme, PowerWriteACValueIndex,
    PowerWriteDCValueIndex,
};
use windows::core::GUID;

use crate::config::AppConfig;
use crate::features::{display, modes};
use crate::log;

// 4F971E89-EEBD-4455-A8DE-9E59040E7347
static GUID_SYSTEM_BUTTON_SUBGROUP: GUID = GUID::from_u128(0x4f971e89_eebd_4455_a8de_9e59040e7347);
// 5CA83367-6E45-459F-A27B-476B1D01C936
static GUID_LIDACTION: GUID = GUID::from_u128(0x5ca83367_6e45_459f_a27b_476b1d01c936);

static CLAMSHELL_APPLIED: AtomicBool = AtomicBool::new(false);
static PREV_AC_LID: AtomicI32 = AtomicI32::new(-1);
static PREV_DC_LID: AtomicI32 = AtomicI32::new(-1);

pub fn update_lid_action_if_enabled() {
    let enabled = AppConfig::global()
        .lock()
        .map(|c| c.get_bool("clamshell") || c.get_bool("toggle_clamshell_mode"))
        .unwrap_or(false);
    if !enabled {
        return;
    }

    apply_clamshell_setting(true);
}

pub fn restore_on_exit() {
    if CLAMSHELL_APPLIED.load(Ordering::Acquire) {
        apply_clamshell_setting(false);
    }
}

pub fn apply_clamshell_setting(enabled: bool) {
    let external = if enabled {
        display::is_external_display_connected()
    } else {
        false
    };
    let active = enabled && external;
    let Some(scheme) = modes::get_active_scheme() else {
        return;
    };

    if active {
        if !CLAMSHELL_APPLIED.swap(true, Ordering::AcqRel) {
            let mut ac = 1u32;
            let mut dc = 1u32;
            let ac_ok = unsafe {
                PowerReadACValueIndex(
                    None,
                    Some(&raw const scheme),
                    Some(&raw const GUID_SYSTEM_BUTTON_SUBGROUP),
                    Some(&raw const GUID_LIDACTION),
                    &raw mut ac,
                )
            } == ERROR_SUCCESS;
            let dc_ok = unsafe {
                PowerReadDCValueIndex(
                    None,
                    Some(&raw const scheme),
                    Some(&raw const GUID_SYSTEM_BUTTON_SUBGROUP),
                    Some(&raw const GUID_LIDACTION),
                    &raw mut dc,
                )
            } == 0;
            PREV_AC_LID.store(
                if ac_ok && ac != 0 { ac as i32 } else { 1 },
                Ordering::Release,
            );
            PREV_DC_LID.store(
                if dc_ok && dc != 0 { dc as i32 } else { 1 },
                Ordering::Release,
            );
        }
        let _ = unsafe {
            PowerWriteACValueIndex(
                None,
                &raw const scheme,
                Some(&raw const GUID_SYSTEM_BUTTON_SUBGROUP),
                Some(&raw const GUID_LIDACTION),
                0,
            )
        };
        let _ = unsafe {
            PowerWriteDCValueIndex(
                None,
                &raw const scheme,
                Some(&raw const GUID_SYSTEM_BUTTON_SUBGROUP),
                Some(&raw const GUID_LIDACTION),
                0,
            )
        };
        let _ = unsafe { PowerSetActiveScheme(None, Some(&raw const scheme)) };
        log::write_line("Clamshell lid action -> DoNothing (enabled=true, external=true)");
    } else {
        let was_applied = CLAMSHELL_APPLIED.swap(false, Ordering::AcqRel);
        let ac_restore = PREV_AC_LID.load(Ordering::Acquire).clamp(1, 3) as u32;
        let dc_restore = PREV_DC_LID.load(Ordering::Acquire).clamp(1, 3) as u32;
        if was_applied || !enabled {
            let _ = unsafe {
                PowerWriteACValueIndex(
                    None,
                    &raw const scheme,
                    Some(&raw const GUID_SYSTEM_BUTTON_SUBGROUP),
                    Some(&raw const GUID_LIDACTION),
                    ac_restore,
                )
            };
            let _ = unsafe {
                PowerWriteDCValueIndex(
                    None,
                    &raw const scheme,
                    Some(&raw const GUID_SYSTEM_BUTTON_SUBGROUP),
                    Some(&raw const GUID_LIDACTION),
                    dc_restore,
                )
            };
            let _ = unsafe { PowerSetActiveScheme(None, Some(&raw const scheme)) };
            log::write_line(&format!(
                "Clamshell lid action restored -> AC:{ac_restore}/DC:{dc_restore} (enabled={enabled}, external={external})"
            ));
        }
    }
}
