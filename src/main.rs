#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod brightness;
mod config;
mod gesture;
mod hid;
mod kbd_backlight;
mod osd;
mod tray;
mod volume;

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::Console::{AttachConsole, ATTACH_PARENT_PROCESS};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::Input::{
    GetRawInputData, RegisterRawInputDevices, HRAWINPUT, RAWINPUT, RAWINPUTDEVICE,
    RAWINPUTHEADER, RIDEV_INPUTSINK, RID_INPUT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, KillTimer,
    PostQuitMessage, RegisterClassW, SetTimer, SetWindowsHookExW, TranslateMessage,
    UnhookWindowsHookEx, HHOOK, HWND_MESSAGE, MSG, WH_MOUSE_LL, WM_COMMAND, WM_DESTROY,
    WM_INPUT, WM_MOUSEMOVE, WM_RBUTTONUP, WM_TIMER, WNDCLASSW,
};

use brightness::BrightnessController;
use config::Config;
use gesture::{GestureDetector, GestureEvent, GestureMode, ZoneSpec};
use hid::TouchParser;
use kbd_backlight::KbdBacklightController;
use osd::{OsdWindow, TIMER_OSD_FADE};
use volume::VolumeController;
use tray::{
    open_config_file, toggle_autostart, TrayIcon, MENU_EXIT, MENU_OPEN_CONFIG,
    MENU_TOGGLE_AUTOSTART, MENU_TOGGLE_ENABLED, MENU_TOGGLE_LOCK_CURSOR, MENU_TOGGLE_OSD,
    WM_TRAY_ICON,
};

const TIMER_GESTURE_TICK: usize = 1;
const MSG_CLASS_NAME: PCWSTR = w!("EdgeBrightnessMsgWindow");
const OSD_CLASS_NAME: PCWSTR = w!("EdgeBrightnessOsdWindow");

/// Shared atomic consulted by the low-level mouse hook so it stays lock-free and ultra fast.
static CURSOR_LOCKED: AtomicBool = AtomicBool::new(false);

struct AppState {
    debug: bool,
    enabled: bool,
    lock_cursor: bool,
    show_osd: bool,
    parser: TouchParser,
    right_detector: GestureDetector,
    left_detector: GestureDetector,
    brightness: BrightnessController,
    volume: VolumeController,
    kbd: KbdBacklightController,
    osd: Option<OsdWindow>,
    tray: Option<TrayIcon>,
    raw_buf: Vec<u8>,
}

