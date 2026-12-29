use std::ffi::c_void;

use windows::core::w;
use windows::Win32::Foundation::{COLORREF, HWND, POINT, RECT, SIZE};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, CreateFontW, DeleteDC, DeleteObject, DrawTextW,
    GetDC, ReleaseDC, SelectObject, SetBkColor, SetTextColor, AC_SRC_ALPHA, AC_SRC_OVER,
    BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION, CLEARTYPE_QUALITY, DIB_RGB_COLORS,
    DT_CENTER, DT_NOCLIP, DT_SINGLELINE, DT_VCENTER, FW_SEMIBOLD, HBITMAP, HFONT,
};
use windows::Win32::UI::HiDpi::GetDpiForSystem;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, GetSystemMetrics, KillTimer, SetTimer, ShowWindow,
    UpdateLayeredWindow, SM_CXSCREEN, SM_CYSCREEN, SW_HIDE, SW_SHOWNOACTIVATE, ULW_ALPHA,
    WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

pub const TIMER_OSD_FADE: usize = 2;

pub struct OsdWindow {
    hwnd: HWND,
    width: i32,
    height: i32,
    scale: f32,
    brightness: u8,
    alpha: u8,
    fading: bool,
    visible: bool,
}

impl OsdWindow {
    pub fn new(class_name: windows::core::PCWSTR) -> Option<Self> {
        let dpi = unsafe { GetDpiForSystem() }.max(96);
        let scale = dpi as f32 / 96.0;
        let width = (64.0 * scale).round() as i32;
        let height = (224.0 * scale).round() as i32;

        let screen_w = unsafe { GetSystemMetrics(SM_CXSCREEN) };
        let screen_h = unsafe { GetSystemMetrics(SM_CYSCREEN) };
        let margin = (24.0 * scale).round() as i32;
        let x = screen_w - width - margin;
        let y = (screen_h - height) / 2;

        let hwnd = unsafe {
            CreateWindowExW(
                WS_EX_LAYERED
                    | WS_EX_TRANSPARENT
                    | WS_EX_TOPMOST
                    | WS_EX_TOOLWINDOW
                    | WS_EX_NOACTIVATE,
                class_name,
                w!("EdgeBrightnessOSD"),
                WS_POPUP,
                x,
                y,
                width,
                height,
                None,
                None,
                None,
                None,
            )
            .ok()?
        };

        Some(Self {
            hwnd,
            width,
            height,
            scale,
            brightness: 50,
            alpha: 0,
            fading: false,
            visible: false,
        })
    }

