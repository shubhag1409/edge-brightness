use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};

use windows::core::{w, BSTR, Interface, VARIANT};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoSetProxyBlanket, CoUninitialize, CLSCTX_INPROC_SERVER,
    COINIT_MULTITHREADED, EOAC_NONE, RPC_C_AUTHN_LEVEL_CALL, RPC_C_IMP_LEVEL_IMPERSONATE,
};
use windows::Win32::System::Rpc::{RPC_C_AUTHN_WINNT, RPC_C_AUTHZ_NONE};
use windows::Win32::System::Wmi::{
    IWbemClassObject, IWbemLocator, IWbemServices, WbemLocator, WBEM_FLAG_FORWARD_ONLY,
    WBEM_FLAG_RETURN_IMMEDIATELY, WBEM_INFINITE,
};

struct WorkerState {
    pending_set: Option<u8>,
    refresh: bool,
    shutdown: bool,
}

pub struct BrightnessController {
    current: Arc<AtomicU8>,
    shared: Arc<(Mutex<WorkerState>, Condvar)>,
    worker: Option<JoinHandle<()>>,
}

impl BrightnessController {
    pub fn start(debug: bool) -> Self {
        let current = Arc::new(AtomicU8::new(50));
        let shared = Arc::new((
            Mutex::new(WorkerState {
                pending_set: None,
                refresh: true,
                shutdown: false,
            }),
            Condvar::new(),
        ));

        let c_clone = Arc::clone(&current);
        let s_clone = Arc::clone(&shared);
        let worker = thread::spawn(move || {
            worker_main(c_clone, s_clone, debug);
        });

        Self {
            current,
            shared,
            worker: Some(worker),
        }
    }

    pub fn get(&self) -> u8 {
        self.current.load(Ordering::Relaxed)
    }

    /// Requests a non-blocking refresh from WMI (e.g., when entering brightness mode).
    pub fn refresh(&self) {
        let (lock, cv) = &*self.shared;
        if let Ok(mut st) = lock.lock() {
            st.refresh = true;
            cv.notify_one();
        }
    }

    /// Coalesces rapid brightness changes and applies the latest value on the WMI thread.
    pub fn set(&self, level: u8) {
        let level = level.min(100);
        self.current.store(level, Ordering::Relaxed);
        let (lock, cv) = &*self.shared;
        if let Ok(mut st) = lock.lock() {
            st.pending_set = Some(level);
            cv.notify_one();
        }
    }
}

impl Drop for BrightnessController {
    fn drop(&mut self) {
        let (lock, cv) = &*self.shared;
        if let Ok(mut st) = lock.lock() {
            st.shutdown = true;
            cv.notify_one();
        }
        if let Some(h) = self.worker.take() {
            let _ = h.join();
        }
    }
}

struct WmiSession {
    services: IWbemServices,
    instance_path: String,
    in_params_class: IWbemClassObject,
}

impl WmiSession {
    fn connect() -> windows::core::Result<Self> {
        unsafe {
            let locator: IWbemLocator =
                CoCreateInstance(&WbemLocator, None, CLSCTX_INPROC_SERVER)?;
            let services = locator.ConnectServer(
                &BSTR::from("ROOT\\WMI"),
                &BSTR::new(),
                &BSTR::new(),
                &BSTR::new(),
                0,
                &BSTR::new(),
                None,
            )?;

            CoSetProxyBlanket(
                &services,
                RPC_C_AUTHN_WINNT,
                RPC_C_AUTHZ_NONE,
                None,
                RPC_C_AUTHN_LEVEL_CALL,
                RPC_C_IMP_LEVEL_IMPERSONATE,
                None,
                EOAC_NONE,
            )?;

            // Find the internal display's InstanceName.
            let instance_name = query_instance_name(&services)?;
            let escaped = instance_name.replace('\\', "\\\\");
            let instance_path = format!("WmiMonitorBrightnessMethods.InstanceName=\"{escaped}\"");

            let mut class_obj: Option<IWbemClassObject> = None;
            services.GetObject(
                &BSTR::from("WmiMonitorBrightnessMethods"),
                Default::default(),
                None,
                Some(&mut class_obj),
                None,
            )?;
            let class_obj = class_obj.ok_or_else(|| {
                windows::core::Error::from(windows::Win32::Foundation::E_FAIL)
            })?;

            let mut in_params_class: Option<IWbemClassObject> = None;
            class_obj.GetMethod(
                w!("WmiSetBrightness"),
                0,
                &mut in_params_class,
                std::ptr::null_mut(),
            )?;
            let in_params_class = in_params_class.ok_or_else(|| {
                windows::core::Error::from(windows::Win32::Foundation::E_FAIL)
            })?;

            Ok(Self {
                services,
                instance_path,
                in_params_class,
            })
        }
    }

