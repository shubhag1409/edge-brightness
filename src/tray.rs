use std::ffi::c_void;

use windows::core::w;
use windows::Win32::Foundation::{HWND, POINT};
use windows::Win32::Graphics::Gdi::{
    CreateBitmap, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, ReleaseDC, GetDC,
    BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS,
};
use windows::Win32::System::Registry::{
    RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY,
    HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_SZ,
};
use windows::Win32::UI::Shell::{
    ShellExecuteW, Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE,
    NIM_MODIFY, NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreateIconIndirect, CreatePopupMenu, DestroyIcon, DestroyMenu, GetCursorPos,
    SetForegroundWindow, TrackPopupMenu, HICON, ICONINFO, MF_CHECKED, MF_SEPARATOR, MF_STRING,
    MF_UNCHECKED, SW_SHOWNORMAL, TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_RIGHTBUTTON, WM_APP,
};

use crate::config::Config;

pub const WM_TRAY_ICON: u32 = WM_APP + 10;

pub const MENU_TOGGLE_ENABLED: u32 = 1001;
pub const MENU_TOGGLE_LOCK_CURSOR: u32 = 1002;
pub const MENU_TOGGLE_OSD: u32 = 1003;
pub const MENU_OPEN_CONFIG: u32 = 1004;
pub const MENU_TOGGLE_AUTOSTART: u32 = 1005;
pub const MENU_EXIT: u32 = 1006;

const RUN_KEY: windows::core::PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
const APP_VALUE_NAME: windows::core::PCWSTR = w!("EdgeBrightness");

pub struct TrayIcon {
    hwnd: HWND,
    hicon: HICON,
}

impl TrayIcon {
    pub fn add(hwnd: HWND, enabled: bool) -> Self {
        let hicon = create_sun_icon(32);
        let mut nid = make_nid(hwnd, hicon, enabled);
        unsafe {
            let _ = Shell_NotifyIconW(NIM_ADD, &mut nid);
        }
        Self { hwnd, hicon }
    }

    pub fn update_tooltip(&self, enabled: bool) {
        let mut nid = make_nid(self.hwnd, self.hicon, enabled);
        unsafe {
            let _ = Shell_NotifyIconW(NIM_MODIFY, &mut nid);
        }
    }

    pub fn show_menu(&self, enabled: bool, lock_cursor: bool, show_osd: bool) {
        unsafe {
            let Ok(menu) = CreatePopupMenu() else {
                return;
            };
            let flag = |on: bool| if on { MF_STRING | MF_CHECKED } else { MF_STRING | MF_UNCHECKED };

            let _ = AppendMenuW(menu, flag(enabled), MENU_TOGGLE_ENABLED as usize, w!("Enabled"));
            let _ = AppendMenuW(
                menu,
                flag(lock_cursor),
                MENU_TOGGLE_LOCK_CURSOR as usize,
                w!("Lock Cursor While Adjusting"),
            );
            let _ = AppendMenuW(
                menu,
                flag(show_osd),
                MENU_TOGGLE_OSD as usize,
                w!("Show On-Screen Indicator"),
            );
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
            let _ = AppendMenuW(menu, MF_STRING, MENU_OPEN_CONFIG as usize, w!("Open Config File"));
            let _ = AppendMenuW(
                menu,
                flag(is_autostart_enabled()),
                MENU_TOGGLE_AUTOSTART as usize,
                w!("Start with Windows"),
            );
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
            let _ = AppendMenuW(menu, MF_STRING, MENU_EXIT as usize, w!("Exit"));

            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);
            let _ = SetForegroundWindow(self.hwnd);
            let _ = TrackPopupMenu(
                menu,
                TPM_LEFTALIGN | TPM_BOTTOMALIGN | TPM_RIGHTBUTTON,
                pt.x,
                pt.y,
                0,
                self.hwnd,
                None,
            );
            let _ = DestroyMenu(menu);
        }
    }
}

impl Drop for TrayIcon {
    fn drop(&mut self) {
        unsafe {
            let mut nid = NOTIFYICONDATAW {
                cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
                hWnd: self.hwnd,
                uID: 1,
                ..Default::default()
            };
            let _ = Shell_NotifyIconW(NIM_DELETE, &mut nid);
            if !self.hicon.is_invalid() {
                let _ = DestroyIcon(self.hicon);
            }
        }
    }
}

fn make_nid(hwnd: HWND, hicon: HICON, enabled: bool) -> NOTIFYICONDATAW {
    let mut nid = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: 1,
        uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
        uCallbackMessage: WM_TRAY_ICON,
        hIcon: hicon,
        ..Default::default()
    };
    let tip = if enabled {
        "Edge Brightness (Active) — Double-tap right edge & slide"
    } else {
        "Edge Brightness (Paused)"
    };
    let utf16: Vec<u16> = tip.encode_utf16().collect();
    let len = utf16.len().min(nid.szTip.len() - 1);
    nid.szTip[..len].copy_from_slice(&utf16[..len]);
    nid
}

