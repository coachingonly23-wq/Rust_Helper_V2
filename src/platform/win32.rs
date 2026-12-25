#![allow(dead_code)] // Helper surface consumed across Phases 2-7

use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use windows::Win32::Foundation::{
    CloseHandle, ERROR_ALREADY_EXISTS, ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, ERROR_SUCCESS,
    GetLastError, HANDLE, HLOCAL, HWND, LocalFree, RECT, WAIT_OBJECT_0, WIN32_ERROR,
};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow,
};
use windows::Win32::Security::Authorization::{GetNamedSecurityInfoW, SE_FILE_OBJECT};
use windows::Win32::Security::{
    GetTokenInformation, IsWellKnownSid, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID,
    TOKEN_ELEVATION, TOKEN_QUERY, TOKEN_USER, TokenElevation, TokenUser,
    WinBuiltinAdministratorsSid, WinLocalSystemSid,
};
use windows::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_REPARSE_POINT, GetFileAttributesW};
use windows::Win32::System::LibraryLoader::{
    LOAD_LIBRARY_SEARCH_SYSTEM32, SetDefaultDllDirectories,
};
use windows::Win32::System::Memory::{
    SETPROCESSWORKINGSETSIZEEX_FLAGS, SetProcessWorkingSetSizeEx,
};
use windows::Win32::System::Threading::{
    CreateEventW, CreateMutexW, EVENT_MODIFY_STATE, GetCurrentProcess, GetExitCodeProcess,
    OpenEventW, OpenProcessToken, SetEvent, WaitForSingleObject,
};
use windows::Win32::UI::Shell::{
    SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW, ShellExecuteW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowW, HWND_MESSAGE, PostMessageW, SW_SHOWNORMAL,
};
use windows::core::{PCWSTR, w};

pub struct OwnedHandle(pub HANDLE);

unsafe impl Send for OwnedHandle {}
unsafe impl Sync for OwnedHandle {}

impl OwnedHandle {
    pub fn is_valid(&self) -> bool {
        !self.0.is_invalid() && !self.0.0.is_null()
    }
}

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if self.is_valid() {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

struct LocalMemGuard(HLOCAL);

impl Drop for LocalMemGuard {
    fn drop(&mut self) {
        if !self.0.0.is_null() {
            unsafe {
                let _ = LocalFree(Some(self.0));
            }
        }
    }
}

pub fn to_wide_null(s: &str) -> Vec<u16> {
    std::ffi::OsStr::new(s)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

pub fn enable_trusted_dll_search() {
    unsafe {
        let _ = SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32);
    }
}

pub fn trim_working_set() {
    unsafe {
        let _ = SetProcessWorkingSetSizeEx(
            GetCurrentProcess(),
            usize::MAX,
            usize::MAX,
            SETPROCESSWORKINGSETSIZEEX_FLAGS(0),
        );
    }
}

pub fn is_reparse_point(path: &Path) -> bool {
    let wide = to_wide_null(&path.to_string_lossy());
    let attrs = unsafe { GetFileAttributesW(PCWSTR(wide.as_ptr())) };
    if attrs == u32::MAX {
        let err = unsafe { GetLastError() };
        return err != ERROR_FILE_NOT_FOUND && err != ERROR_PATH_NOT_FOUND;
    }
    (attrs & FILE_ATTRIBUTE_REPARSE_POINT.0) != 0
}

pub fn is_admin_owned_dir(dir: &Path) -> bool {
    if is_reparse_point(dir) || !dir.is_dir() {
        return false;
    }
    let wide = to_wide_null(&dir.to_string_lossy());
    let mut owner_sid = PSID::default();
    let mut sd = PSECURITY_DESCRIPTOR::default();

    let status: WIN32_ERROR = unsafe {
        GetNamedSecurityInfoW(
            PCWSTR(wide.as_ptr()),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION,
            Some(&mut owner_sid),
            None,
            None,
            None,
            &mut sd,
        )
    };
    let _guard = LocalMemGuard(HLOCAL(sd.0));
    if status != ERROR_SUCCESS || owner_sid.0.is_null() {
        return false;
    }

    unsafe {
        IsWellKnownSid(owner_sid, WinBuiltinAdministratorsSid).as_bool()
            || IsWellKnownSid(owner_sid, WinLocalSystemSid).as_bool()
    }
}

pub fn is_elevated() -> bool {
    let mut raw_token = HANDLE::default();
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut raw_token) }.is_err() {
        return false;
    }
    let token = OwnedHandle(raw_token);
    let mut elevation = TOKEN_ELEVATION::default();
    let mut len = 0u32;
    let ok = unsafe {
        GetTokenInformation(
            token.0,
            TokenElevation,
            Some((&raw mut elevation).cast()),
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut len,
        )
    };
    ok.is_ok() && elevation.TokenIsElevated != 0
}

pub fn is_running_as_system() -> bool {
    let mut raw_token = HANDLE::default();
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut raw_token) }.is_err() {
        return false;
    }
    let token = OwnedHandle(raw_token);
    let mut needed = 0u32;
    let _ = unsafe { GetTokenInformation(token.0, TokenUser, None, 0, &mut needed) };
    if needed == 0 {
        return false;
    }
    let mut buf = vec![0u64; (needed as usize).div_ceil(std::mem::size_of::<u64>())];
    if unsafe {
        GetTokenInformation(
            token.0,
            TokenUser,
            Some(buf.as_mut_ptr().cast()),
            needed,
            &mut needed,
        )
    }
    .is_err()
    {
        return false;
    }

    let user = unsafe { &*(buf.as_ptr().cast::<TOKEN_USER>()) };
    unsafe { IsWellKnownSid(user.User.Sid, WinLocalSystemSid).as_bool() }
}

