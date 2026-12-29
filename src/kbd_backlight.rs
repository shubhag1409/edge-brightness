use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};

use windows::core::w;
use windows::Win32::Foundation::{CloseHandle, GENERIC_READ, GENERIC_WRITE, HANDLE};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows::Win32::System::IO::DeviceIoControl;

const IOCTL_BACKLIGHT: u32 = 0x8310_2144;
const CMD_CAPABILITY: u32 = 0x01;
const CMD_STATUS: u32 = 0x32;
const CMD_SET_BASE: u32 = 0x33;

struct WorkerState {
    pending_set: Option<u8>,
    refresh: bool,
    shutdown: bool,
}

pub struct KbdBacklightController {
    supported: Arc<AtomicBool>,
    current: Arc<AtomicU8>,
    max_level: u8,
    shared: Arc<(Mutex<WorkerState>, Condvar)>,
    worker: Option<JoinHandle<()>>,
}

impl KbdBacklightController {
    pub fn start(max_level: u8, debug: bool) -> Self {
        let max_level = max_level.clamp(1, 3);
        let supported = Arc::new(AtomicBool::new(false));
        let current = Arc::new(AtomicU8::new(0));
        let shared = Arc::new((
            Mutex::new(WorkerState {
                pending_set: None,
                refresh: true,
                shutdown: false,
            }),
            Condvar::new(),
        ));

        let sup_clone = Arc::clone(&supported);
        let cur_clone = Arc::clone(&current);
        let s_clone = Arc::clone(&shared);
        let worker = thread::spawn(move || {
            worker_main(sup_clone, cur_clone, max_level, s_clone, debug);
        });

        Self {
            supported,
            current,
            max_level,
            shared,
            worker: Some(worker),
        }
    }

    #[allow(dead_code)]
    pub fn is_supported(&self) -> bool {
        self.supported.load(Ordering::Relaxed)
    }

    pub fn get(&self) -> u8 {
        self.current.load(Ordering::Relaxed)
    }

    pub fn refresh(&self) {
        let (lock, cv) = &*self.shared;
        if let Ok(mut st) = lock.lock() {
            st.refresh = true;
            cv.notify_one();
        }
    }

    pub fn set(&self, level: u8) {
        let level = level.min(self.max_level);
        self.current.store(level, Ordering::Relaxed);
        let (lock, cv) = &*self.shared;
        if let Ok(mut st) = lock.lock() {
            st.pending_set = Some(level);
            cv.notify_one();
        }
    }
}

impl Drop for KbdBacklightController {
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

fn send_ioctl(cmd: u32) -> Option<u32> {
    unsafe {
        let h: HANDLE = CreateFileW(
            w!("\\\\.\\EnergyDrv"),
            (GENERIC_READ | GENERIC_WRITE).0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            None,
        )
        .ok()?;

        let mut in_buf = cmd;
        let mut out_buf = 0u32;
        let mut bytes_returned = 0u32;
        let res = DeviceIoControl(
            h,
            IOCTL_BACKLIGHT,
            Some(&mut in_buf as *mut u32 as *mut _),
            std::mem::size_of::<u32>() as u32,
            Some(&mut out_buf as *mut u32 as *mut _),
            std::mem::size_of::<u32>() as u32,
            Some(&mut bytes_returned),
            None,
        );
        let _ = CloseHandle(h);
        if res.is_ok() && bytes_returned >= 4 {
            Some(out_buf)
        } else {
            None
        }
    }
}

fn read_level() -> Option<u8> {
    let out = send_ioctl(CMD_STATUS)?;
    // Lenovo EnergyDrv returns low bit 1 if supported, level in bits 1..=2:
    // 0 -> 0x00010001 (Off), 1 -> 0x00010003 (Low), 2 -> 0x00010005 (High), 3 -> 0x00010007 (Auto).
    if (out & 0x01) == 0 {
        return None;
    }
    Some(((out >> 1) & 0x03) as u8)
}

fn write_level(level: u8) -> Option<u32> {
    let cmd = ((level as u32) << 16) | CMD_SET_BASE;
    send_ioctl(cmd)
}

fn worker_main(
    supported: Arc<AtomicBool>,
    current: Arc<AtomicU8>,
    max_level: u8,
    shared: Arc<(Mutex<WorkerState>, Condvar)>,
    debug: bool,
) {
    if let Some(cap) = send_ioctl(CMD_CAPABILITY) {
        let is_sup = cap != 0;
        supported.store(is_sup, Ordering::Relaxed);
        if debug {
            println!("[kbd] EnergyDrv capability=0x{cap:08X} (supported={is_sup}, max_level={max_level})");
        }
    } else if debug {
        eprintln!("[kbd] \\\\.\\EnergyDrv unavailable; keyboard backlight disabled.");
    }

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

        if do_refresh && target.is_none() {
            if let Some(lvl) = read_level() {
                current.store(lvl.min(max_level), Ordering::Relaxed);
                supported.store(true, Ordering::Relaxed);
                if debug {
                    println!("[kbd] Current keyboard backlight level: {lvl}");
                }
            }
        }

        if let Some(level) = target {
            let clamped = level.min(max_level);
            match write_level(clamped) {
                Some(out) => {
                    supported.store(true, Ordering::Relaxed);
                    if debug {
                        println!("[kbd] Set keyboard backlight -> {clamped} (out=0x{out:08X})");
                    }
                }
                None => {
                    if debug {
                        eprintln!("[kbd] Failed to set keyboard backlight level {clamped}");
                    }
                }
            }
        }
    }
}