fn create_sun_icon(size: i32) -> HICON {
    let n = size as usize;
    let mut pixels = vec![0u32; n * n];
    let c = (n as f32 - 1.0) * 0.5;
    let core_r = n as f32 * 0.21;
    let ray_in = n as f32 * 0.28;
    let ray_out = n as f32 * 0.44;
    let ray_w = (n as f32 * 0.048).max(0.9);

    for y in 0..n {
        for x in 0..n {
            let dx = x as f32 - c;
            let dy = y as f32 - c;
            let dist = (dx * dx + dy * dy).sqrt();
            let mut cov = (core_r + 0.6 - dist).clamp(0.0, 1.0);

            if dist > ray_in - 0.8 && dist < ray_out + 0.8 {
                let angle = dy.atan2(dx);
                let sector = (angle * 8.0 / std::f32::consts::TAU).round()
                    * (std::f32::consts::TAU / 8.0);
                let da = (angle - sector).abs();
                let perp = da * dist;
                let side = (ray_w - perp).clamp(0.0, 1.0);
                let radial = ((dist - ray_in) / 0.8 + 0.5).clamp(0.0, 1.0)
                    * ((ray_out - dist) / 0.8 + 0.5).clamp(0.0, 1.0);
                cov = cov.max(side * radial);
            }

            if cov > 0.0 {
                let a = (cov * 255.0).round() as u32;
                let r = (255.0 * cov).round() as u32;
                let g = (205.0 * cov).round() as u32;
                let b = (60.0 * cov).round() as u32;
                pixels[y * n + x] = (a << 24) | (r << 16) | (g << 8) | b;
            }
        }
    }

    unsafe {
        let screen_dc = GetDC(None);
        let mem_dc = CreateCompatibleDC(screen_dc);
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: size,
                biHeight: -size,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut c_void = std::ptr::null_mut();
        let Ok(hbm_color) = CreateDIBSection(mem_dc, &bmi, DIB_RGB_COLORS, &mut bits, None, 0)
        else {
            let _ = DeleteDC(mem_dc);
            let _ = ReleaseDC(None, screen_dc);
            return HICON::default();
        };
        if !bits.is_null() {
            std::ptr::copy_nonoverlapping(pixels.as_ptr(), bits as *mut u32, n * n);
        }
        let mask_bytes = vec![0u8; ((size as usize + 15) / 16) * 2 * n];
        let hbm_mask = CreateBitmap(size, size, 1, 1, Some(mask_bytes.as_ptr() as *const c_void));

        let info = ICONINFO {
            fIcon: true.into(),
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: hbm_mask,
            hbmColor: hbm_color,
        };
        let icon = CreateIconIndirect(&info).unwrap_or_default();

        let _ = DeleteObject(hbm_color);
        let _ = DeleteObject(hbm_mask);
        let _ = DeleteDC(mem_dc);
        let _ = ReleaseDC(None, screen_dc);
        icon
    }
}

pub fn open_config_file() {
    let path = Config::config_path();
    let _ = Config::load(); // ensures file exists
    let path_w: Vec<u16> = path.to_string_lossy().encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        let _ = ShellExecuteW(
            None,
            w!("open"),
            w!("notepad.exe"),
            windows::core::PCWSTR(path_w.as_ptr()),
            None,
            SW_SHOWNORMAL,
        );
    }
}

pub fn is_autostart_enabled() -> bool {
    unsafe {
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, RUN_KEY, 0, KEY_READ, &mut hkey).is_err() {
            return false;
        }
        let exists = RegQueryValueExW(hkey, APP_VALUE_NAME, None, None, None, None).is_ok();
        let _ = RegCloseKey(hkey);
        exists
    }
}

pub fn toggle_autostart() {
    unsafe {
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, RUN_KEY, 0, KEY_READ | KEY_WRITE, &mut hkey).is_err() {
            return;
        }
        if RegQueryValueExW(hkey, APP_VALUE_NAME, None, None, None, None).is_ok() {
            let _ = RegDeleteValueW(hkey, APP_VALUE_NAME);
        } else if let Ok(exe) = std::env::current_exe() {
            let cmd = format!("\"{}\"", exe.to_string_lossy());
            let wide: Vec<u16> = cmd.encode_utf16().chain(std::iter::once(0)).collect();
            let bytes = std::slice::from_raw_parts(wide.as_ptr() as *const u8, wide.len() * 2);
            let _ = RegSetValueExW(hkey, APP_VALUE_NAME, 0, REG_SZ, Some(bytes));
            let _ = wide.len();
        }
        let _ = RegCloseKey(hkey);
    }
}