thread_local! {
    static APP: RefCell<Option<AppState>> = const { RefCell::new(None) };
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let debug = args.iter().any(|a| a == "--debug" || a == "-d");
    let test_wmi = args.iter().any(|a| a == "--test-wmi");
    let test_kbd = args.iter().any(|a| a == "--test-kbd");
    let test_vol = args.iter().any(|a| a == "--test-vol");
    let force_tray = args.iter().any(|a| a == "--tray");
    let force_osd = args.iter().any(|a| a == "--osd");

    if debug || test_wmi || test_kbd || test_vol {
        unsafe {
            let _ = AttachConsole(ATTACH_PARENT_PROCESS);
        }
    }

    if test_vol {
        let vol = VolumeController::start(true);
        std::thread::sleep(std::time::Duration::from_millis(300));
        let cur = vol.get();
        println!("[test-vol] Read current speaker volume: {cur}%");
        let nudge = if cur < 95 { cur + 2 } else { cur - 2 };
        println!("[test-vol] Briefly nudging {cur}% -> {nudge}% -> {cur}%");
        vol.set(nudge);
        std::thread::sleep(std::time::Duration::from_millis(250));
        vol.set(cur);
        std::thread::sleep(std::time::Duration::from_millis(250));
        println!("[test-vol] Done.");
        return;
    }

    if test_kbd {
        let kbd = KbdBacklightController::start(2, true);
        std::thread::sleep(std::time::Duration::from_millis(250));
        let cur = kbd.get();
        println!("[test-kbd] Current keyboard backlight level: {cur}");
        let next = if cur < 2 { cur + 1 } else { 0 };
        println!("[test-kbd] Briefly stepping {cur} -> {next} -> {cur}");
        kbd.set(next);
        std::thread::sleep(std::time::Duration::from_millis(350));
        kbd.set(cur);
        std::thread::sleep(std::time::Duration::from_millis(250));
        println!("[test-kbd] Done.");
        return;
    }

    if test_wmi {
        let b = BrightnessController::start(true);
        std::thread::sleep(std::time::Duration::from_millis(600));
        let cur = b.get();
        println!("[test-wmi] Read current brightness: {cur}%");
        let nudge = if cur < 95 { cur + 2 } else { cur - 2 };
        println!("[test-wmi] Briefly testing WmiSetBrightness({nudge}%) -> restoring {cur}%");
        b.set(nudge);
        std::thread::sleep(std::time::Duration::from_millis(350));
        b.set(cur);
        std::thread::sleep(std::time::Duration::from_millis(350));
        println!("[test-wmi] Done.");
        return;
    }

    // Ensure only one instance runs at a time.
    let _mutex = unsafe {
        let h = CreateMutexW(None, true, w!("Local\\EdgeBrightnessSingleInstance"));
        if GetLastError() == ERROR_ALREADY_EXISTS {
            if debug {
                eprintln!("Edge Brightness is already running.");
            }
            return;
        }
        h.ok()
    };

    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }

    let cfg = Config::load();
    if debug {
        println!(
            "Edge Brightness starting (right x>={:.2} screen, left x<={:.2} keyboard, y={:.2}..{:.2}, config={})",
            cfg.zone_x_min,
            cfg.left_zone_x_max,
            cfg.zone_y_min,
            cfg.zone_y_max,
            Config::config_path().display()
        );
        println!("RIGHT edge: double-tap -> screen brightness, triple-tap -> speaker volume. LEFT edge: double-tap -> keyboard backlight.");
    }

    let hinstance = unsafe { GetModuleHandleW(None).unwrap_or_default() };

    register_class(hinstance, MSG_CLASS_NAME, Some(msg_wnd_proc));
    register_class(hinstance, OSD_CLASS_NAME, Some(osd_wnd_proc));

    let msg_hwnd = unsafe {
        CreateWindowExW(
            Default::default(),
            MSG_CLASS_NAME,
            w!("EdgeBrightness"),
            Default::default(),
            0,
            0,
            0,
            0,
            HWND_MESSAGE,
            None,
            hinstance,
            None,
        )
        .expect("failed to create message window")
    };

    // Register for Windows Precision Touchpad Raw Input (Usage Page 0x0D Digitizer, Usage 0x05 Touch Pad).
    let rid = [RAWINPUTDEVICE {
        usUsagePage: 0x0D,
        usUsage: 0x05,
        dwFlags: RIDEV_INPUTSINK,
        hwndTarget: msg_hwnd,
    }];
    unsafe {
        if let Err(e) = RegisterRawInputDevices(&rid, std::mem::size_of::<RAWINPUTDEVICE>() as u32) {
            eprintln!("RegisterRawInputDevices failed: {e}");
            return;
        }
    }

    // Install low-level mouse hook to hold the cursor steady while actively sliding brightness.
    let mouse_hook: HHOOK = unsafe {
        SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_hook_proc), hinstance, 0).unwrap_or_default()
    };

    let show_osd = cfg.show_osd || force_osd;
    let show_tray = cfg.show_tray || force_tray;

    let osd = if show_osd {
        OsdWindow::new(OSD_CLASS_NAME)
    } else {
        None
    };
    let tray = if show_tray {
        Some(TrayIcon::add(msg_hwnd, true))
    } else {
        None
    };

    let right_zone = ZoneSpec::right_screen_and_volume(&cfg);
    let left_zone = ZoneSpec::left_keyboard(&cfg);
    let kbd_max = cfg.kbd_max_level;

    let state = AppState {
        debug,
        enabled: true,
        lock_cursor: cfg.lock_cursor,
        show_osd,
        parser: TouchParser::new(),
        right_detector: GestureDetector::new(cfg.clone(), right_zone),
        left_detector: GestureDetector::new(cfg, left_zone),
        brightness: BrightnessController::start(debug),
        volume: VolumeController::start(debug),
        kbd: KbdBacklightController::start(kbd_max, debug),
        osd,
        tray,
        raw_buf: vec![0u8; 512],
    };

    APP.with(|cell| {
        *cell.borrow_mut() = Some(state);
    });

    // Periodic timer for gesture timeouts (exit Armed mode & safety unlock cursor).
    unsafe {
        let _ = SetTimer(msg_hwnd, TIMER_GESTURE_TICK, 60, None);
    }

    let mut msg = MSG::default();
    unsafe {
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    CURSOR_LOCKED.store(false, Ordering::Relaxed);
    unsafe {
        let _ = KillTimer(msg_hwnd, TIMER_GESTURE_TICK);
        if !mouse_hook.is_invalid() {
            let _ = UnhookWindowsHookEx(mouse_hook);
        }
    }

    APP.with(|cell| {
        *cell.borrow_mut() = None;
    });
}

fn register_class(
    hinstance: windows::Win32::Foundation::HMODULE,
    name: PCWSTR,
    wnd_proc: windows::Win32::UI::WindowsAndMessaging::WNDPROC,
) {
    let wc = WNDCLASSW {
        lpfnWndProc: wnd_proc,
        hInstance: hinstance.into(),
        lpszClassName: name,
        ..Default::default()
    };
    unsafe {
        let _ = RegisterClassW(&wc);
    }
}

