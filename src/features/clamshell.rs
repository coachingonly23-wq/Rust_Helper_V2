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

pub fn recover_if_dirty() {
    let (dirty, prev_ac, prev_dc) = {
        let Ok(cfg) = AppConfig::global().lock() else {
            return;
        };
        (
            cfg.get_bool("clamshell_applied"),
            cfg.get_i64("clamshell_prev_ac", 1).clamp(1, 3) as u32,
            cfg.get_i64("clamshell_prev_dc", 1).clamp(1, 3) as u32,
        )
    };
    if !dirty {
        return;
    }
    let Some(scheme) = modes::get_active_scheme() else {
        return;
    };
    if write_lid_action(&scheme, prev_ac, prev_dc) {
        CLAMSHELL_APPLIED.store(false, Ordering::Release);
        clear_persisted_state();
        log::write_line(&format!(
            "Recovered clamshell lid action after unclean exit -> AC:{prev_ac}/DC:{prev_dc}"
        ));
    } else {
        log::write_line("Failed to recover clamshell lid action after unclean exit");
    }
}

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
        if !CLAMSHELL_APPLIED.load(Ordering::Acquire) {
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
            let saved_ac = if ac_ok && ac != 0 { ac as i32 } else { 1 };
            let saved_dc = if dc_ok && dc != 0 { dc as i32 } else { 1 };
            PREV_AC_LID.store(saved_ac, Ordering::Release);
            PREV_DC_LID.store(saved_dc, Ordering::Release);
            persist_applied_state(saved_ac, saved_dc);
        }
        let dc_keep = PREV_DC_LID.load(Ordering::Acquire).clamp(1, 3) as u32;
        if write_lid_action(&scheme, 0, dc_keep) {
            CLAMSHELL_APPLIED.store(true, Ordering::Release);
            log::write_line(&format!(
                "Clamshell lid action -> AC:DoNothing / DC:{dc_keep} (enabled=true, external=true)"
            ));
        } else {
            CLAMSHELL_APPLIED.store(false, Ordering::Release);
            clear_persisted_state();
            log::write_line("Clamshell lid action write failed");
        }
    } else {
        let was_applied = CLAMSHELL_APPLIED.load(Ordering::Acquire);
        let (cfg_dirty, cfg_ac, cfg_dc) = AppConfig::global()
            .lock()
            .map(|c| {
                (
                    c.get_bool("clamshell_applied"),
                    c.get_i64("clamshell_prev_ac", 1) as i32,
                    c.get_i64("clamshell_prev_dc", 1) as i32,
                )
            })
            .unwrap_or((false, 1, 1));
        let prev_ac = PREV_AC_LID.load(Ordering::Acquire);
        let prev_dc = PREV_DC_LID.load(Ordering::Acquire);
        let ac_restore = (if prev_ac > 0 { prev_ac } else { cfg_ac }).clamp(1, 3) as u32;
        let dc_restore = (if prev_dc > 0 { prev_dc } else { cfg_dc }).clamp(1, 3) as u32;
        if (was_applied || cfg_dirty || !enabled)
            && write_lid_action(&scheme, ac_restore, dc_restore)
        {
            CLAMSHELL_APPLIED.store(false, Ordering::Release);
            clear_persisted_state();
            log::write_line(&format!(
                "Clamshell lid action restored -> AC:{ac_restore}/DC:{dc_restore} (enabled={enabled}, external={external})"
            ));
        }
    }
}

fn write_lid_action(scheme: &GUID, ac: u32, dc: u32) -> bool {
    let ac_ok = unsafe {
        PowerWriteACValueIndex(
            None,
            scheme,
            Some(&raw const GUID_SYSTEM_BUTTON_SUBGROUP),
            Some(&raw const GUID_LIDACTION),
            ac,
        )
    } == ERROR_SUCCESS;
    let dc_ok = unsafe {
        PowerWriteDCValueIndex(
            None,
            scheme,
            Some(&raw const GUID_SYSTEM_BUTTON_SUBGROUP),
            Some(&raw const GUID_LIDACTION),
            dc,
        )
    } == 0;
    let act_ok = unsafe { PowerSetActiveScheme(None, Some(scheme)) } == ERROR_SUCCESS;
    ac_ok && dc_ok && act_ok
}

fn persist_applied_state(prev_ac: i32, prev_dc: i32) {
    if let Ok(mut cfg) = AppConfig::global().lock() {
        cfg.set_i64("clamshell_prev_ac", i64::from(prev_ac.clamp(1, 3)));
        cfg.set_i64("clamshell_prev_dc", i64::from(prev_dc.clamp(1, 3)));
        cfg.set_i64("clamshell_applied", 1);
        let _ = cfg.flush();
    }
}

fn clear_persisted_state() {
    if let Ok(mut cfg) = AppConfig::global().lock() {
        cfg.remove("clamshell_applied");
        cfg.remove("clamshell_prev_ac");
        cfg.remove("clamshell_prev_dc");
        let _ = cfg.flush();
    }
}