pub fn is_protected_exe_path(path: &Path) -> bool {
    if is_reparse_point(path) || !path.is_file() {
        return false;
    }
    let Ok(canonical) = std::fs::canonicalize(path) else {
        return false;
    };
    if is_reparse_point(&canonical) {
        return false;
    }
    let Some(parent) = canonical.parent() else {
        return false;
    };
    if !is_admin_owned_dir(parent) {
        return false;
    }
    let raw_lower = canonical.to_string_lossy().to_ascii_lowercase();
    let normalized = raw_lower.strip_prefix(r"\\?\").unwrap_or(&raw_lower);
    for var in ["ProgramFiles", "ProgramFiles(x86)", "SystemRoot"] {
        if let Some(root) = std::env::var_os(var) {
            let mut prefix = root.to_string_lossy().to_ascii_lowercase();
            if !prefix.ends_with('\\') {
                prefix.push('\\');
            }
            if normalized.starts_with(&prefix) {
                return true;
            }
        }
    }
    false
}

pub struct SingleInstanceGuard {
    _mutex: OwnedHandle,
    pub show_event: OwnedHandle,
}

pub enum InstanceState {
    Primary(SingleInstanceGuard),
    AlreadyRunning,
}

pub fn try_acquire_single_instance(show_msg_id: u32) -> InstanceState {
    let mutex = unsafe { CreateMutexW(None, false, w!("Local\\RustHelperMutex")) };
    let Ok(mutex_handle) = mutex else {
        signal_existing_instance(show_msg_id);
        return InstanceState::AlreadyRunning;
    };
    let already_exists = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
    let guard = OwnedHandle(mutex_handle);

    if already_exists {
        signal_existing_instance(show_msg_id);
        return InstanceState::AlreadyRunning;
    }

    let show_evt = unsafe { CreateEventW(None, false, false, w!("Local\\RustHelper-Show")) }
        .unwrap_or_default();

    InstanceState::Primary(SingleInstanceGuard {
        _mutex: guard,
        show_event: OwnedHandle(show_evt),
    })
}

fn signal_existing_instance(show_msg_id: u32) {
    if let Ok(evt) = unsafe { OpenEventW(EVENT_MODIFY_STATE, false, w!("Local\\RustHelper-Show")) }
    {
        let evt_guard = OwnedHandle(evt);
        unsafe {
            let _ = SetEvent(evt_guard.0);
        }
        return;
    }
    if show_msg_id != 0
        && let Ok(hwnd) = unsafe { FindWindowW(w!("RustHelperMainClass"), None) }
        && !hwnd.0.is_null()
        && hwnd != HWND_MESSAGE
    {
        unsafe {
            let _ = PostMessageW(
                Some(hwnd),
                show_msg_id,
                Default::default(),
                Default::default(),
            );
        }
    }
}

pub fn monitor_work_area(hwnd: HWND) -> RECT {
    let mut mi = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    let hmon = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
    if !hmon.0.is_null() && unsafe { GetMonitorInfoW(hmon, &raw mut mi) }.as_bool() {
        return mi.rcWork;
    }
    RECT {
        left: 0,
        top: 0,
        right: 1920,
        bottom: 1032,
    }
}

pub fn shell_open_url(url: &str) {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return;
    }
    let lower = trimmed.to_ascii_lowercase();
    let is_web_url = lower.starts_with("https://") || lower.starts_with("http://");
    let is_safe_local_report =
        (lower.ends_with(".log") || lower.ends_with(".txt") || lower.ends_with(".html"))
            && !lower.starts_with(r"\\")
            && {
                let p = Path::new(trimmed);
                p.is_file()
                    && !is_reparse_point(p)
                    && p.parent().is_some_and(|dir| !is_reparse_point(dir))
            };
    if !is_web_url && !is_safe_local_report {
        return;
    }
    let wide = to_wide_null(trimmed);
    unsafe {
        let _ = ShellExecuteW(
            None,
            w!("open"),
            PCWSTR(wide.as_ptr()),
            None,
            None,
            SW_SHOWNORMAL,
        );
    }
}

pub fn run_elevated_self_wait(arg: &str, timeout_ms: u32) -> bool {
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    let exe_w = to_wide_null(&exe.to_string_lossy());
    let arg_w = to_wide_null(arg);
    let mut sei = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS,
        lpVerb: w!("runas"),
        lpFile: PCWSTR(exe_w.as_ptr()),
        lpParameters: PCWSTR(arg_w.as_ptr()),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    if unsafe { ShellExecuteExW(&raw mut sei) }.is_err() {
        return false;
    }
    let proc = OwnedHandle(sei.hProcess);
    if !proc.is_valid() {
        return false;
    }
    if unsafe { WaitForSingleObject(proc.0, timeout_ms) } != WAIT_OBJECT_0 {
        return false;
    }
    let mut exit_code = 1u32;
    unsafe { GetExitCodeProcess(proc.0, &raw mut exit_code) }.is_ok() && exit_code == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wide_null_terminates_cleanly() {
        let wide = to_wide_null("FX506HF");
        assert_eq!(wide.last().copied(), Some(0));
        assert_eq!(wide.len(), 8);
    }

    #[test]
    fn admin_check_rejects_missing_dir() {
        assert!(!is_admin_owned_dir(Path::new(
            r"C:\__nonexistent_rust_helper_dir__"
        )));
    }
}