    pub fn show(&mut self, brightness: u8) {
        self.brightness = brightness.min(100);
        self.alpha = 255;
        self.fading = false;
        unsafe {
            let _ = KillTimer(self.hwnd, TIMER_OSD_FADE);
        }
        self.position_right_center();
        self.render();
        if !self.visible {
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
            }
            self.visible = true;
        }
    }

    pub fn begin_fade(&mut self) {
        if !self.visible || self.fading {
            return;
        }
        self.fading = true;
        unsafe {
            let _ = SetTimer(self.hwnd, TIMER_OSD_FADE, 16, None);
        }
    }

    pub fn on_fade_tick(&mut self) {
        if !self.fading {
            return;
        }
        if self.alpha <= 24 {
            self.alpha = 0;
            self.fading = false;
            self.visible = false;
            unsafe {
                let _ = KillTimer(self.hwnd, TIMER_OSD_FADE);
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
        } else {
            self.alpha -= 24;
            self.render();
        }
    }

    fn position_right_center(&self) {
        let screen_w = unsafe { GetSystemMetrics(SM_CXSCREEN) };
        let screen_h = unsafe { GetSystemMetrics(SM_CYSCREEN) };
        let margin = (24.0 * self.scale).round() as i32;
        let x = screen_w - self.width - margin;
        let y = (screen_h - self.height) / 2;
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::SetWindowPos(
                self.hwnd,
                windows::Win32::UI::WindowsAndMessaging::HWND_TOPMOST,
                x,
                y,
                self.width,
                self.height,
                windows::Win32::UI::WindowsAndMessaging::SWP_NOACTIVATE
                    | windows::Win32::UI::WindowsAndMessaging::SWP_NOOWNERZORDER,
            );
        }
    }

    fn render(&self) {
        let w = self.width as usize;
        let h = self.height as usize;
        let s = self.scale;

        let mut pixels = vec![0u32; w * h];

        // Pill background SDF
        let cx = (w as f32 - 1.0) * 0.5;
        let cy = (h as f32 - 1.0) * 0.5;
        let half_w = w as f32 * 0.5 - 1.0;
        let half_h = h as f32 * 0.5 - 1.0;
        let radius = half_w;

        // Inner vertical bar track geometry
        let bar_w = 10.0 * s;
        let bar_half_w = bar_w * 0.5;
        let bar_top = 44.0 * s;
        let bar_bottom = h as f32 - 48.0 * s;
        let bar_h = (bar_bottom - bar_top).max(1.0);
        let fill_frac = self.brightness as f32 / 100.0;
        let fill_top = bar_bottom - bar_h * fill_frac;

        // Sun icon center near bottom
        let sun_cx = cx;
        let sun_cy = h as f32 - 24.0 * s;
        let sun_r = 4.6 * s;

        for py in 0..h {
            let fy = py as f32;
            for px in 0..w {
                let fx = px as f32;

                // Outer pill rounded-rect SDF
                let d_pill = rounded_rect_sdf(fx - cx, fy - cy, half_w, half_h, radius);
                let pill_cov = (0.5 - d_pill).clamp(0.0, 1.0);
                if pill_cov <= 0.0 {
                    continue;
                }

                // Base dark translucent glass color
                let mut r = 20.0_f32;
                let mut g = 22.0_f32;
                let mut b = 28.0_f32;
                let mut a = 216.0 * pill_cov;

                // Subtle inner white rim (1px border)
                let border_cov = (1.0 - (d_pill + 1.0).abs()).clamp(0.0, 1.0) * pill_cov;
                if border_cov > 0.0 {
                    blend_over(&mut r, &mut g, &mut b, &mut a, 255.0, 255.0, 255.0, 48.0 * border_cov);
                }

                // Vertical bar track background
                let bar_cy = (bar_top + bar_bottom) * 0.5;
                let bar_half_h = bar_h * 0.5;
                let d_track = rounded_rect_sdf(fx - cx, fy - bar_cy, bar_half_w, bar_half_h, bar_half_w);
                let track_cov = (0.5 - d_track).clamp(0.0, 1.0);
                if track_cov > 0.0 {
                    blend_over(&mut r, &mut g, &mut b, &mut a, 255.0, 255.0, 255.0, 45.0 * track_cov);

                    // Filled brightness portion (warm bright white/gold)
                    if fill_frac > 0.005 {
                        let fill_edge = (fy - fill_top + 0.5).clamp(0.0, 1.0);
                        let fc = track_cov * fill_edge;
                        if fc > 0.0 {
                            let t = (bar_bottom - fy) / bar_h;
                            let fr = 255.0;
                            let fg = 220.0 + 30.0 * t.clamp(0.0, 1.0);
                            let fb = 120.0 + 110.0 * t.clamp(0.0, 1.0);
                            blend_over(&mut r, &mut g, &mut b, &mut a, fr, fg, fb, 245.0 * fc);
                        }
                    }
                }

                // Sun icon (center circle + 8 rays)
                let dx = fx - sun_cx;
                let dy = fy - sun_cy;
                let dist = (dx * dx + dy * dy).sqrt();
                let core_cov = (sun_r + 0.5 - dist).clamp(0.0, 1.0);
                let mut sun_cov = core_cov;

                if dist > sun_r + 1.5 * s && dist < sun_r + 5.8 * s {
                    let angle = dy.atan2(dx);
                    let sector = (angle * 8.0 / std::f32::consts::TAU).round()
                        * (std::f32::consts::TAU / 8.0);
                    let da = (angle - sector).abs();
                    let perp = da * dist;
                    let ray_cov = (1.1 * s - perp).clamp(0.0, 1.0);
                    let radial = ((dist - (sun_r + 1.8 * s)) / (0.8 * s)).clamp(0.0, 1.0)
                        * (((sun_r + 5.4 * s) - dist) / (0.8 * s)).clamp(0.0, 1.0);
                    sun_cov = sun_cov.max(ray_cov * radial);
                }

                if sun_cov > 0.0 {
                    blend_over(&mut r, &mut g, &mut b, &mut a, 255.0, 230.0, 145.0, 245.0 * sun_cov);
                }

                // Store premultiplied BGRA
                let af = a.clamp(0.0, 255.0) / 255.0;
                let pr = (r.clamp(0.0, 255.0) * af).round() as u32;
                let pg = (g.clamp(0.0, 255.0) * af).round() as u32;
                let pb = (b.clamp(0.0, 255.0) * af).round() as u32;
                let pa = a.clamp(0.0, 255.0).round() as u32;
                pixels[py * w + px] = (pa << 24) | (pr << 16) | (pg << 8) | pb;
            }
        }

        // Render percentage text onto top area using GDI into a scratch DIB, then alpha-blend.
        let text = format!("{}", self.brightness);
        let text_h = (28.0 * s).round() as i32;
        let text_y = (12.0 * s).round() as usize;
        composite_text(&mut pixels, w, h, &text, text_y, w, text_h as usize, (15.0 * s).round() as i32);

        // Push to UpdateLayeredWindow
        unsafe {
            let screen_dc = GetDC(None);
            let mem_dc = CreateCompatibleDC(screen_dc);
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: self.width,
                    biHeight: -self.height, // top-down
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits: *mut c_void = std::ptr::null_mut();
            let hbm: HBITMAP = match CreateDIBSection(mem_dc, &bmi, DIB_RGB_COLORS, &mut bits, None, 0)
            {
                Ok(h) => h,
                Err(_) => {
                    let _ = DeleteDC(mem_dc);
                    let _ = ReleaseDC(None, screen_dc);
                    return;
                }
            };
            if !bits.is_null() {
                std::ptr::copy_nonoverlapping(pixels.as_ptr(), bits as *mut u32, w * h);
            }
            let old = SelectObject(mem_dc, hbm);
            let size = SIZE {
                cx: self.width,
                cy: self.height,
            };
            let pt_src = POINT { x: 0, y: 0 };
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: self.alpha,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            let _ = UpdateLayeredWindow(
                self.hwnd,
                screen_dc,
                None,
                Some(&size),
                mem_dc,
                Some(&pt_src),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            );
            SelectObject(mem_dc, old);
            let _ = DeleteObject(hbm);
            let _ = DeleteDC(mem_dc);
            let _ = ReleaseDC(None, screen_dc);
        }
    }
}

