#![allow(dead_code)] // Consumed when event loop / input dispatcher starts in Phase 5-6

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::thread::{self, JoinHandle};

use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
    CoSetProxyBlanket, CoUninitialize, EOAC_NONE, RPC_C_AUTHN_LEVEL_CALL,
    RPC_C_IMP_LEVEL_IMPERSONATE,
};
use windows::Win32::System::Variant::{VARIANT, VariantClear, VariantToInt32};
use windows::Win32::System::Wmi::{
    IWbemClassObject, IWbemLocator, WBEM_FLAG_FORWARD_ONLY, WBEM_FLAG_RETURN_IMMEDIATELY,
    WBEM_GENERIC_FLAG_TYPE, WbemLocator,
};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;
use windows::core::{BSTR, w};

use crate::log;

const RPC_C_AUTHN_WINNT: u32 = 10;
const RPC_C_AUTHZ_NONE: u32 = 0;

struct MtaComGuard(bool);

impl MtaComGuard {
    fn init() -> Self {
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        Self(hr.is_ok())
    }
}

impl Drop for MtaComGuard {
    fn drop(&mut self) {
        if self.0 {
            unsafe { CoUninitialize() };
        }
    }
}

struct VariantGuard(VARIANT);

impl Drop for VariantGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = VariantClear(&raw mut self.0);
        }
    }
}

pub struct WmiEventWatcher {
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl WmiEventWatcher {
    pub fn spawn(tx: Sender<i32>) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let stop_flag = Arc::clone(&stop);
        let handle = thread::Builder::new()
            .name("wmi-events".to_string())
            .spawn(move || {
                run_wmi_loop(&stop_flag, &|code| {
                    let _ = tx.send(code);
                })
            })
            .ok();
        Self { stop, handle }
    }

    pub fn spawn_to_hwnd(hwnd: HWND, msg_id: u32) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let stop_flag = Arc::clone(&stop);
        let raw_hwnd = hwnd.0 as usize;
        let handle = thread::Builder::new()
            .name("wmi-events".to_string())
            .spawn(move || {
                let target = HWND(raw_hwnd as *mut core::ffi::c_void);
                run_wmi_loop(&stop_flag, &|code| unsafe {
                    let _ = PostMessageW(Some(target), msg_id, WPARAM(code as usize), LPARAM(0));
                });
            })
            .ok();
        Self { stop, handle }
    }
}

impl Drop for WmiEventWatcher {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

fn run_wmi_loop(stop: &AtomicBool, on_event: &dyn Fn(i32)) {
    let _com = MtaComGuard::init();

    let mut attempt = 0u32;
    while !stop.load(Ordering::Relaxed) {
        let Ok(locator) = (unsafe {
            CoCreateInstance::<_, IWbemLocator>(&WbemLocator, None, CLSCTX_INPROC_SERVER)
        }) else {
            attempt += 1;
            if attempt == 1 {
                log::write_line("WMI: failed to create WbemLocator; retrying");
            }
            sleep_interruptible(stop, 2500);
            continue;
        };

        let Ok(services) = (unsafe {
            locator.ConnectServer(
                &BSTR::from(r"root\wmi"),
                &BSTR::new(),
                &BSTR::new(),
                &BSTR::new(),
                0,
                &BSTR::new(),
                None,
            )
        }) else {
            attempt += 1;
            if attempt == 1 {
                log::write_line("WMI: can't connect to root\\wmi; retrying");
            }
            sleep_interruptible(stop, 2500);
            continue;
        };

        let _ = unsafe {
            CoSetProxyBlanket(
                &services,
                RPC_C_AUTHN_WINNT,
                RPC_C_AUTHZ_NONE,
                None,
                RPC_C_AUTHN_LEVEL_CALL,
                RPC_C_IMP_LEVEL_IMPERSONATE,
                None,
                EOAC_NONE,
            )
        };

        let flags =
            WBEM_GENERIC_FLAG_TYPE(WBEM_FLAG_RETURN_IMMEDIATELY.0 | WBEM_FLAG_FORWARD_ONLY.0);
        let Ok(enumerator) = (unsafe {
            services.ExecNotificationQuery(
                &BSTR::from("WQL"),
                &BSTR::from("SELECT * FROM AsusAtkWmiEvent"),
                flags,
                None,
            )
        }) else {
            attempt += 1;
            if attempt == 1 {
                log::write_line("WMI: AsusAtkWmiEvent subscription unavailable; retrying");
            }
            sleep_interruptible(stop, 2500);
            continue;
        };

        let _ = unsafe {
            CoSetProxyBlanket(
                &enumerator,
                RPC_C_AUTHN_WINNT,
                RPC_C_AUTHZ_NONE,
                None,
                RPC_C_AUTHN_LEVEL_CALL,
                RPC_C_IMP_LEVEL_IMPERSONATE,
                None,
                EOAC_NONE,
            )
        };

        if attempt == 0 {
            log::write_line("WMI: subscribed to AsusAtkWmiEvent");
        } else {
            log::write_line("WMI: re-subscribed to AsusAtkWmiEvent");
        }
        attempt = 1;

        while !stop.load(Ordering::Relaxed) {
            let mut objs = [None];
            let mut returned = 0u32;
            let hr = unsafe { enumerator.Next(1500, &mut objs, &raw mut returned) };
            if hr.is_err() {
                log::write_line(&format!("WMI: enumerator error ({hr:?}), reconnecting"));
                break;
            }
            if returned == 0 {
                continue;
            }
            if let Some(code) = objs[0].take().as_ref().and_then(extract_event_id) {
                on_event(code);
            }
        }
        sleep_interruptible(stop, 1000);
    }
}

fn sleep_interruptible(stop: &AtomicBool, total_ms: u64) {
    let mut elapsed = 0u64;
    while elapsed < total_ms && !stop.load(Ordering::Relaxed) {
        let step = (total_ms - elapsed).min(150);
        thread::sleep(std::time::Duration::from_millis(step));
        elapsed += step;
    }
}

fn extract_event_id(obj: &IWbemClassObject) -> Option<i32> {
    let mut val = VariantGuard(VARIANT::default());
    unsafe { obj.Get(w!("EventID"), 0, &raw mut val.0, None, None) }.ok()?;
    unsafe { VariantToInt32(&raw const val.0) }.ok()
}