    fn read_brightness(&self) -> windows::core::Result<u8> {
        unsafe {
            let enumerator = self.services.ExecQuery(
                &BSTR::from("WQL"),
                &BSTR::from("SELECT CurrentBrightness FROM WmiMonitorBrightness"),
                WBEM_FLAG_FORWARD_ONLY | WBEM_FLAG_RETURN_IMMEDIATELY,
                None,
            )?;
            let mut objs: [Option<IWbemClassObject>; 1] = [None];
            let mut returned = 0u32;
            enumerator.Next(WBEM_INFINITE, &mut objs, &mut returned).ok()?;
            if returned == 0 {
                return Err(windows::core::Error::from(windows::Win32::Foundation::E_FAIL));
            }
            let obj = objs[0].as_ref().unwrap();
            let mut val = VARIANT::default();
            obj.Get(w!("CurrentBrightness"), 0, &mut val, None, None)?;
            let brightness = variant_to_u8(&val);
            brightness.ok_or_else(|| {
                windows::core::Error::from(windows::Win32::Foundation::E_FAIL)
            })
        }
    }

    fn set_brightness(&self, level: u8) -> windows::core::Result<()> {
        unsafe {
            let params = self.in_params_class.SpawnInstance(0)?;

            let timeout_var = VARIANT::from(1i32);
            params.Put(w!("Timeout"), 0, &timeout_var, 0)?;

            let level_var = VARIANT::from(level);
            params.Put(w!("Brightness"), 0, &level_var, 0)?;

            let mut out_params: Option<IWbemClassObject> = None;
            self.services.ExecMethod(
                &BSTR::from(self.instance_path.as_str()),
                &BSTR::from("WmiSetBrightness"),
                Default::default(),
                None,
                &params,
                Some(&mut out_params),
                None,
            )?;
            Ok(())
        }
    }
}

fn query_instance_name(services: &IWbemServices) -> windows::core::Result<String> {
    unsafe {
        let enumerator = services.ExecQuery(
            &BSTR::from("WQL"),
            &BSTR::from("SELECT InstanceName FROM WmiMonitorBrightnessMethods WHERE Active = True"),
            WBEM_FLAG_FORWARD_ONLY | WBEM_FLAG_RETURN_IMMEDIATELY,
            None,
        )?;
        let mut objs: [Option<IWbemClassObject>; 1] = [None];
        let mut returned = 0u32;
        enumerator.Next(WBEM_INFINITE, &mut objs, &mut returned).ok()?;
        if returned == 0 {
            return Err(windows::core::Error::from(windows::Win32::Foundation::E_FAIL));
        }
        let obj = objs[0].as_ref().unwrap();
        let mut val = VARIANT::default();
        obj.Get(w!("InstanceName"), 0, &mut val, None, None)?;
        let s = BSTR::try_from(&val)?.to_string();
        if s.is_empty() {
            Err(windows::core::Error::from(windows::Win32::Foundation::E_FAIL))
        } else {
            Ok(s)
        }
    }
}

fn variant_to_u8(v: &VARIANT) -> Option<u8> {
    if let Ok(n) = i32::try_from(v) {
        return Some(n.clamp(0, 100) as u8);
    }
    if let Ok(n) = u32::try_from(v) {
        return Some(n.min(100) as u8);
    }
    unsafe {
        let raw = v.as_raw().Anonymous.Anonymous;
        // VT_UI1 = 17
        if raw.vt == 17 {
            return Some(raw.Anonymous.bVal.min(100));
        }
    }
    None
}

fn worker_main(
    current: Arc<AtomicU8>,
    shared: Arc<(Mutex<WorkerState>, Condvar)>,
    debug: bool,
) {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }

    let mut session = match WmiSession::connect() {
        Ok(s) => {
            if debug {
                println!("[wmi] Connected: {}", s.instance_path);
            }
            Some(s)
        }
        Err(e) => {
            eprintln!("[wmi] Failed to connect to WmiMonitorBrightnessMethods: {e}");
            None
        }
    };

    let (lock, cv) = &*shared;
    loop {
        let (target, do_refresh, do_shutdown) = {
            let mut st = lock.lock().unwrap();
            while st.pending_set.is_none() && !st.refresh && !st.shutdown {
                st = cv.wait(st).unwrap();
            }
            let target = st.pending_set.take();
            let do_refresh = st.refresh;
            st.refresh = false;
            (target, do_refresh, st.shutdown)
        };

        if do_shutdown {
            break;
        }

        // Reconnect lazily if the display driver reset or initial connect failed.
        if session.is_none() {
            session = WmiSession::connect().ok();
        }

        let Some(ref s) = session else {
            continue;
        };

        if do_refresh && target.is_none() {
            match s.read_brightness() {
                Ok(b) => {
                    current.store(b, Ordering::Relaxed);
                    if debug {
                        println!("[wmi] Current brightness: {b}%");
                    }
                }
                Err(e) => {
                    if debug {
                        eprintln!("[wmi] Refresh error: {e}");
                    }
                }
            }
        }

        if let Some(level) = target {
            if let Err(e) = s.set_brightness(level) {
                eprintln!("[wmi] WmiSetBrightness({level}) failed: {e}");
                // Force reconnect next time.
                session = None;
            } else if debug {
                println!("[wmi] Set brightness -> {level}%");
            }
        }
    }

    // Ensure COM interface references drop before CoUninitialize.
    drop(session);
    unsafe {
        CoUninitialize();
    }
}

/// Ensure Interface import stays used cleanly if needed in future expansions.
#[allow(dead_code)]
fn _assert_interface<T: Interface>() {}