impl Drop for OsdWindow {
    fn drop(&mut self) {
        unsafe {
            let _ = KillTimer(self.hwnd, TIMER_OSD_FADE);
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

#[inline]
fn rounded_rect_sdf(px: f32, py: f32, half_w: f32, half_h: f32, r: f32) -> f32 {
    let qx = px.abs() - (half_w - r);
    let qy = py.abs() - (half_h - r);
    let ox = qx.max(0.0);
    let oy = qy.max(0.0);
    (ox * ox + oy * oy).sqrt() + qx.max(qy).min(0.0) - r
}

#[inline]
fn blend_over(
    dr: &mut f32,
    dg: &mut f32,
    db: &mut f32,
    da: &mut f32,
    sr: f32,
    sg: f32,
    sb: f32,
    sa: f32,
) {
    let s = (sa / 255.0).clamp(0.0, 1.0);
    let d = (*da / 255.0).clamp(0.0, 1.0);
    let out_a = s + d * (1.0 - s);
    if out_a <= 1e-5 {
        *dr = 0.0;
        *dg = 0.0;
        *db = 0.0;
        *da = 0.0;
        return;
    }
    *dr = (sr * s + *dr * d * (1.0 - s)) / out_a;
    *dg = (sg * s + *dg * d * (1.0 - s)) / out_a;
    *db = (sb * s + *db * d * (1.0 - s)) / out_a;
    *da = out_a * 255.0;
}

fn composite_text(
    dst: &mut [u32],
    dst_w: usize,
    dst_h: usize,
    text: &str,
    dst_y: usize,
    box_w: usize,
    box_h: usize,
    font_px: i32,
) {
    unsafe {
        let screen_dc = GetDC(None);
        let mem_dc = CreateCompatibleDC(screen_dc);
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: box_w as i32,
                biHeight: -(box_h as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut c_void = std::ptr::null_mut();
        let Ok(hbm) = CreateDIBSection(mem_dc, &bmi, DIB_RGB_COLORS, &mut bits, None, 0) else {
            let _ = DeleteDC(mem_dc);
            let _ = ReleaseDC(None, screen_dc);
            return;
        };
        let old_bm = SelectObject(mem_dc, hbm);

        let font: HFONT = CreateFontW(
            -font_px,
            0,
            0,
            0,
            FW_SEMIBOLD.0 as i32,
            0,
            0,
            0,
            0,
            0,
            0,
            CLEARTYPE_QUALITY.0 as u32,
            0,
            w!("Segoe UI"),
        );
        let old_font = SelectObject(mem_dc, font);
        SetBkColor(mem_dc, COLORREF(0x000000));
        SetTextColor(mem_dc, COLORREF(0xFFFFFF));

        let mut wide: Vec<u16> = text.encode_utf16().collect();
        let mut rect = RECT {
            left: 0,
            top: 0,
            right: box_w as i32,
            bottom: box_h as i32,
        };
        let _ = DrawTextW(
            mem_dc,
            &mut wide,
            &mut rect,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOCLIP,
        );

        if !bits.is_null() {
            let src = std::slice::from_raw_parts(bits as *const u32, box_w * box_h);
            for y in 0..box_h {
                let ty = dst_y + y;
                if ty >= dst_h {
                    break;
                }
                for x in 0..box_w {
                    if x >= dst_w {
                        break;
                    }
                    let px = src[y * box_w + x];
                    // Use average luminance from white-on-black text as alpha mask.
                    let sr = ((px >> 16) & 0xFF) as f32;
                    let sg = ((px >> 8) & 0xFF) as f32;
                    let sb = (px & 0xFF) as f32;
                    let lum = (sr + sg + sb) / 3.0;
                    if lum <= 1.0 {
                        continue;
                    }
                    let dst_px = dst[ty * dst_w + x];
                    let da_byte = ((dst_px >> 24) & 0xFF) as f32;
                    let (mut dr, mut dg, mut db) = if da_byte > 0.0 {
                        let inv = 255.0 / da_byte;
                        (
                            ((dst_px >> 16) & 0xFF) as f32 * inv,
                            ((dst_px >> 8) & 0xFF) as f32 * inv,
                            (dst_px & 0xFF) as f32 * inv,
                        )
                    } else {
                        (0.0, 0.0, 0.0)
                    };
                    let mut da = da_byte;
                    blend_over(&mut dr, &mut dg, &mut db, &mut da, 255.0, 255.0, 255.0, lum);
                    let af = da.clamp(0.0, 255.0) / 255.0;
                    let pr = (dr.clamp(0.0, 255.0) * af).round() as u32;
                    let pg = (dg.clamp(0.0, 255.0) * af).round() as u32;
                    let pb = (db.clamp(0.0, 255.0) * af).round() as u32;
                    let pa = da.clamp(0.0, 255.0).round() as u32;
                    dst[ty * dst_w + x] = (pa << 24) | (pr << 16) | (pg << 8) | pb;
                }
            }
        }

        SelectObject(mem_dc, old_font);
        let _ = DeleteObject(font);
        SelectObject(mem_dc, old_bm);
        let _ = DeleteObject(hbm);
        let _ = DeleteDC(mem_dc);
        let _ = ReleaseDC(None, screen_dc);
    }
}
