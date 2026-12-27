//! True click-through native Win32 Dynamic Island (`UpdateLayeredWindow` + `ULW_ALPHA` + `WS_EX_NOACTIVATE`).
//! Architecture informed by `Fuwni/dynamic-island-windows` (Atoll) & `exuupery/island`:
//! - Per-pixel alpha DIB: ZERO rectangular backdrop, ZERO black corners, ZERO titlebar line.
//! - Flush top-center notch (`y = 0`): never blocks browser tabs (transparent pixels pass clicks straight through).
//! - 60 FPS spring physics on a dedicated lightweight thread (sleeps when hidden/idle -> ~0% CPU).
//! - Auto-pops on track change, like, pause, or toast notification, then smoothly retracts.
//! - Hovering expands smoothly to interactive `Prev / Play-Pause / Next / Heart` controls without stealing focus.

use parking_lot::Mutex;
use rc_audio::AudioEngine;
use rc_ui_core::win_sys::{is_current_process_foreground, is_other_app_fullscreen};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

#[derive(Clone, Default)]
pub struct IslandState {
    pub enabled: bool,
    pub hide_in_fullscreen: bool,
    pub is_light: bool,
    pub is_playing: bool,
    pub is_liked: bool,
    pub track_id: u64,
    pub title: String,
    pub artist: String,
    pub position_secs: f64,
    pub duration_secs: f64,
    pub accent_rgb: [u8; 3],
    pub notif_seq: u64,
    pub notif_title: String,
    pub notif_sub: String,
    pub pending_open_main: bool,
    pub pending_toggle_like: bool,
    pub cover_rgba: Option<(u32, u32, Arc<Vec<u8>>)>,
}

pub type SharedIslandState = Arc<Mutex<IslandState>>;

static THREAD_STARTED: AtomicBool = AtomicBool::new(false);

pub fn ensure_island_thread(state: SharedIslandState, audio: Arc<AudioEngine>) {
    if THREAD_STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    #[cfg(target_os = "windows")]
    let _ = std::thread::Builder::new()
        .name("nimbus-island".into())
        .spawn(move || win32_island_loop(state, audio));
    #[cfg(not(target_os = "windows"))]
    let _ = (state, audio);
}

