#![allow(dead_code)] // Helper surface consumed across Phases 5-6

use windows::Win32::Foundation::{
    CloseHandle, E_FAIL, ERROR_SUCCESS, HANDLE, HLOCAL, LocalFree, VARIANT_FALSE,
};
use windows::Win32::Security::Authorization::ConvertSidToStringSidW;
use windows::Win32::Security::{GetTokenInformation, PSID, TOKEN_QUERY, TOKEN_USER, TokenUser};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
    CoUninitialize,
};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_WRITE, REG_SZ, RRF_RT_REG_SZ, RegCloseKey, RegDeleteValueW,
    RegGetValueW, RegOpenKeyExW, RegSetKeyValueW,
};
use windows::Win32::System::TaskScheduler::{
    IExecAction, ILogonTrigger, ITaskFolder, ITaskService, TASK_ACTION_EXEC, TASK_CREATE_OR_UPDATE,
    TASK_LOGON_INTERACTIVE_TOKEN, TASK_RUNLEVEL_HIGHEST, TASK_RUNLEVEL_LUA, TASK_TRIGGER_LOGON,
    TaskScheduler,
};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows::Win32::System::Variant::VARIANT;
use windows::core::{BSTR, Interface, PCWSTR, PWSTR, Result as WinResult, w};

use crate::log;
use crate::platform::win32;

const TASK_NAME: &str = "RustHelper";
const HKCU_RUN_SUBKEY: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Run");
const HKCU_RUN_VALUE: PCWSTR = w!("RustHelper");

struct ComGuard(bool);

impl ComGuard {
    fn init_sta() -> Self {
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        Self(hr.is_ok())
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.0 {
            unsafe { CoUninitialize() };
        }
    }
}

fn with_task_service<F, R>(f: F) -> WinResult<R>
where
    F: FnOnce(&ITaskService, &ITaskFolder) -> WinResult<R>,
{
    let _com = ComGuard::init_sta();
    let service: ITaskService =
        unsafe { CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER)? };
    unsafe {
        service.Connect(
            &VARIANT::default(),
            &VARIANT::default(),
            &VARIANT::default(),
            &VARIANT::default(),
        )?;
    }
    let folder = unsafe { service.GetFolder(&BSTR::from("\\"))? };
    f(&service, &folder)
}

fn with_root_folder<F, R>(f: F) -> WinResult<R>
where
    F: FnOnce(&ITaskFolder) -> WinResult<R>,
{
    with_task_service(|_, folder| f(folder))
}

fn current_user_sid_string() -> Option<String> {
    let mut token = HANDLE::default();
    unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &raw mut token) }.ok()?;
    struct TokenGuard(HANDLE);
    impl Drop for TokenGuard {
        fn drop(&mut self) {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
    let _guard = TokenGuard(token);

    let mut needed = 0u32;
    let _ = unsafe { GetTokenInformation(token, TokenUser, None, 0, &mut needed) };
    if needed == 0 {
        return None;
    }

    let mut buf = vec![0u64; (needed as usize).div_ceil(std::mem::size_of::<u64>())];
    unsafe {
        GetTokenInformation(
            token,
            TokenUser,
            Some(buf.as_mut_ptr().cast()),
            needed,
            &mut needed,
        )
    }
    .ok()?;

    let user = unsafe { &*(buf.as_ptr().cast::<TOKEN_USER>()) };
    let mut sid_pwstr = PWSTR::null();
    unsafe { ConvertSidToStringSidW(PSID(user.User.Sid.0), &raw mut sid_pwstr) }.ok()?;
    if sid_pwstr.is_null() {
        return None;
    }

    let sid = unsafe { sid_pwstr.to_string() }.ok();
    unsafe {
        let _ = LocalFree(Some(HLOCAL(sid_pwstr.0.cast())));
    }
    sid
}

fn current_user_identifier() -> Option<String> {
    if let Some(sid) = current_user_sid_string() {
        return Some(sid);
    }
    let user = std::env::var("USERNAME").ok()?;
    match std::env::var("USERDOMAIN") {
        Ok(domain) if !domain.is_empty() => Some(format!(r"{domain}\{user}")),
        _ => Some(user),
    }
}

fn is_task_scheduled() -> bool {
    with_root_folder(|folder| unsafe { folder.GetTask(&BSTR::from(TASK_NAME)).map(|_| ()) }).is_ok()
}

fn is_registry_run_set() -> bool {
    let mut size = 0u32;
    let rc = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            HKCU_RUN_SUBKEY,
            HKCU_RUN_VALUE,
            RRF_RT_REG_SZ,
            None,
            None,
            Some(&raw mut size),
        )
    };
    rc == ERROR_SUCCESS && size > 2
}

pub fn is_scheduled() -> bool {
    is_task_scheduled() || is_registry_run_set()
}

fn is_access_denied(err: &windows::core::Error) -> bool {
    err.code().0 as u32 == 0x8007_0005
}

pub fn set_scheduled(enable: bool) -> bool {
    set_scheduled_inner(enable, true)
}

pub fn set_scheduled_cli(enable: bool) -> bool {
    set_scheduled_inner(enable, false)
}