unsafe extern "system" fn mouse_hook_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 && wparam.0 as u32 == WM_MOUSEMOVE && CURSOR_LOCKED.load(Ordering::Relaxed) {
        // Swallow cursor movement while the user is actively dragging brightness.
        return LRESULT(1);
    }
    CallNextHookEx(None, code, wparam, lparam)
}

unsafe extern "system" fn osd_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_TIMER && wparam.0 == TIMER_OSD_FADE {
        APP.with(|cell| {
            if let Ok(mut opt) = cell.try_borrow_mut() {
                if let Some(app) = opt.as_mut() {
                    if let Some(osd) = app.osd.as_mut() {
                        osd.on_fade_tick();
                    }
                }
            }
        });
        return LRESULT(0);
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

unsafe extern "system" fn msg_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_INPUT => {
            handle_raw_input(lparam);
            LRESULT(0)
        }
        WM_TIMER => {
            if wparam.0 == TIMER_GESTURE_TICK {
                handle_tick();
            }
            LRESULT(0)
        }
        WM_TRAY_ICON => {
            let ev = lparam.0 as u32;
            if ev == WM_RBUTTONUP {
                let (enabled, lock_cursor, show_osd) = APP.with(|cell| {
                    if let Ok(opt) = cell.try_borrow() {
                        if let Some(app) = opt.as_ref() {
                            return (app.enabled, app.lock_cursor, app.show_osd);
                        }
                    }
                    (true, true, true)
                });
                APP.with(|cell| {
                    if let Ok(opt) = cell.try_borrow() {
                        if let Some(app) = opt.as_ref() {
                            if let Some(tray) = app.tray.as_ref() {
                                tray.show_menu(enabled, lock_cursor, show_osd);
                            }
                        }
                    }
                });
            }
            LRESULT(0)
        }
        WM_COMMAND => {
            let cmd = (wparam.0 & 0xFFFF) as u32;
            handle_menu_command(cmd);
            LRESULT(0)
        }
        WM_DESTROY => {
            CURSOR_LOCKED.store(false, Ordering::Relaxed);
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn handle_raw_input(lparam: LPARAM) {
    let hraw = HRAWINPUT(lparam.0 as *mut _);
    APP.with(|cell| {
        let Ok(mut opt) = cell.try_borrow_mut() else {
            return;
        };
        let Some(app) = opt.as_mut() else {
            return;
        };
        if !app.enabled {
            return;
        }

        let mut size = 0u32;
        let header_size = std::mem::size_of::<RAWINPUTHEADER>() as u32;
        let res = unsafe { GetRawInputData(hraw, RID_INPUT, None, &mut size, header_size) };
        if res == u32::MAX || size == 0 {
            return;
        }
        if app.raw_buf.len() < size as usize {
            app.raw_buf.resize(size as usize, 0);
        }
        let read = unsafe {
            GetRawInputData(
                hraw,
                RID_INPUT,
                Some(app.raw_buf.as_mut_ptr() as *mut _),
                &mut size,
                header_size,
            )
        };
        if read == u32::MAX || read == 0 {
            return;
        }

        let raw = unsafe { &*(app.raw_buf.as_ptr() as *const RAWINPUT) };
        let contacts = app.parser.parse_raw_input(raw, app.debug);

        if app.debug && !contacts.is_empty() {
            let summary: Vec<String> = contacts
                .iter()
                .map(|c| format!("id={}({:.2},{:.2},c={})", c.id, c.x, c.y, c.confidence as u8))
                .collect();
            println!("[touch] {}", summary.join(" "));
        }

        let now = Instant::now();
        let cur_b = app.brightness.get();
        let cur_v = app.volume.get();
        let cur_k = app.kbd.get();
        let left_busy = app.left_detector.is_in_mode();
        let right_busy = app.right_detector.is_in_mode();

        let rev = if !left_busy {
            app.right_detector.process_frame(&contacts, cur_b, cur_v, now)
        } else {
            GestureEvent::None
        };
        let lev = if !right_busy && !app.right_detector.is_in_mode() {
            app.left_detector.process_frame(&contacts, cur_k, 0, now)
        } else {
            GestureEvent::None
        };
        apply_right_event(app, rev);
        apply_left_event(app, lev);
    });
}

fn handle_tick() {
    APP.with(|cell| {
        let Ok(mut opt) = cell.try_borrow_mut() else {
            return;
        };
        let Some(app) = opt.as_mut() else {
            return;
        };
        let now = Instant::now();
        let rev = app.right_detector.tick(now, app.brightness.get());
        let lev = app.left_detector.tick(now, app.kbd.get());
        apply_right_event(app, rev);
        apply_left_event(app, lev);
    });
}

fn sync_cursor_lock(app: &AppState) {
    let should_lock = app.enabled
        && app.lock_cursor
        && (app.right_detector.is_actively_adjusting()
            || app.left_detector.is_actively_adjusting());
    CURSOR_LOCKED.store(should_lock, Ordering::Relaxed);
}

fn apply_right_event(app: &mut AppState, ev: GestureEvent) {
    sync_cursor_lock(app);

    match ev {
        GestureEvent::None => {}
        GestureEvent::EnterMode(GestureMode::Primary) => {
            app.brightness.refresh();
            let b = app.brightness.get();
            if app.debug {
                println!("[gesture:right] ENTER screen brightness mode (current={b}%)");
            }
            if app.show_osd {
                if let Some(osd) = app.osd.as_mut() {
                    osd.show(b);
                }
            }
        }
        GestureEvent::EnterMode(GestureMode::Secondary) => {
            app.volume.refresh();
            let v = app.volume.get();
            if app.debug {
                println!("[gesture:right] ENTER speaker volume mode (current={v}%)");
            }
            if app.show_osd {
                if let Some(osd) = app.osd.as_mut() {
                    osd.show(v);
                }
            }
        }
        GestureEvent::SetValue(GestureMode::Primary, level) => {
            if app.debug {
                println!("[gesture:right] SET screen brightness -> {level}%");
            }
            app.brightness.set(level);
            if app.show_osd {
                if let Some(osd) = app.osd.as_mut() {
                    osd.show(level);
                }
            }
        }
        GestureEvent::SetValue(GestureMode::Secondary, level) => {
            if app.debug {
                println!("[gesture:right] SET speaker volume -> {level}%");
            }
            app.volume.set(level);
            if app.show_osd {
                if let Some(osd) = app.osd.as_mut() {
                    osd.show(level);
                }
            }
        }
        GestureEvent::ExitMode(_) => {
            if app.debug {
                println!("[gesture:right] EXIT mode");
            }
            if let Some(osd) = app.osd.as_mut() {
                osd.begin_fade();
            }
        }
    }
}

fn apply_left_event(app: &mut AppState, ev: GestureEvent) {
    sync_cursor_lock(app);

    match ev {
        GestureEvent::None => {}
        GestureEvent::EnterMode(_) => {
            app.kbd.refresh();
            if app.debug {
                println!(
                    "[gesture:left] ENTER keyboard backlight mode (current={})",
                    app.kbd.get()
                );
            }
        }
        GestureEvent::SetValue(_, level) => {
            if app.debug {
                println!("[gesture:left] SET keyboard backlight -> {level}");
            }
            app.kbd.set(level);
        }
        GestureEvent::ExitMode(_) => {
            if app.debug {
                println!("[gesture:left] EXIT keyboard backlight mode");
            }
        }
    }
}

fn handle_menu_command(cmd: u32) {
    match cmd {
        MENU_TOGGLE_ENABLED => {
            APP.with(|cell| {
                if let Ok(mut opt) = cell.try_borrow_mut() {
                    if let Some(app) = opt.as_mut() {
                        app.enabled = !app.enabled;
                        if !app.enabled {
                            let rev = app.right_detector.reset();
                            let lev = app.left_detector.reset();
                            apply_right_event(app, rev);
                            apply_left_event(app, lev);
                            CURSOR_LOCKED.store(false, Ordering::Relaxed);
                        }
                        if let Some(tray) = app.tray.as_ref() {
                            tray.update_tooltip(app.enabled);
                        }
                    }
                }
            });
        }
        MENU_TOGGLE_LOCK_CURSOR => {
            APP.with(|cell| {
                if let Ok(mut opt) = cell.try_borrow_mut() {
                    if let Some(app) = opt.as_mut() {
                        app.lock_cursor = !app.lock_cursor;
                        if !app.lock_cursor {
                            CURSOR_LOCKED.store(false, Ordering::Relaxed);
                        }
                    }
                }
            });
        }
        MENU_TOGGLE_OSD => {
            APP.with(|cell| {
                if let Ok(mut opt) = cell.try_borrow_mut() {
                    if let Some(app) = opt.as_mut() {
                        app.show_osd = !app.show_osd;
                        if app.show_osd && app.osd.is_none() {
                            app.osd = OsdWindow::new(OSD_CLASS_NAME);
                        } else if !app.show_osd {
                            if let Some(osd) = app.osd.as_mut() {
                                osd.begin_fade();
                            }
                        }
                    }
                }
            });
        }
        MENU_OPEN_CONFIG => open_config_file(),
        MENU_TOGGLE_AUTOSTART => toggle_autostart(),
        MENU_EXIT => unsafe {
            CURSOR_LOCKED.store(false, Ordering::Relaxed);
            PostQuitMessage(0);
        },
        _ => {}
    }
}
