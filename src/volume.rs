use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};

use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::{eConsole, eRender, IMMDeviceEnumerator, MMDeviceEnumerator};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_ALL, COINIT_MULTITHREADED,
};

struct WorkerState {
    pending_set: Option<u8>,
    refresh: bool,
    shutdown: bool,
}

pub struct VolumeController {
    current: Arc<AtomicU8>,
    shared: Arc<(Mutex<WorkerState>, Condvar)>,
    worker: Option<JoinHandle<()>>,
}

impl VolumeController {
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

        let cur_clone = Arc::clone(&current);
        let s_clone = Arc::clone(&shared);
        let worker = thread::spawn(move || {
            worker_main(cur_clone, s_clone, debug);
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

    pub fn refresh(&self) {
        let (lock, cv) = &*self.shared;
        if let Ok(mut st) = lock.lock() {
            st.refresh = true;
            cv.notify_one();
        }
    }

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

impl Drop for VolumeController {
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

fn connect_endpoint() -> windows::core::Result<IAudioEndpointVolume> {
    unsafe {
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let device = enumerator.GetDefaultAudioEndpoint(eRender, eConsole)?;
        device.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None)
    }
}

fn read_volume(ep: &IAudioEndpointVolume) -> windows::core::Result<u8> {
    let scalar = unsafe { ep.GetMasterVolumeLevelScalar()? };
    Ok((scalar.clamp(0.0, 1.0) * 100.0).round() as u8)
}

fn write_volume(ep: &IAudioEndpointVolume, level: u8) -> windows::core::Result<()> {
    let scalar = (level.min(100) as f32) / 100.0;
    unsafe {
        ep.SetMasterVolumeLevelScalar(scalar, std::ptr::null())?;
        // Unmute automatically when the user raises volume above 0%.
        if level > 0 {
            if let Ok(muted) = ep.GetMute() {
                if muted.as_bool() {
                    let _ = ep.SetMute(false, std::ptr::null());
                }
            }
        }
    }
    Ok(())
}

fn worker_main(
    current: Arc<AtomicU8>,
    shared: Arc<(Mutex<WorkerState>, Condvar)>,
    debug: bool,
) {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }

    let mut endpoint = match connect_endpoint() {
        Ok(ep) => Some(ep),
        Err(e) => {
            if debug {
                eprintln!("[vol] Failed to connect default audio endpoint: {e}");
            }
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

        if endpoint.is_none() {
            endpoint = connect_endpoint().ok();
        }

        // Always refresh from the active default endpoint (handles Bluetooth/headphone switches cleanly).
        if do_refresh && target.is_none() {
            if let Ok(ep) = connect_endpoint() {
                if let Ok(v) = read_volume(&ep) {
                    current.store(v, Ordering::Relaxed);
                    if debug {
                        println!("[vol] Current speaker volume: {v}%");
                    }
                }
                endpoint = Some(ep);
            }
        }

        if let Some(level) = target {
            let Some(ref ep) = endpoint else {
                continue;
            };
            if let Err(e) = write_volume(ep, level) {
                if debug {
                    eprintln!("[vol] Set volume({level}) failed: {e}");
                }
                endpoint = None;
            } else if debug {
                println!("[vol] Set speaker volume -> {level}%");
            }
        }
    }

    drop(endpoint);
    unsafe {
        CoUninitialize();
    }
}