fn set_scheduled_inner(enable: bool, allow_uac: bool) -> bool {
    if enable {
        let task_ok = match register_logon_task() {
            Ok(()) => true,
            Err(err) => {
                if allow_uac && !win32::is_elevated() && is_access_denied(&err) {
                    if win32::run_elevated_self_wait("--startup-enable", 15_000)
                        && is_task_scheduled()
                    {
                        let _ = remove_registry_run();
                        return true;
                    }
                    log::write_line("Elevated startup task update was cancelled or failed");
                    return false;
                }
                if is_task_scheduled() {
                    log::write_line(&format!("Startup task update failed: {err}"));
                    return false;
                }
                log::write_line(&format!(
                    "Task Scheduler startup failed ({err}); using HKCU Run fallback"
                ));
                false
            }
        };
        if task_ok {
            let _ = remove_registry_run();
            return true;
        }
        return set_registry_run();
    }

    let task_removed = match remove_logon_task() {
        Ok(()) => true,
        Err(err) => {
            if is_task_scheduled() {
                if allow_uac && !win32::is_elevated() && is_access_denied(&err) {
                    let ok = win32::run_elevated_self_wait("--startup-disable", 15_000)
                        && !is_task_scheduled();
                    if !ok {
                        log::write_line("Elevated startup task removal was cancelled or failed");
                    }
                    ok
                } else {
                    log::write_line(&format!("Startup task removal failed: {err}"));
                    false
                }
            } else {
                true
            }
        }
    };
    let reg_removed = remove_registry_run();
    task_removed && reg_removed && !is_scheduled()
}

fn set_registry_run() -> bool {
    let Ok(exe_path) = std::env::current_exe() else {
        return false;
    };
    let cmd = format!("\"{}\" --minimized", exe_path.to_string_lossy());
    let wide = win32::to_wide_null(&cmd);
    let rc = unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            HKCU_RUN_SUBKEY,
            HKCU_RUN_VALUE,
            REG_SZ.0,
            Some(wide.as_ptr().cast()),
            (wide.len() * std::mem::size_of::<u16>()) as u32,
        )
    };
    if rc == ERROR_SUCCESS {
        log::write_line("HKCU Run startup entry registered");
        true
    } else {
        log::write_line(&format!("HKCU Run startup registration failed: {:?}", rc));
        false
    }
}

fn remove_registry_run() -> bool {
    let mut hkey = HKEY::default();
    let open_rc = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            HKCU_RUN_SUBKEY,
            None,
            KEY_WRITE,
            &raw mut hkey,
        )
    };
    if open_rc != ERROR_SUCCESS {
        return !is_registry_run_set();
    }
    struct KeyGuard(HKEY);
    impl Drop for KeyGuard {
        fn drop(&mut self) {
            unsafe {
                let _ = RegCloseKey(self.0);
            }
        }
    }
    let _guard = KeyGuard(hkey);
    let del_rc = unsafe { RegDeleteValueW(hkey, HKCU_RUN_VALUE) };
    del_rc == ERROR_SUCCESS || !is_registry_run_set()
}

fn register_logon_task() -> WinResult<()> {
    with_task_service(|service, folder| {
        let definition = unsafe { service.NewTask(0)? };

        unsafe {
            let reg_info = definition.RegistrationInfo()?;
            reg_info.SetDescription(&BSTR::from("Rust Helper FX506HF Control"))?;

            let user_id = current_user_identifier();
            let principal = definition.Principal()?;
            principal.SetLogonType(TASK_LOGON_INTERACTIVE_TOKEN)?;
            if let Some(ref uid) = user_id {
                principal.SetUserId(&BSTR::from(uid.as_str()))?;
            }
            let exe_path_buf = std::env::current_exe()
                .ok()
                .filter(|p| !p.as_os_str().is_empty())
                .ok_or_else(|| windows::core::Error::new(E_FAIL, "current_exe path unavailable"))?;
            let allow_highest = win32::is_elevated() && win32::is_protected_exe_path(&exe_path_buf);
            if win32::is_elevated() && !allow_highest {
                log::write_line(
                    "Startup task registered without elevation (move EXE into Program Files for elevated auto-start)",
                );
            }
            principal.SetRunLevel(if allow_highest {
                TASK_RUNLEVEL_HIGHEST
            } else {
                TASK_RUNLEVEL_LUA
            })?;

            let settings = definition.Settings()?;
            settings.SetDisallowStartIfOnBatteries(VARIANT_FALSE)?;
            settings.SetStopIfGoingOnBatteries(VARIANT_FALSE)?;
            settings.SetExecutionTimeLimit(&BSTR::from("PT0S"))?;

            let triggers = definition.Triggers()?;
            let trigger = triggers.Create(TASK_TRIGGER_LOGON)?;
            if let Ok(logon) = trigger.cast::<ILogonTrigger>() {
                if let Some(ref uid) = user_id {
                    let _ = logon.SetUserId(&BSTR::from(uid.as_str()));
                }
                let _ = logon.SetDelay(&BSTR::from("PT3S"));
            }

            let actions = definition.Actions()?;
            let action = actions.Create(TASK_ACTION_EXEC)?;
            let exec: IExecAction = action.cast()?;
            let exe_path = exe_path_buf.to_string_lossy().into_owned();
            exec.SetPath(&BSTR::from(exe_path))?;
            exec.SetArguments(&BSTR::from("--minimized"))?;

            folder.RegisterTaskDefinition(
                &BSTR::from(TASK_NAME),
                &definition,
                TASK_CREATE_OR_UPDATE.0,
                &VARIANT::default(),
                &VARIANT::default(),
                TASK_LOGON_INTERACTIVE_TOKEN,
                &VARIANT::default(),
            )?;
        }
        Ok(())
    })?;
    log::write_line("Startup task registered");
    Ok(())
}

fn remove_logon_task() -> WinResult<()> {
    with_root_folder(|folder| unsafe { folder.DeleteTask(&BSTR::from(TASK_NAME), 0) })?;
    log::write_line("Startup task removed");
    Ok(())
}