#[cfg(target_os = "windows")]
mod win_impl {
    use super::*;
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
    use windows_sys::Win32::Graphics::Gdi::{
        AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION,
        CLEARTYPE_QUALITY, CreateCompatibleDC, CreateDIBSection, CreateFontW, DIB_RGB_COLORS,
        DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, DeleteDC, DeleteObject,
        DrawTextW, FW_MEDIUM, FW_SEMIBOLD, GetDC, ReleaseDC, SelectObject, SetBkColor, SetBkMode,
        SetTextColor, TRANSPARENT,
    };
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DispatchMessageW, GetCursorPos, GetSystemMetrics,
        MSG, PM_REMOVE, PeekMessageW, RegisterClassW, SM_CXSCREEN, SW_HIDE, SW_SHOWNOACTIVATE,
        ShowWindow, TranslateMessage, ULW_ALPHA, UpdateLayeredWindow, WM_LBUTTONUP,
        WM_MOUSEACTIVATE, WM_NCHITTEST, WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE,
        WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
    };

    const MA_NOACTIVATE: isize = 3;
    const HTCLIENT: isize = 1;
    const HTTRANSPARENT: isize = -1;

    // Shared hit-test state for the single overlay HWND
    static CUR_STATE: parking_lot::Mutex<Option<(SharedIslandState, Arc<AudioEngine>)>> =
        parking_lot::Mutex::new(None);
    static CUR_GEOM: parking_lot::Mutex<IslandGeom> = parking_lot::Mutex::new(IslandGeom {
        win_x: 0,
        win_y: 0,
        pill_x: 0.0,
        pill_w: 196.0,
        pill_h: 30.0,
        expanded: false,
    });

    #[derive(Clone, Copy)]
    struct IslandGeom {
        win_x: i32,
        win_y: i32,
        pill_x: f32,
        pill_w: f32,
        pill_h: f32,
        expanded: bool,
    }

    fn to_wide(s: &str) -> Vec<u16> {
        OsStr::new(s).encode_wide().chain(Some(0)).collect()
    }

    fn is_inside_pill(screen_x: i32, screen_y: i32) -> bool {
        let g = *CUR_GEOM.lock();
        let lx = (screen_x - g.win_x) as f32 - g.pill_x;
        let ly = (screen_y - g.win_y) as f32;
        lx >= 0.0 && ly >= 0.0 && lx <= g.pill_w && ly <= g.pill_h
    }

    unsafe extern "system" fn wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        match msg {
            WM_MOUSEACTIVATE => MA_NOACTIVATE,
            WM_NCHITTEST => {
                let sx = (lparam & 0xFFFF) as i16 as i32;
                let sy = ((lparam >> 16) & 0xFFFF) as i16 as i32;
                if is_inside_pill(sx, sy) {
                    HTCLIENT
                } else {
                    HTTRANSPARENT
                }
            }
            WM_LBUTTONUP => {
                let lx = (lparam & 0xFFFF) as i16 as f32;
                let ly = ((lparam >> 16) & 0xFFFF) as i16 as f32;
                let g = *CUR_GEOM.lock();
                let rel_x = lx - g.pill_x;
                if let Some((ref st_arc, ref audio)) = *CUR_STATE.lock() {
                    if !g.expanded {
                        st_arc.lock().pending_open_main = true;
                    } else if ly >= 46.0 && ly <= g.pill_h {
                        // Bottom media control row hitboxes inside expanded 356x98 card
                        let cx = g.pill_w * 0.5;
                        if (rel_x - (cx - 66.0)).abs() <= 18.0 {
                            st_arc.lock().pending_toggle_like = true;
                        } else if (rel_x - (cx - 24.0)).abs() <= 18.0 {
                            audio.prev_track();
                        } else if (rel_x - (cx + 18.0)).abs() <= 20.0 {
                            audio.toggle_play_pause();
                        } else if (rel_x - (cx + 60.0)).abs() <= 18.0 {
                            audio.next_track();
                        } else {
                            st_arc.lock().pending_open_main = true;
                        }
                    } else {
                        st_arc.lock().pending_open_main = true;
                    }
                }
                0
            }
            _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
        }
    }

    #[inline]
    fn blend_px(dst: &mut [u8], sr: u8, sg: u8, sb: u8, sa: f32) {
        if sa <= 0.001 {
            return;
        }
        let inv = 1.0 - sa;
        // Premultiplied BGRA
        dst[0] = (sb as f32 * sa + dst[0] as f32 * inv).round().clamp(0.0, 255.0) as u8;
        dst[1] = (sg as f32 * sa + dst[1] as f32 * inv).round().clamp(0.0, 255.0) as u8;
        dst[2] = (sr as f32 * sa + dst[2] as f32 * inv).round().clamp(0.0, 255.0) as u8;
        dst[3] = (255.0 * sa + dst[3] as f32 * inv).round().clamp(0.0, 255.0) as u8;
    }

    /// Distance to a top-flush notch capsule (flat top edge, smoothly rounded bottom corners)
    /// when `top_flush == true`, or a full rounded pill otherwise.
    #[inline]
    fn sd_pill(px: f32, py: f32, w: f32, h: f32, r_top: f32, r_bot: f32) -> f32 {
        let r = if py < h * 0.5 { r_top } else { r_bot }.min(h * 0.5).min(w * 0.5);
        let qx = (px - w * 0.5).abs() - (w * 0.5 - r);
        let qy = (py - h * 0.5).abs() - (h * 0.5 - r);
        let ox = qx.max(0.0);
        let oy = qy.max(0.0);
        (ox * ox + oy * oy).sqrt() + qx.max(qy).min(0.0) - r
    }

    fn fill_rounded_rect(
        buf: &mut [u8],
        stride: usize,
        x0: f32,
        y0: f32,
        w: f32,
        h: f32,
        r_top: f32,
        r_bot: f32,
        rgb: [u8; 3],
        alpha: f32,
    ) {
        let max_y = buf.len() / (stride * 4);
        let ix0 = x0.floor().max(0.0) as usize;
        let iy0 = y0.floor().max(0.0) as usize;
        let ix1 = (x0 + w).ceil().min(stride as f32) as usize;
        let iy1 = (y0 + h).ceil().min(max_y as f32) as usize;
        for y in iy0..iy1 {
            for x in ix0..ix1 {
                let d = sd_pill(x as f32 + 0.5 - x0, y as f32 + 0.5 - y0, w, h, r_top, r_bot);
                let cov = (0.5 - d).clamp(0.0, 1.0) * alpha;
                if cov > 0.002 {
                    let i = (y * stride + x) * 4;
                    blend_px(&mut buf[i..i + 4], rgb[0], rgb[1], rgb[2], cov);
                }
            }
        }
    }

    fn stroke_pill_rim(
        buf: &mut [u8],
        stride: usize,
        x0: f32,
        w: f32,
        h: f32,
        r_top: f32,
        r_bot: f32,
        rgb: [u8; 3],
        alpha: f32,
    ) {
        let max_y = buf.len() / (stride * 4);
        let ix0 = x0.floor().max(0.0) as usize;
        let ix1 = (x0 + w).ceil().min(stride as f32) as usize;
        for y in 0..max_y.min(h.ceil() as usize) {
            for x in ix0..ix1 {
                let d = sd_pill(x as f32 + 0.5 - x0, y as f32 + 0.5, w, h, r_top, r_bot);
                if d >= -1.6 && d <= 0.5 {
                    let rim = (1.0 - (d + 0.55).abs() / 1.05).clamp(0.0, 1.0) * alpha;
                    if rim > 0.002 {
                        let i = (y * stride + x) * 4;
                        blend_px(&mut buf[i..i + 4], rgb[0], rgb[1], rgb[2], rim);
                    }
                }
            }
        }
    }

    fn draw_cover_art(
        buf: &mut [u8],
        stride: usize,
        dx: usize,
        dy: usize,
        size: usize,
        radius: f32,
        cover: &(u32, u32, Arc<Vec<u8>>),
    ) {
        let (cw, ch, ref rgba) = *cover;
        if cw == 0 || ch == 0 || rgba.len() < (cw * ch * 4) as usize {
            return;
        }
        let max_y = buf.len() / (stride * 4);
        let sf = size as f32;
        for ly in 0..size {
            let py = dy + ly;
            if py >= max_y {
                break;
            }
            for lx in 0..size {
                let px = dx + lx;
                if px >= stride {
                    break;
                }
                let d = sd_pill(lx as f32 + 0.5, ly as f32 + 0.5, sf, sf, radius, radius);
                let cov = (0.5 - d).clamp(0.0, 1.0);
                if cov <= 0.002 {
                    continue;
                }
                let sx = ((lx as u32 * cw) / size as u32).min(cw - 1);
                let sy = ((ly as u32 * ch) / size as u32).min(ch - 1);
                let si = ((sy * cw + sx) * 4) as usize;
                let di = (py * stride + px) * 4;
                blend_px(&mut buf[di..di + 4], rgba[si], rgba[si + 1], rgba[si + 2], cov);
            }
        }
    }

    fn draw_play_triangle(buf: &mut [u8], stride: usize, cx: f32, cy: f32, r: f32, rgb: [u8; 3]) {
        let max_y = buf.len() / (stride * 4);
        let ix0 = (cx - r).floor().max(0.0) as usize;
        let ix1 = (cx + r).ceil().min(stride as f32) as usize;
        let iy0 = (cy - r).floor().max(0.0) as usize;
        let iy1 = (cy + r).ceil().min(max_y as f32) as usize;
        for y in iy0..iy1 {
            for x in ix0..ix1 {
                let lx = (x as f32 + 0.5) - (cx - r * 0.45);
                let ly = ((y as f32 + 0.5) - cy).abs();
                let max_ly = (1.0 - lx / (r * 1.15)) * (r * 0.78);
                if lx >= 0.0 && lx <= r * 1.15 && ly <= max_ly {
                    let i = (y * stride + x) * 4;
                    blend_px(&mut buf[i..i + 4], rgb[0], rgb[1], rgb[2], 0.96);
                }
            }
        }
    }

    fn draw_prev_next(buf: &mut [u8], stride: usize, cx: f32, cy: f32, is_next: bool, rgb: [u8; 3]) {
        let dir = if is_next { 1.0 } else { -1.0 };
        fill_rounded_rect(
            buf,
            stride,
            cx + dir * 4.5 - 1.0,
            cy - 5.0,
            2.0,
            10.0,
            1.0,
            1.0,
            rgb,
            0.92,
        );
        let max_y = buf.len() / (stride * 4);
        for y in (cy - 6.0).max(0.0) as usize..(cy + 6.0).min(max_y as f32) as usize {
            for x in (cx - 7.0).max(0.0) as usize..(cx + 7.0).min(stride as f32) as usize {
                let lx = ((x as f32 + 0.5) - (cx - dir * 4.5)) * dir;
                let ly = ((y as f32 + 0.5) - cy).abs();
                if lx >= 0.0 && lx <= 7.5 && ly <= (1.0 - lx / 7.5) * 5.0 {
                    let i = (y * stride + x) * 4;
                    blend_px(&mut buf[i..i + 4], rgb[0], rgb[1], rgb[2], 0.92);
                }
            }
        }
    }

    fn draw_heart(buf: &mut [u8], stride: usize, cx: f32, cy: f32, r: f32, rgb: [u8; 3], filled: bool) {
        let max_y = buf.len() / (stride * 4);
        let ix0 = (cx - r * 1.4).floor().max(0.0) as usize;
        let ix1 = (cx + r * 1.4).ceil().min(stride as f32) as usize;
        let iy0 = (cy - r * 1.3).floor().max(0.0) as usize;
        let iy1 = (cy + r * 1.3).ceil().min(max_y as f32) as usize;
        for y in iy0..iy1 {
            for x in ix0..ix1 {
                let nx = (x as f32 + 0.5 - cx) / r;
                let ny = -((y as f32 + 0.5 - cy) / r) + 0.15;
                let a = nx * nx + ny * ny - 0.65;
                let f = a * a * a - nx * nx * ny * ny * ny;
                if filled {
                    if f <= 0.04 {
                        let i = (y * stride + x) * 4;
                        blend_px(&mut buf[i..i + 4], rgb[0], rgb[1], rgb[2], 0.95);
                    }
                } else if f <= 0.08 && f >= -0.14 {
                    let i = (y * stride + x) * 4;
                    blend_px(&mut buf[i..i + 4], rgb[0], rgb[1], rgb[2], 0.85);
                }
            }
        }
    }

    /// Blits crisp GDI text (white on black mask -> exact alpha coverage!) onto premultiplied BGRA buffer.
    unsafe fn draw_crisp_text(
        dst: &mut [u8],
        stride: usize,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        text: &str,
        font_px: i32,
        bold: bool,
        rgb: [u8; 3],
    ) {
        if w <= 4 || h <= 4 || text.is_empty() {
            return;
        }
        unsafe {
            let screen_dc = GetDC(std::ptr::null_mut());
            let mem_dc = CreateCompatibleDC(screen_dc);
            let mut bi: BITMAPINFO = std::mem::zeroed();
            bi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
            bi.bmiHeader.biWidth = w;
            bi.bmiHeader.biHeight = -h;
            bi.bmiHeader.biPlanes = 1;
            bi.bmiHeader.biBitCount = 32;
            bi.bmiHeader.biCompression = BI_RGB;
            let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
            let hbm = CreateDIBSection(mem_dc, &bi, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0);
            if !hbm.is_null() && !bits.is_null() {
                let old_bm = SelectObject(mem_dc, hbm);
                let slice = std::slice::from_raw_parts_mut(bits as *mut u8, (w * h * 4) as usize);
                slice.fill(0);
                let font_name = to_wide("Segoe UI");
                let hfont = CreateFontW(
                    -font_px,
                    0,
                    0,
                    0,
                    if bold { FW_SEMIBOLD as i32 } else { FW_MEDIUM as i32 },
                    0,
                    0,
                    0,
                    1,
                    0,
                    0,
                    CLEARTYPE_QUALITY as u32,
                    0,
                    font_name.as_ptr(),
                );
                let old_f = SelectObject(mem_dc, hfont);
                SetBkMode(mem_dc, TRANSPARENT as i32);
                SetBkColor(mem_dc, COLORREF::from(0u32));
                SetTextColor(mem_dc, 0x00FFFFFF);
                let mut rc = RECT {
                    left: 0,
                    top: 0,
                    right: w,
                    bottom: h,
                };
                let mut wtxt = to_wide(text);
                DrawTextW(
                    mem_dc,
                    wtxt.as_mut_ptr(),
                    (wtxt.len() - 1) as i32,
                    &mut rc,
                    DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
                );
                let max_dy = dst.len() / (stride * 4);
                for ly in 0..h as usize {
                    let dy = y as isize + ly as isize;
                    if dy < 0 || dy as usize >= max_dy {
                        continue;
                    }
                    for lx in 0..w as usize {
                        let dx = x as isize + lx as isize;
                        if dx < 0 || dx as usize >= stride {
                            continue;
                        }
                        let si = (ly * w as usize + lx) * 4;
                        let cov = (slice[si] as u32 + slice[si + 1] as u32 + slice[si + 2] as u32) as f32 / (3.0 * 255.0);
                        if cov > 0.02 {
                            let di = (dy as usize * stride + dx as usize) * 4;
                            blend_px(&mut dst[di..di + 4], rgb[0], rgb[1], rgb[2], cov);
                        }
                    }
                }
                SelectObject(mem_dc, old_f);
                DeleteObject(hfont);
                SelectObject(mem_dc, old_bm);
                DeleteObject(hbm);
            }
            DeleteDC(mem_dc);
            ReleaseDC(std::ptr::null_mut(), screen_dc);
        }
    }

    pub fn run(state: SharedIslandState, audio: Arc<AudioEngine>) {
        *CUR_STATE.lock() = Some((state.clone(), audio));
        unsafe {
            let hinst = GetModuleHandleW(std::ptr::null());
            let cls_name = to_wide("NimbusLayeredIsland");
            let wc = WNDCLASSW {
                lpfnWndProc: Some(wnd_proc),
                hInstance: hinst,
                lpszClassName: cls_name.as_ptr(),
                ..std::mem::zeroed()
            };
            RegisterClassW(&wc);

            let hwnd = CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                cls_name.as_ptr(),
                to_wide("NimbusIsland").as_ptr(),
                WS_POPUP,
                0,
                0,
                200,
                32,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                hinst,
                std::ptr::null(),
            );
            if hwnd.is_null() {
                return;
            }

            let screen_dc = GetDC(std::ptr::null_mut());
            let mem_dc = CreateCompatibleDC(screen_dc);
            let max_w: usize = 368;
            let max_h: usize = 104;
            let mut bi: BITMAPINFO = std::mem::zeroed();
            bi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
            bi.bmiHeader.biWidth = max_w as i32;
            bi.bmiHeader.biHeight = -(max_h as i32); // top-down
            bi.bmiHeader.biPlanes = 1;
            bi.bmiHeader.biBitCount = 32;
            bi.bmiHeader.biCompression = BI_RGB;
            let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
            let hbm = CreateDIBSection(mem_dc, &bi, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0);
            if hbm.is_null() || bits.is_null() {
                DeleteDC(mem_dc);
                ReleaseDC(std::ptr::null_mut(), screen_dc);
                return;
            }
            let old_bm = SelectObject(mem_dc, hbm);
            let buf = std::slice::from_raw_parts_mut(bits as *mut u8, max_w * max_h * 4);

            let mut cur_w = 196.0f32;
            let mut cur_h = 30.0f32;
            let mut last_tick = Instant::now();
            let mut last_track_id = 0u64;
            let mut last_notif_seq = 0u64;
            let mut popup_until: Option<Instant> = None;
            let mut visible = false;
            let t0 = Instant::now();

            loop {
                let mut msg: MSG = std::mem::zeroed();
                while PeekMessageW(&mut msg, hwnd, 0, 0, PM_REMOVE) != 0 {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }

                let st = state.lock().clone();
                let hide = !st.enabled
                    || is_current_process_foreground()
                    || (st.hide_in_fullscreen && is_other_app_fullscreen());

                if hide {
                    if visible {
                        ShowWindow(hwnd, SW_HIDE);
                        visible = false;
                    }
                    std::thread::sleep(Duration::from_millis(80));
                    last_tick = Instant::now();
                    continue;
                }

                if st.track_id != 0 && st.track_id != last_track_id {
                    last_track_id = st.track_id;
                    popup_until = Some(Instant::now() + Duration::from_secs(3));
                }
                if st.notif_seq != last_notif_seq {
                    last_notif_seq = st.notif_seq;
                    popup_until = Some(Instant::now() + Duration::from_secs(3));
                }
                let popup_active = popup_until.is_some_and(|u| Instant::now() < u);
                if !popup_active {
                    popup_until = None;
                }

                let mut pt: POINT = std::mem::zeroed();
                GetCursorPos(&mut pt);
                let screen_w = GetSystemMetrics(SM_CXSCREEN).max(640);
                let hovered = {
                    let g = *CUR_GEOM.lock();
                    let lx = (pt.x - g.win_x) as f32 - g.pill_x;
                    let ly = pt.y - g.win_y;
                    lx >= -8.0 && lx <= g.pill_w + 8.0 && ly >= 0 && ly <= g.pill_h as i32 + 8
                };

                let (tw, th) = if hovered {
                    (356.0f32, 98.0f32)
                } else if popup_active {
                    (320.0f32, 54.0f32)
                } else {
                    (196.0f32, 30.0f32)
                };

                let dt = last_tick.elapsed().as_secs_f32().clamp(0.001, 0.05);
                last_tick = Instant::now();
                let k = 1.0 - (-13.5 * dt).exp();
                cur_w += (tw - cur_w) * k;
                cur_h += (th - cur_h) * k;
                if (tw - cur_w).abs() < 0.4 {
                    cur_w = tw;
                }
                if (th - cur_h).abs() < 0.4 {
                    cur_h = th;
                }

                let pill_x = ((max_w as f32 - cur_w) * 0.5).max(0.0);
                let win_x = ((screen_w - max_w as i32) / 2).max(0);
                let win_y = 0i32;

                *CUR_GEOM.lock() = IslandGeom {
                    win_x,
                    win_y,
                    pill_x,
                    pill_w: cur_w,
                    pill_h: cur_h,
                    expanded: hovered || cur_h >= 78.0,
                };

                // Clear entire DIB to 100% transparent (alpha = 0 => zero browser-tab blocking!)
                buf.fill(0);

                // Flush top-edge notch capsule (sleek MacBook / exuupery silhouette)
                let (bg_rgb, rim_rgb, fg_pri, fg_sub, btn_rgb) = if st.is_light {
                    (
                        [246, 248, 253],
                        st.accent_rgb,
                        [16, 20, 30],
                        [88, 98, 120],
                        [224, 230, 242],
                    )
                } else {
                    (
                        [10, 11, 15],
                        st.accent_rgb,
                        [248, 250, 255],
                        [158, 168, 190],
                        [34, 38, 48],
                    )
                };
                let r_top = 0.0f32;
                let r_bot = (cur_h * 0.5).min(22.0);
                fill_rounded_rect(buf, max_w, pill_x, 0.0, cur_w, cur_h, r_top, r_bot, bg_rgb, 0.96);
                stroke_pill_rim(buf, max_w, pill_x, cur_w, cur_h, r_top, r_bot, rim_rgb, if hovered { 0.52 } else { 0.28 });

                let now_s = t0.elapsed().as_secs_f32();
                // Compact animated accent waveform bars
                let bar_count = 4usize;
                let eq_x0 = pill_x + cur_w - 28.0;
                let eq_cy = if cur_h >= 70.0 { 28.0 } else { cur_h * 0.5 };
                for i in 0..bar_count {
                    let ph = now_s * 7.2 + i as f32 * 1.1;
                    let bh = if st.is_playing {
                        5.0 + (ph.sin() * 0.5 + 0.5) * 9.0
                    } else {
                        3.5
                    };
                    fill_rounded_rect(
                        buf,
                        max_w,
                        eq_x0 + i as f32 * 4.5,
                        eq_cy - bh * 0.5,
                        2.5,
                        bh,
                        1.2,
                        1.2,
                        st.accent_rgb,
                        0.95,
                    );
                }

                // Cover art thumbnail
                let cov_sz = if cur_h >= 76.0 { 42 } else if cur_h >= 46.0 { 32 } else { 18 };
                let cov_x = pill_x.round() as usize + 12;
                let cov_y = if cur_h >= 76.0 { 10 } else { ((cur_h as usize).saturating_sub(cov_sz)) / 2 };
                if let Some(ref cov) = st.cover_rgba {
                    draw_cover_art(buf, max_w, cov_x, cov_y, cov_sz, if cov_sz >= 32 { 8.0 } else { 9.0 }, cov);
                } else {
                    fill_rounded_rect(buf, max_w, cov_x as f32, cov_y as f32, cov_sz as f32, cov_sz as f32, 8.0, 8.0, st.accent_rgb, 0.35);
                }

                let title_disp = if popup_active && !st.notif_title.is_empty() && !hovered {
                    &st.notif_title
                } else if st.title.is_empty() {
                    "Nimbus"
                } else {
                    &st.title
                };
                let sub_disp = if popup_active && !st.notif_sub.is_empty() && !hovered {
                    &st.notif_sub
                } else if st.artist.is_empty() {
                    "Ожидание трека"
                } else {
                    &st.artist
                };

                let text_x = (cov_x + cov_sz + 10) as i32;
                let text_w = ((pill_x + cur_w) as i32 - text_x - 36).max(20);
                if cur_h >= 76.0 {
                    draw_crisp_text(buf, max_w, text_x, 10, text_w, 20, title_disp, 14, true, fg_pri);
                    draw_crisp_text(buf, max_w, text_x, 29, text_w, 16, sub_disp, 12, false, fg_sub);

                    // Thin progress track
                    let prog = if st.duration_secs > 0.1 {
                        (st.position_secs / st.duration_secs).clamp(0.0, 1.0) as f32
                    } else {
                        0.0
                    };
                    let pw = cur_w - 28.0;
                    fill_rounded_rect(buf, max_w, pill_x + 14.0, 56.0, pw, 3.0, 1.5, 1.5, btn_rgb, 0.9);
                    if prog > 0.01 {
                        fill_rounded_rect(buf, max_w, pill_x + 14.0, 56.0, (pw * prog).max(3.0), 3.0, 1.5, 1.5, st.accent_rgb, 0.95);
                    }

                    // Interactive media buttons (Heart, Prev, Play/Pause, Next)
                    let cx = pill_x + cur_w * 0.5;
                    let by = 78.0;
                    draw_heart(
                        buf,
                        max_w,
                        cx - 66.0,
                        by,
                        5.2,
                        if st.is_liked { [255, 55, 95] } else { fg_sub },
                        st.is_liked,
                    );
                    draw_prev_next(buf, max_w, cx - 24.0, by, false, fg_pri);
                    fill_rounded_rect(buf, max_w, cx + 3.0, by - 14.0, 28.0, 28.0, 14.0, 14.0, fg_pri, 0.96);
                    if st.is_playing {
                        fill_rounded_rect(buf, max_w, cx + 12.5, by - 5.5, 3.4, 11.0, 1.2, 1.2, bg_rgb, 0.98);
                        fill_rounded_rect(buf, max_w, cx + 18.2, by - 5.5, 3.4, 11.0, 1.2, 1.2, bg_rgb, 0.98);
                    } else {
                        draw_play_triangle(buf, max_w, cx + 17.5, by, 6.5, bg_rgb);
                    }
                    draw_prev_next(buf, max_w, cx + 60.0, by, true, fg_pri);
                } else if cur_h >= 44.0 {
                    draw_crisp_text(buf, max_w, text_x, 9, text_w, 18, title_disp, 13, true, fg_pri);
                    draw_crisp_text(buf, max_w, text_x, 26, text_w, 16, sub_disp, 11, false, fg_sub);
                } else {
                    draw_crisp_text(buf, max_w, text_x, 4, text_w, 22, title_disp, 12, true, fg_pri);
                }

                let dst_pt = POINT { x: win_x, y: win_y };
                let dst_sz = SIZE { cx: max_w as i32, cy: max_h as i32 };
                let src_pt = POINT { x: 0, y: 0 };
                let blend = BLENDFUNCTION {
                    BlendOp: AC_SRC_OVER as u8,
                    BlendFlags: 0,
                    SourceConstantAlpha: 255,
                    AlphaFormat: AC_SRC_ALPHA as u8,
                };
                UpdateLayeredWindow(
                    hwnd,
                    screen_dc,
                    &dst_pt,
                    &dst_sz,
                    mem_dc,
                    &src_pt,
                    0,
                    &blend,
                    ULW_ALPHA,
                );
                if !visible {
                    ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                    visible = true;
                }

                let animating = (tw - cur_w).abs() > 0.4 || (th - cur_h).abs() > 0.4;
                if animating || hovered || st.is_playing || popup_active {
                    std::thread::sleep(Duration::from_millis(16)); // silky 60 FPS!
                } else {
                    std::thread::sleep(Duration::from_millis(65)); // ultra-light idle
                }
            }

            #[allow(unreachable_code)]
            {
                SelectObject(mem_dc, old_bm);
                DeleteObject(hbm);
                DeleteDC(mem_dc);
                ReleaseDC(std::ptr::null_mut(), screen_dc);
            }
        }
    }
}

#[cfg(target_os = "windows")]
fn win32_island_loop(state: SharedIslandState, audio: Arc<AudioEngine>) {
    win_impl::run(state, audio);
}
