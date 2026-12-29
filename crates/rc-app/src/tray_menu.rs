#[cfg(target_os = "windows")]
mod win_imp {
use parking_lot::Mutex;
use rc_ui_core::theme::adaptive_tint_rgb;
use rc_ui_core::{TrayCommand, TrayMenuSnapshot, UiWakeSlot, wake_ui};
use std::ffi::c_void;
use std::sync::{OnceLock, mpsc::Sender};

// Reuse the single embedded Golos Text font bytes from rc-gpui when enabled (no duplicate ~257 KB).
#[cfg(feature = "gpui-ui")]
const GOLOS_REGULAR_TTF: &[u8] = rc_gpui::assets::GOLOS_REGULAR;
#[cfg(feature = "gpui-ui")]
const GOLOS_MEDIUM_TTF: &[u8] = rc_gpui::assets::GOLOS_MEDIUM;
#[cfg(feature = "gpui-ui")]
const GOLOS_SEMIBOLD_TTF: &[u8] = rc_gpui::assets::GOLOS_SEMIBOLD;
#[cfg(feature = "gpui-ui")]
const GOLOS_BOLD_TTF: &[u8] = rc_gpui::assets::GOLOS_BOLD;
#[cfg(not(feature = "gpui-ui"))]
const GOLOS_REGULAR_TTF: &[u8] = include_bytes!("../assets/fonts/GolosText-Regular.ttf");
#[cfg(not(feature = "gpui-ui"))]
const GOLOS_MEDIUM_TTF: &[u8] = include_bytes!("../assets/fonts/GolosText-Medium.ttf");
#[cfg(not(feature = "gpui-ui"))]
const GOLOS_SEMIBOLD_TTF: &[u8] = include_bytes!("../assets/fonts/GolosText-SemiBold.ttf");
#[cfg(not(feature = "gpui-ui"))]
const GOLOS_BOLD_TTF: &[u8] = include_bytes!("../assets/fonts/GolosText-Bold.ttf");

static GOLOS_LOADED: OnceLock<bool> = OnceLock::new();

#[derive(Clone, Copy, PartialEq, Eq)]
enum ItemKind {
    Prev,
    PlayPause,
    Next,
    Like,
    Open,
    Quit,
}

#[derive(Clone)]
struct MenuItem {
    kind: ItemKind,
    cmd: TrayCommand,
    rect: [i32; 4],
    label: String,
    is_danger: bool,
}

struct PopupState {
    scale: f32,
    win_w: i32,
    win_h: i32,
    target_wx: i32,
    target_wy: i32,
    pad_shadow: i32,
    card_rect: [i32; 4],
    header_rect: [i32; 4],
    cover_rect: [i32; 4],
    title_rect: [i32; 4],
    artist_rect: [i32; 4],
    time_rect: [i32; 4],
    rail_rect: [i32; 4],
    sep_ys: Vec<i32>,
    items: Vec<MenuItem>,
    hover_t: Vec<f32>,
    snapshot: TrayMenuSnapshot,
    live_snapshot: std::sync::Arc<Mutex<TrayMenuSnapshot>>,
    hovered: Option<usize>,
    chosen: Option<TrayCommand>,
    closed: bool,
    opened_at: Option<std::time::Instant>,
    last_tick: std::time::Instant,
    anim_phase: f32,
    last_eq_tick: std::time::Instant,
    slide_done: bool,
    pixels: Option<std::sync::Arc<[u8]>>,
}

static POPUP_STATE: Mutex<Option<PopupState>> = Mutex::new(None);

/// Enables Windows 10 (1809+) / 11 dark mode for system menus via uxtheme.dll ordinals 135 & 136 (cached once).
pub fn enable_win_dark_menus() {
    static APPLIED: OnceLock<()> = OnceLock::new();
    APPLIED.get_or_init(|| {
        use windows_sys::Win32::Foundation::FreeLibrary;
        use windows_sys::Win32::System::LibraryLoader::{
            GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
        };
        #[repr(C)]
        struct RtlOsVersionInfoW {
            dw_os_version_info_size: u32,
            dw_major_version: u32,
            dw_minor_version: u32,
            dw_build_number: u32,
            dw_platform_id: u32,
            sz_csd_version: [u16; 128],
        }
        unsafe {
            let ntdll: Vec<u16> = "ntdll.dll\0".encode_utf16().collect();
            let h_nt = LoadLibraryExW(
                ntdll.as_ptr(),
                std::ptr::null_mut(),
                LOAD_LIBRARY_SEARCH_SYSTEM32,
            );
            let mut build = 0u32;
            if !h_nt.is_null() {
                if let Some(f) = GetProcAddress(h_nt, c"RtlGetVersion".as_ptr().cast()) {
                    let rtl_get: unsafe extern "system" fn(*mut RtlOsVersionInfoW) -> i32 =
                        std::mem::transmute(f);
                    let mut info: RtlOsVersionInfoW = std::mem::zeroed();
                    info.dw_os_version_info_size = std::mem::size_of::<RtlOsVersionInfoW>() as u32;
                    if rtl_get(&mut info) == 0 && info.dw_major_version >= 10 {
                        build = info.dw_build_number;
                    }
                }
                let _ = FreeLibrary(h_nt);
            }
            if build < 17763 {
                return;
            }
            let dll: Vec<u16> = "uxtheme.dll\0".encode_utf16().collect();
            let hmod = LoadLibraryExW(
                dll.as_ptr(),
                std::ptr::null_mut(),
                LOAD_LIBRARY_SEARCH_SYSTEM32,
            );
            if hmod.is_null() {
                return;
            }
            if let Some(f) = GetProcAddress(hmod, 135usize as *const u8) {
                let set_mode: unsafe extern "system" fn(i32) -> i32 = std::mem::transmute(f);
                let mode = if build >= 18362 { 2 } else { 1 };
                let _ = set_mode(mode);
            }
            if let Some(f) = GetProcAddress(hmod, 136usize as *const u8) {
                let flush: unsafe extern "system" fn() = std::mem::transmute(f);
                flush();
            }
            let _ = FreeLibrary(hmod);
        }
    });
}

fn ensure_golos_loaded() -> bool {
    *GOLOS_LOADED.get_or_init(|| {
        #[link(name = "gdi32")]
        unsafe extern "system" {
            fn AddFontMemResourceEx(
                pfileview: *const c_void,
                cjsize: u32,
                pvresrved: *mut c_void,
                pnumfonts: *mut u32,
            ) -> *mut c_void;
        }
        unsafe {
            let mut ok = true;
            for bytes in [
                GOLOS_REGULAR_TTF,
                GOLOS_MEDIUM_TTF,
                GOLOS_SEMIBOLD_TTF,
                GOLOS_BOLD_TTF,
            ] {
                let mut count = 0u32;
                let h = AddFontMemResourceEx(
                    bytes.as_ptr().cast(),
                    bytes.len() as u32,
                    std::ptr::null_mut(),
                    &mut count,
                );
                if h.is_null() {
                    ok = false;
                }
            }
            ok
        }
    })
}

fn format_time(secs: f64) -> String {
    let total = secs.max(0.0).round() as u64;
    format!("{}:{:02}", total / 60, total % 60)
}

fn hit_item(items: &[MenuItem], lparam: isize) -> Option<usize> {
    let x = lparam as i16 as i32;
    let y = (lparam >> 16) as i16 as i32;
    items
        .iter()
        .position(|it| x >= it.rect[0] && x < it.rect[2] && y >= it.rect[1] && y < it.rect[3])
}

/// Shows a bespoke cover-reactive Liquid Glass Nimbus tray popup using embedded `Golos Text`
/// typography, live rounded album cover, sleek progress rail, Floating Stage Deck transport row,
/// smooth hover interpolation, and layered soft drop shadow.
pub fn show_dark_tray_menu(
    tx: &Sender<TrayCommand>,
    wake_slot: &UiWakeSlot,
    live_snapshot: std::sync::Arc<Mutex<TrayMenuSnapshot>>,
) {
    let snapshot = live_snapshot.lock().clone();
    use windows_sys::Win32::Foundation::{HWND, POINT};
    use windows_sys::Win32::Graphics::Gdi::{
        GetDC, GetDeviceCaps, GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO,
        MonitorFromPoint, ReleaseDC,
    };
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, DispatchMessageW, GetCursorPos, GetMessageW,
        GetSystemMetrics, IDC_ARROW, LoadCursorW, MSG, RegisterClassW, SM_CXSCREEN, SM_CYSCREEN,
        SW_SHOW, SetForegroundWindow, ShowWindow, TranslateMessage, WNDCLASSW, WS_EX_LAYERED,
        WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
    };

    let _ = ensure_golos_loaded();

    unsafe {
        let mut pt = POINT { x: 0, y: 0 };
        let _ = GetCursorPos(&mut pt);
        let handle = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
        let dpi = monitor_dpi(handle).unwrap_or_else(|| {
            let screen_dc = GetDC(std::ptr::null_mut());
            let dpi = GetDeviceCaps(screen_dc, 90).max(96) as u32;
            let _ = ReleaseDC(std::ptr::null_mut(), screen_dc);
            dpi
        }) as f32;
        let scale = dpi / 96.0;
        let px = |v: f32| (v * scale).round() as i32;

        let pad_shadow = px(14.0);
        let card_w = px(316.0);
        let inner_pad = px(14.0);
        let cx0 = pad_shadow;
        let cx1 = cx0 + card_w;

        let mut y = pad_shadow + px(13.0);

        // Header: Nimbus logo + wordmark + live state badge
        let header_h = px(26.0);
        let header_rect = [cx0 + inner_pad, y, cx1 - inner_pad, y + header_h];
        y += header_h + px(11.0);

        // Now Playing hero strip: 50×50 rounded cover + title/artist/timestamp
        let cover_sz = px(50.0);
        let cover_rect = [cx0 + inner_pad, y, cx0 + inner_pad + cover_sz, y + cover_sz];
        let meta_x0 = cover_rect[2] + px(12.0);
        let meta_x1 = cx1 - inner_pad;
        let title_rect = [meta_x0, y + px(2.0), meta_x1, y + px(22.0)];
        let artist_rect = [meta_x0, y + px(21.0), meta_x1, y + px(37.0)];
        let time_rect = [meta_x0, y + px(36.0), meta_x1, y + px(50.0)];
        y += cover_sz + px(11.0);

        // Sleek 3px progress rail directly beneath Now Playing strip
        let rail_h = px(3.0);
        let rail_rect = [cx0 + inner_pad, y, cx1 - inner_pad, y + rail_h];
        y += rail_h + px(13.0);

        // Floating Stage Deck transport row: [Prev] [PLAY/PAUSE] [Next] [Like]
        let trans_h = px(38.0);
        let gap = px(7.0);
        let tx0 = cx0 + inner_pad;
        let avail = card_w - 2 * inner_pad - 3 * gap;
        let side_w = (avail * 22) / 100;
        let like_w = (avail * 22) / 100;
        let play_w = avail - 2 * side_w - like_w;

        let ru = snapshot.is_russian;
        let mut items = Vec::with_capacity(6);
        items.push(MenuItem {
            kind: ItemKind::Prev,
            cmd: TrayCommand::PrevTrack,
            rect: [tx0, y, tx0 + side_w, y + trans_h],
            label: String::new(),
            is_danger: false,
        });
        items.push(MenuItem {
            kind: ItemKind::PlayPause,
            cmd: TrayCommand::TogglePlayPause,
            rect: [tx0 + side_w + gap, y, tx0 + side_w + gap + play_w, y + trans_h],
            label: String::new(),
            is_danger: false,
        });
        items.push(MenuItem {
            kind: ItemKind::Next,
            cmd: TrayCommand::NextTrack,
            rect: [
                tx0 + side_w + gap + play_w + gap,
                y,
                tx0 + side_w + gap + play_w + gap + side_w,
                y + trans_h,
            ],
            label: String::new(),
            is_danger: false,
        });
        items.push(MenuItem {
            kind: ItemKind::Like,
            cmd: TrayCommand::LikeCurrentTrack,
            rect: [cx1 - inner_pad - like_w, y, cx1 - inner_pad, y + trans_h],
            label: String::new(),
            is_danger: false,
        });
        y += trans_h + px(13.0);

        let sep_ys = vec![y];
        y += px(8.0);

        // Clean compact action rows: Open Nimbus + Quit
        let row_h = px(34.0);
        let row_gap = px(3.0);
        let row_x0 = cx0 + px(9.0);
        let row_x1 = cx1 - px(9.0);

        items.push(MenuItem {
            kind: ItemKind::Open,
            cmd: TrayCommand::ShowWindow,
            rect: [row_x0, y, row_x1, y + row_h],
            label: if ru {
                "Открыть Nimbus"
            } else {
                "Open Nimbus"
            }
            .to_string(),
            is_danger: false,
        });
        y += row_h + row_gap;

        items.push(MenuItem {
            kind: ItemKind::Quit,
            cmd: TrayCommand::Quit,
            rect: [row_x0, y, row_x1, y + row_h],
            label: if ru { "Выход" } else { "Quit" }.to_string(),
            is_danger: true,
        });
        y += row_h + px(11.0);

        let card_rect = [cx0, pad_shadow, cx1, y];
        let win_w = card_w + 2 * pad_shadow;
        let win_h = y + pad_shadow;

        let mut monitor: MONITORINFO = std::mem::zeroed();
        monitor.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        let work = if !handle.is_null() && GetMonitorInfoW(handle, &mut monitor) != 0 {
            monitor.rcWork
        } else {
            windows_sys::Win32::Foundation::RECT {
                left: 0,
                top: 0,
                right: GetSystemMetrics(SM_CXSCREEN),
                bottom: GetSystemMetrics(SM_CYSCREEN),
            }
        };
        let margin = px(10.0);
        let card_h = card_rect[3] - card_rect[1];
        let min_x = work.left + margin - pad_shadow;
        let max_x = (work.right - card_w - margin - pad_shadow).max(min_x);
        let min_y = work.top + margin - pad_shadow;
        let max_y = (work.bottom - card_h - margin - pad_shadow).max(min_y);
        let wx = (pt.x - card_w / 2 - pad_shadow).clamp(min_x, max_x);
        let above = pt.y - card_h - margin - pad_shadow;
        let wy = (if above >= min_y {
            above
        } else {
            pt.y + margin - pad_shadow
        })
        .clamp(min_y, max_y);

        let hover_t = vec![0.0_f32; items.len()];
        let now_open = std::time::Instant::now();
        let slide_off = px(10.0);
        *POPUP_STATE.lock() = Some(PopupState {
            scale,
            win_w,
            win_h,
            target_wx: wx,
            target_wy: wy,
            pad_shadow,
            card_rect,
            header_rect,
            cover_rect,
            title_rect,
            artist_rect,
            time_rect,
            rail_rect,
            sep_ys,
            items,
            hover_t,
            snapshot,
            live_snapshot,
            hovered: None,
            chosen: None,
            closed: false,
            opened_at: Some(now_open),
            last_tick: now_open,
            anim_phase: 0.0,
            last_eq_tick: now_open,
            slide_done: false,
            pixels: None,
        });

        let hinst = GetModuleHandleW(std::ptr::null());
        let cls_name: Vec<u16> = "NimbusLiquidGlassTrayV4\0".encode_utf16().collect();
        let wc = WNDCLASSW {
            style: 0,
            lpfnWndProc: Some(tray_popup_wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinst,
            hIcon: std::ptr::null_mut(),
            hCursor: LoadCursorW(std::ptr::null_mut(), IDC_ARROW),
            hbrBackground: std::ptr::null_mut(),
            lpszMenuName: std::ptr::null(),
            lpszClassName: cls_name.as_ptr(),
        };
        let _ = RegisterClassW(&wc);

        let hwnd: HWND = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_LAYERED,
            cls_name.as_ptr(),
            cls_name.as_ptr(),
            WS_POPUP,
            wx,
            wy + slide_off,
            win_w,
            win_h,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            hinst,
            std::ptr::null(),
        );
        if hwnd.is_null() {
            *POPUP_STATE.lock() = None;
            return;
        }

        render_and_present_layered(hwnd);
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
        windows_sys::Win32::UI::WindowsAndMessaging::SetTimer(hwnd, 1, 14, None);

        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        windows_sys::Win32::UI::WindowsAndMessaging::KillTimer(hwnd, 1);
        let _ = DestroyWindow(hwnd);
        let chosen = POPUP_STATE.lock().take().and_then(|s| s.chosen);
        if let Some(cmd) = chosen {
            let _ = tx.send(cmd);
            wake_ui(wake_slot);
        }
    }
}

unsafe extern "system" fn tray_popup_wnd_proc(
    hwnd: windows_sys::Win32::Foundation::HWND,
    msg: u32,
    wparam: windows_sys::Win32::Foundation::WPARAM,
    lparam: windows_sys::Win32::Foundation::LPARAM,
) -> windows_sys::Win32::Foundation::LRESULT {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        DefWindowProcW, PostQuitMessage, WM_ACTIVATE, WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONUP,
        WM_MOUSEMOVE, WM_RBUTTONUP,
    };

    const WA_INACTIVE: usize = 0;
    const VK_ESCAPE: usize = 0x1B;
    const WM_CLOSE: u32 = 0x0010;
    const WM_DESTROY: u32 = 0x0002;
    const WM_MOUSELEAVE: u32 = 0x02A3;

    unsafe {
        match msg {
            WM_CLOSE | WM_DESTROY => {
                if let Some(ref mut st) = *POPUP_STATE.lock()
                    && !st.closed
                {
                    st.closed = true;
                    PostQuitMessage(0);
                }
                0
            }
            0x0113 if wparam == 1 => {
                // Smooth open fade + slide-up, live equalizer pulse, live track progress & hover lerp.
                let mut need_repaint = false;
                let mut just_alpha: Option<(i32, i32, std::sync::Arc<[u8]>, u8)> = None;
                let mut move_pos: Option<(i32, i32)> = None;
                {
                    if let Some(ref mut st) = *POPUP_STATE.lock() {
                        let now = std::time::Instant::now();
                        let dt = now.duration_since(st.last_tick).as_secs_f32().clamp(0.001, 0.05);
                        st.last_tick = now;

                        let k = 1.0 - (-dt / 0.042).exp();
                        for (i, t) in st.hover_t.iter_mut().enumerate() {
                            let target = if st.hovered == Some(i) { 1.0 } else { 0.0 };
                            if (*t - target).abs() > 0.004 {
                                *t += (target - *t) * k;
                                if (*t - target).abs() <= 0.008 {
                                    *t = target;
                                }
                                need_repaint = true;
                            }
                        }

                        // Sync live playback snapshot (progress, timer, track changes, play/pause, like).
                        let latest = st.live_snapshot.lock().clone();
                        let meta_changed = latest.is_playing != st.snapshot.is_playing
                            || latest.is_liked != st.snapshot.is_liked
                            || latest.track_title != st.snapshot.track_title
                            || latest.track_artist != st.snapshot.track_artist
                            || (latest.position_secs.floor() as i64)
                                != (st.snapshot.position_secs.floor() as i64)
                            || (latest.progress - st.snapshot.progress).abs() > 0.006;
                        if meta_changed {
                            st.snapshot = latest;
                            need_repaint = true;
                        }

                        // Subtle animated 3-bar equalizer pulse (~30 fps while playing).
                        if st.snapshot.is_playing {
                            st.anim_phase += dt * 4.8;
                            if now.duration_since(st.last_eq_tick).as_millis() >= 33 {
                                st.last_eq_tick = now;
                                need_repaint = true;
                            }
                        }

                        if let Some(opened_at) = st.opened_at {
                            let elapsed = opened_at.elapsed().as_secs_f32();
                            let t_slide = (elapsed / 0.18).clamp(0.0, 1.0);
                            let ease_s = 1.0 - (1.0 - t_slide).powi(3);
                            if !st.slide_done {
                                let dy = ((1.0 - ease_s) * 10.0 * st.scale).round() as i32;
                                move_pos = Some((st.target_wx, st.target_wy + dy));
                                if t_slide >= 1.0 {
                                    st.slide_done = true;
                                }
                            }
                            let alpha = tray_alpha(st.opened_at);
                            if alpha == 255 && st.slide_done {
                                st.opened_at = None;
                            }
                            if !need_repaint && let Some(ref px) = st.pixels {
                                just_alpha = Some((st.win_w, st.win_h, px.clone(), alpha));
                            }
                        }
                    }
                }
                if let Some((nx, ny)) = move_pos {
                    use windows_sys::Win32::UI::WindowsAndMessaging::{
                        SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER, SetWindowPos,
                    };
                    let _ = SetWindowPos(
                        hwnd,
                        std::ptr::null_mut(),
                        nx,
                        ny,
                        0,
                        0,
                        SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                }
                if need_repaint {
                    render_and_present_layered(hwnd);
                } else if let Some((w, h, pixels, alpha)) = just_alpha {
                    present_layered(hwnd, w, h, &pixels, alpha);
                }
                0
            }
            WM_ERASEBKGND => 1,
            WM_ACTIVATE => {
                if (wparam & 0xFFFF) == WA_INACTIVE
                    && let Some(ref mut st) = *POPUP_STATE.lock()
                    && !st.closed
                {
                    st.closed = true;
                    PostQuitMessage(0);
                }
                0
            }
            WM_KEYDOWN => {
                let mut repaint = false;
                if let Some(ref mut st) = *POPUP_STATE.lock()
                    && !st.closed
                {
                    let total = st.items.len();
                    match wparam {
                        VK_ESCAPE => st.closed = true,
                        0x0D => {
                            if let Some(i) = st.hovered {
                                st.chosen = Some(st.items[i].cmd);
                                st.closed = true;
                            }
                        }
                        0x25..=0x28 if total > 0 => {
                            let next = match (st.hovered, wparam) {
                                (Some(i), 0x25 | 0x26) => (i + total - 1) % total,
                                (Some(i), _) => (i + 1) % total,
                                (None, 0x25 | 0x26) => total - 1,
                                _ => 0,
                            };
                            st.hovered = Some(next);
                            repaint = true;
                        }
                        _ => {}
                    }
                    if st.closed {
                        PostQuitMessage(0);
                    }
                }
                if repaint {
                    render_and_present_layered(hwnd);
                }
                0
            }
            WM_MOUSEMOVE => {
                use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
                    TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent,
                };
                let mut event = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                TrackMouseEvent(&mut event);
                if let Some(ref mut st) = *POPUP_STATE.lock() {
                    st.hovered = hit_item(&st.items, lparam);
                }
                0
            }
            WM_MOUSELEAVE => {
                if let Some(ref mut st) = *POPUP_STATE.lock() {
                    st.hovered = None;
                }
                0
            }
            WM_LBUTTONUP | WM_RBUTTONUP => {
                if let Some(ref mut st) = *POPUP_STATE.lock()
                    && !st.closed
                {
                    st.chosen = hit_item(&st.items, lparam).map(|i| st.items[i].cmd);
                    st.closed = true;
                    PostQuitMessage(0);
                }
                0
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }
}

#[repr(C)]
struct BlendFunction {
    blend_op: u8,
    blend_flags: u8,
    source_constant_alpha: u8,
    alpha_format: u8,
}

#[repr(C)]
struct BitmapInfoHeader {
    bi_size: u32,
    bi_width: i32,
    bi_height: i32,
    bi_planes: u16,
    bi_bit_count: u16,
    bi_compression: u32,
    bi_size_image: u32,
    bi_xpels_per_meter: i32,
    bi_ypels_per_meter: i32,
    bi_clr_used: u32,
    bi_clr_important: u32,
}

#[repr(C)]
struct BitmapInfo {
    header: BitmapInfoHeader,
    colors: [u32; 1],
}

#[repr(C)]
struct WinSize {
    cx: i32,
    cy: i32,
}

#[inline]
fn lerp_u8(a: u8, b: u8, t: f32) -> u8 {
    (a as f32 + (b as f32 - a as f32) * t.clamp(0.0, 1.0))
        .round()
        .clamp(0.0, 255.0) as u8
}

#[inline]
fn lerp_rgba4(a: [u8; 4], b: [u8; 4], t: f32) -> [u8; 4] {
    [
        lerp_u8(a[0], b[0], t),
        lerp_u8(a[1], b[1], t),
        lerp_u8(a[2], b[2], t),
        lerp_u8(a[3], b[3], t),
    ]
}

struct Canvas {
    w: usize,
    h: usize,
    /// Premultiplied BGRA pixels
    data: Vec<u8>,
}

impl Canvas {
    fn new(w: usize, h: usize) -> Self {
        Self {
            w,
            h,
            data: vec![0u8; w * h * 4],
        }
    }

    #[inline]
    fn blend_px(&mut self, x: i32, y: i32, r: u8, g: u8, b: u8, a: f32) {
        if x < 0 || y < 0 {
            return;
        }
        let (ux, uy) = (x as usize, y as usize);
        if ux >= self.w || uy >= self.h || a <= 0.001 {
            return;
        }
        let sa = a.clamp(0.0, 1.0);
        let inv = 1.0 - sa;
        let idx = (uy * self.w + ux) * 4;
        let dst_b = self.data[idx] as f32;
        let dst_g = self.data[idx + 1] as f32;
        let dst_r = self.data[idx + 2] as f32;
        let dst_a = self.data[idx + 3] as f32;

        self.data[idx] = (b as f32 * sa + dst_b * inv).round().clamp(0.0, 255.0) as u8;
        self.data[idx + 1] = (g as f32 * sa + dst_g * inv).round().clamp(0.0, 255.0) as u8;
        self.data[idx + 2] = (r as f32 * sa + dst_r * inv).round().clamp(0.0, 255.0) as u8;
        self.data[idx + 3] = (255.0 * sa + dst_a * inv).round().clamp(0.0, 255.0) as u8;
    }

    fn fill_round_rect_grad(
        &mut self,
        rect: [i32; 4],
        radius: f32,
        top_rgba: [u8; 4],
        bot_rgba: [u8; 4],
    ) {
        let [l, t, r, b] = rect;
        if r <= l || b <= t {
            return;
        }
        let cx = (l + r) as f32 * 0.5;
        let cy = (t + b) as f32 * 0.5;
        let hw = (r - l) as f32 * 0.5;
        let hh = (b - t) as f32 * 0.5;
        let rad = radius.min(hw).min(hh).max(0.5);
        let span_y = (b - t).max(1) as f32;
        let span_x = (r - l).max(1) as f32;

        for y in (t - 1).max(0)..=(b + 1).min(self.h as i32 - 1) {
            let py = y as f32 + 0.5;
            let qy = (py - cy).abs() - (hh - rad);
            let vy = ((py - t as f32) / span_y).clamp(0.0, 1.0);
            for x in (l - 1).max(0)..=(r + 1).min(self.w as i32 - 1) {
                let px = x as f32 + 0.5;
                let qx = (px - cx).abs() - (hw - rad);
                let dist = qx.max(0.0).hypot(qy.max(0.0)) + qx.min(0.0).max(qy.min(0.0)) - rad;
                let cov = (0.5 - dist).clamp(0.0, 1.0);
                if cov > 0.0 {
                    let vx = ((px - l as f32) / span_x).clamp(0.0, 1.0);
                    let diag = (vy * 0.72 + vx * 0.28).clamp(0.0, 1.0);
                    let c = lerp_rgba4(top_rgba, bot_rgba, diag);
                    self.blend_px(x, y, c[0], c[1], c[2], cov * (c[3] as f32 / 255.0));
                }
            }
        }
    }

    fn fill_round_rect(&mut self, rect: [i32; 4], radius: f32, rgba: [u8; 4]) {
        self.fill_round_rect_grad(rect, radius, rgba, rgba);
    }

    fn draw_rounded_cover(
        &mut self,
        rect: [i32; 4],
        radius: f32,
        src_w: u32,
        src_h: u32,
        rgba: &[u8],
    ) {
        let [l, t, r, b] = rect;
        if r <= l || b <= t || src_w == 0 || src_h == 0 || rgba.len() < (src_w * src_h * 4) as usize
        {
            return;
        }
        let cx = (l + r) as f32 * 0.5;
        let cy = (t + b) as f32 * 0.5;
        let hw = (r - l) as f32 * 0.5;
        let hh = (b - t) as f32 * 0.5;
        let rad = radius.min(hw).min(hh).max(0.5);
        let dw = (r - l).max(1) as f32;
        let dh = (b - t).max(1) as f32;

        for y in (t - 1).max(0)..=(b + 1).min(self.h as i32 - 1) {
            let py = y as f32 + 0.5;
            let qy = (py - cy).abs() - (hh - rad);
            let v = (((py - t as f32) / dh) * (src_h as f32 - 1.0)).clamp(0.0, src_h as f32 - 1.0);
            let y0 = v.floor() as u32;
            let y1 = (y0 + 1).min(src_h - 1);
            let fy = v - y0 as f32;
            for x in (l - 1).max(0)..=(r + 1).min(self.w as i32 - 1) {
                let px = x as f32 + 0.5;
                let qx = (px - cx).abs() - (hw - rad);
                let dist = qx.max(0.0).hypot(qy.max(0.0)) + qx.min(0.0).max(qy.min(0.0)) - rad;
                let cov = (0.5 - dist).clamp(0.0, 1.0);
                if cov <= 0.002 {
                    continue;
                }
                let u =
                    (((px - l as f32) / dw) * (src_w as f32 - 1.0)).clamp(0.0, src_w as f32 - 1.0);
                let x0 = u.floor() as u32;
                let x1 = (x0 + 1).min(src_w - 1);
                let fx = u - x0 as f32;

                let sample = |sx: u32, sy: u32| -> [f32; 3] {
                    let i = ((sy * src_w + sx) * 4) as usize;
                    [rgba[i] as f32, rgba[i + 1] as f32, rgba[i + 2] as f32]
                };
                let c00 = sample(x0, y0);
                let c10 = sample(x1, y0);
                let c01 = sample(x0, y1);
                let c11 = sample(x1, y1);
                let r_v = (c00[0] * (1.0 - fx) + c10[0] * fx) * (1.0 - fy)
                    + (c01[0] * (1.0 - fx) + c11[0] * fx) * fy;
                let g_v = (c00[1] * (1.0 - fx) + c10[1] * fx) * (1.0 - fy)
                    + (c01[1] * (1.0 - fx) + c11[1] * fx) * fy;
                let b_v = (c00[2] * (1.0 - fx) + c10[2] * fx) * (1.0 - fy)
                    + (c01[2] * (1.0 - fx) + c11[2] * fx) * fy;
                self.blend_px(
                    x,
                    y,
                    r_v.round().clamp(0.0, 255.0) as u8,
                    g_v.round().clamp(0.0, 255.0) as u8,
                    b_v.round().clamp(0.0, 255.0) as u8,
                    cov,
                );
            }
        }
    }

    fn stroke_round_rect_inside(
        &mut self,
        rect: [i32; 4],
        radius: f32,
        width: f32,
        rgba: [u8; 4],
    ) {
        let [l, t, r, b] = rect;
        if r <= l || b <= t || rgba[3] == 0 {
            return;
        }
        let cx = (l + r) as f32 * 0.5;
        let cy = (t + b) as f32 * 0.5;
        let hw = (r - l) as f32 * 0.5;
        let hh = (b - t) as f32 * 0.5;
        let rad = radius.min(hw).min(hh).max(0.5);
        let alpha_base = rgba[3] as f32 / 255.0;

        for y in (t - 1).max(0)..=(b + 1).min(self.h as i32 - 1) {
            let py = y as f32 + 0.5;
            let qy = (py - cy).abs() - (hh - rad);
            for x in (l - 1).max(0)..=(r + 1).min(self.w as i32 - 1) {
                let px = x as f32 + 0.5;
                let qx = (px - cx).abs() - (hw - rad);
                let dist = qx.max(0.0).hypot(qy.max(0.0)) + qx.min(0.0).max(qy.min(0.0)) - rad;
                let outer = (0.5 - dist).clamp(0.0, 1.0);
                let inner = (0.5 - (dist + width)).clamp(0.0, 1.0);
                let ring = (outer - inner).clamp(0.0, 1.0);
                if ring > 0.0 {
                    self.blend_px(x, y, rgba[0], rgba[1], rgba[2], ring * alpha_base);
                }
            }
        }
    }

    /// Crisp Liquid Glass top specular highlight running softly along the upper edge inside the card.
    fn draw_top_specular(&mut self, rect: [i32; 4], radius: f32, rgb: [u8; 3], max_alpha: f32) {
        let [l, t, r, b] = rect;
        let cx = (l + r) as f32 * 0.5;
        let hw = (r - l) as f32 * 0.5;
        let hh = (b - t) as f32 * 0.5;
        let rad = radius.min(hw).min(hh).max(0.5);
        for x in (l + (rad * 0.45) as i32)..(r - (rad * 0.45) as i32) {
            let u = ((x as f32 - cx).abs() / hw).clamp(0.0, 1.0);
            let fade = (1.0 - u * u).powf(1.2);
            self.blend_px(x, t + 1, rgb[0], rgb[1], rgb[2], max_alpha * fade);
        }
    }

    fn draw_soft_shadow(&mut self, rect: [i32; 4], radius: f32, spread: f32, max_alpha: f32) {
        let [l, t, r, b] = rect;
        let cx = (l + r) as f32 * 0.5;
        let cy = (t + b) as f32 * 0.5 + 3.0;
        let hw = (r - l) as f32 * 0.5;
        let hh = (b - t) as f32 * 0.5;
        let rad = radius.min(hw).min(hh).max(0.5);

        for y in 0..self.h as i32 {
            let py = y as f32 + 0.5;
            let qy = (py - cy).abs() - (hh - rad);
            for x in 0..self.w as i32 {
                let px = x as f32 + 0.5;
                let qx = (px - cx).abs() - (hw - rad);
                let dist = qx.max(0.0).hypot(qy.max(0.0)) + qx.min(0.0).max(qy.min(0.0)) - rad;
                if dist > -2.0 && dist < spread {
                    let norm = (dist.max(0.0) / spread).clamp(0.0, 1.0);
                    let falloff = (1.0 - norm).powf(2.4) * max_alpha;
                    self.blend_px(x, y, 0, 0, 0, falloff);
                }
            }
        }
    }

    fn draw_radial_glow(
        &mut self,
        cx: f32,
        cy: f32,
        radius: f32,
        rgb: [u8; 3],
        max_alpha: f32,
        clip_rect: Option<([i32; 4], f32)>,
    ) {
        if max_alpha <= 0.001 {
            return;
        }
        let r_i = radius.ceil() as i32;
        let mut ix0 = (cx.floor() as i32 - r_i).max(0);
        let mut iy0 = (cy.floor() as i32 - r_i).max(0);
        let mut ix1 = (cx.ceil() as i32 + r_i).min(self.w as i32 - 1);
        let mut iy1 = (cy.ceil() as i32 + r_i).min(self.h as i32 - 1);
        if let Some(([cl, ct, cr, cb], _)) = clip_rect {
            ix0 = ix0.max(cl);
            iy0 = iy0.max(ct);
            ix1 = ix1.min(cr);
            iy1 = iy1.min(cb);
        }
        for y in iy0..=iy1 {
            let py = y as f32 + 0.5;
            for x in ix0..=ix1 {
                let px = x as f32 + 0.5;
                let mut clip_cov = 1.0_f32;
                if let Some(([cl, ct, cr, cb], rad)) = clip_rect {
                    let rcx = (cl + cr) as f32 * 0.5;
                    let rcy = (ct + cb) as f32 * 0.5;
                    let hw = (cr - cl) as f32 * 0.5;
                    let hh = (cb - ct) as f32 * 0.5;
                    let rr = rad.min(hw).min(hh).max(0.5);
                    let qx = (px - rcx).abs() - (hw - rr);
                    let qy = (py - rcy).abs() - (hh - rr);
                    let dist = qx.max(0.0).hypot(qy.max(0.0)) + qx.min(0.0).max(qy.min(0.0)) - rr;
                    clip_cov = (0.5 - dist).clamp(0.0, 1.0);
                    if clip_cov <= 0.002 {
                        continue;
                    }
                }
                let d = ((px - cx).hypot(py - cy) / radius).clamp(0.0, 1.0);
                if d < 1.0 {
                    let a = (1.0 - d * d).powf(2.0) * max_alpha * clip_cov;
                    self.blend_px(x, y, rgb[0], rgb[1], rgb[2], a);
                }
            }
        }
    }

    fn draw_hline(&mut self, x0: i32, x1: i32, y: i32, rgba: [u8; 4]) {
        let a = rgba[3] as f32 / 255.0;
        for x in x0..x1 {
            self.blend_px(x, y, rgba[0], rgba[1], rgba[2], a);
        }
    }

    fn draw_logo_colored(&mut self, rect: [i32; 4], rgb: [u8; 3], alpha: f32) {
        let w = (rect[2] - rect[0]).max(4) as f32;
        let h = (rect[3] - rect[1]).max(4) as f32;
        let sc = (w / 64.0).min(h / 44.0);
        let ox = (rect[0] + rect[2]) as f32 * 0.5 - 32.2 * sc;
        let oy = (rect[1] + rect[3]) as f32 * 0.5 - 23.5 * sc;

        let ix0 = (rect[0] - 2).max(0);
        let iy0 = (rect[1] - 2).max(0);
        let ix1 = (rect[2] + 2).min(self.w as i32 - 1);
        let iy1 = (rect[3] + 2).min(self.h as i32 - 1);
        let sd_circle = |px: f32, py: f32, cx: f32, cy: f32, r: f32| -> f32 {
            (px - cx).hypot(py - cy) - r
        };
        let smooth_min = |a: f32, b: f32, k: f32| -> f32 {
            let h = (0.5 + 0.5 * (b - a) / k).clamp(0.0, 1.0);
            b * (1.0 - h) + a * h - k * h * (1.0 - h)
        };
        let sd_rbox = |px: f32, py: f32, cx: f32, cy: f32, hw: f32, hh: f32, r: f32| -> f32 {
            let qx = (px - cx).abs() - (hw - r);
            let qy = (py - cy).abs() - (hh - r);
            qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - r
        };

        const HALO_SEGS: usize = 24;
        let tilt = (-10.5_f32).to_radians();
        let (ct, st) = (tilt.cos(), tilt.sin());
        let mut halo_pts = [(0.0_f32, 0.0_f32, 0.0_f32); HALO_SEGS + 1];
        for (i, slot) in halo_pts.iter_mut().enumerate() {
            let t = i as f32 / HALO_SEGS as f32;
            let ang = (196.0 + t * 140.0).to_radians();
            let ex = 23.6 * ang.cos();
            let ey = 8.8 * ang.sin();
            let hx = 32.8 + ex * ct - ey * st;
            let hy = 18.8 + ex * st + ey * ct;
            let env = (std::f32::consts::PI * t).sin().powf(0.62);
            let bias = 0.88 + 0.24 * t;
            let hw = 0.62 + 1.85 * env * bias;
            *slot = (hx, hy, hw);
        }

        for iy in iy0..=iy1 {
            for ix in ix0..=ix1 {
                let lx = (ix as f32 + 0.5 - ox) / sc;
                let ly = (iy as f32 + 0.5 - oy) / sc;
                let d1 = sd_circle(lx, ly, 16.5, 32.0, 8.2);
                let d2 = sd_circle(lx, ly, 33.8, 26.6, 11.4);
                let d3 = sd_circle(lx, ly, 47.4, 31.6, 8.6);
                let d_lobes = smooth_min(smooth_min(d1, d2, 1.6), d3, 1.6);
                let d_base = sd_rbox(lx, ly, 31.95, 34.4, 15.45, 5.8, 1.0);
                let d_cloud = d_lobes.min(d_base).max(ly - 40.2);

                let mut d_halo = f32::MAX;
                for i in 0..HALO_SEGS {
                    let (ax, ay, ar) = halo_pts[i];
                    let (bx, by, br) = halo_pts[i + 1];
                    let bax = bx - ax;
                    let bay = by - ay;
                    let inv_l2 = 1.0 / (bax * bax + bay * bay).max(1e-6);
                    let h = (((lx - ax) * bax + (ly - ay) * bay) * inv_l2).clamp(0.0, 1.0);
                    let seg_d = (lx - (ax + bax * h)).hypot(ly - (ay + bay * h))
                        - (ar + (br - ar) * h);
                    if seg_d < d_halo {
                        d_halo = seg_d;
                    }
                }

                let a_cloud = (0.5 - d_cloud * sc).clamp(0.0, 1.0);
                let a_halo = (0.5 - d_halo * sc).clamp(0.0, 1.0) * 0.94;
                let cov = a_cloud.max(a_halo);
                if cov > 0.004 {
                    self.blend_px(ix, iy, rgb[0], rgb[1], rgb[2], cov * alpha);
                }
            }
        }
    }

    fn draw_sdf_icon(
        &mut self,
        cx: f32,
        cy: f32,
        scale: f32,
        rgb: [u8; 3],
        kind: TrayIconShape,
    ) {
        let half = (9.5 * scale).ceil() as i32;
        let ix0 = (cx.floor() as i32 - half).max(0);
        let iy0 = (cy.floor() as i32 - half).max(0);
        let ix1 = (cx.ceil() as i32 + half).min(self.w as i32 - 1);
        let iy1 = (cy.ceil() as i32 + half).min(self.h as i32 - 1);

        const OFF: [f32; 4] = [0.125, 0.375, 0.625, 0.875];
        for y in iy0..=iy1 {
            for x in ix0..=ix1 {
                let mut hits = 0u32;
                for &oy in &OFF {
                    let ly = ((y as f32 + oy) - cy) / scale;
                    for &ox in &OFF {
                        let lx = ((x as f32 + ox) - cx) / scale;
                        if sample_icon_shape(lx, ly, kind) {
                            hits += 1;
                        }
                    }
                }
                if hits > 0 {
                    self.blend_px(x, y, rgb[0], rgb[1], rgb[2], hits as f32 / 16.0);
                }
            }
        }
    }
}

#[derive(Clone, Copy)]
enum TrayIconShape {
    Prev,
    Play,
    Pause,
    Next,
    Open,
    HeartOutline,
    HeartFilled,
    Quit,
    MusicNote,
}

#[inline]
fn dist_segment(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
    let pax = px - ax;
    let pay = py - ay;
    let bax = bx - ax;
    let bay = by - ay;
    let h = ((pax * bax + pay * bay) / (bax * bax + bay * bay).max(1e-6)).clamp(0.0, 1.0);
    (pax - bax * h).hypot(pay - bay * h)
}

#[inline]
fn point_in_triangle(px: f32, py: f32, a: (f32, f32), b: (f32, f32), c: (f32, f32)) -> bool {
    let s1 = (b.0 - a.0) * (py - a.1) - (b.1 - a.1) * (px - a.0);
    let s2 = (c.0 - b.0) * (py - b.1) - (c.1 - b.1) * (px - b.0);
    let s3 = (a.0 - c.0) * (py - c.1) - (a.1 - c.1) * (px - c.0);
    (s1 >= 0.0 && s2 >= 0.0 && s3 >= 0.0) || (s1 <= 0.0 && s2 <= 0.0 && s3 <= 0.0)
}

#[inline]
fn dot2(x: f32, y: f32) -> f32 {
    x * x + y * y
}

/// Exact Euclidean heart SDF (Inigo Quilez formula) so outline & filled hearts are razor-sharp.
#[inline]
fn heart_sdf(x: f32, y: f32) -> f32 {
    let px = (x / 8.4).abs();
    let py = -(y - 4.6) / 8.4;
    if py + px > 1.0 {
        return (dot2(px - 0.25, py - 0.75).sqrt() - std::f32::consts::SQRT_2 * 0.25) * 8.4;
    }
    let m = 0.5 * (px + py).max(0.0);
    let d1 = dot2(px, py - 1.0);
    let d2 = dot2(px - m, py - m);
    let sign = if px - py < 0.0 { -1.0 } else { 1.0 };
    d1.min(d2).sqrt() * sign * 8.4
}

#[inline]
fn sample_icon_shape(x: f32, y: f32, kind: TrayIconShape) -> bool {
    match kind {
        TrayIconShape::Prev => {
            let bar = (-5.5..=-3.8).contains(&x) && (-4.6..=4.6).contains(&y);
            let tri = point_in_triangle(x, y, (-2.5, 0.0), (4.8, -4.6), (4.8, 4.6));
            bar || tri
        }
        TrayIconShape::Next => {
            let bar = (3.8..=5.5).contains(&x) && (-4.6..=4.6).contains(&y);
            let tri = point_in_triangle(x, y, (2.5, 0.0), (-4.8, -4.6), (-4.8, 4.6));
            bar || tri
        }
        TrayIconShape::Play => point_in_triangle(x, y, (-3.4, -5.2), (5.2, 0.0), (-3.4, 5.2)),
        TrayIconShape::Pause => {
            let left = (-4.0..=-1.35).contains(&x) && (-4.8..=4.8).contains(&y);
            let right = (1.35..=4.0).contains(&x) && (-4.8..=4.8).contains(&y);
            left || right
        }
        TrayIconShape::Open => {
            let r = 0.85;
            dist_segment(x, y, -4.0, 4.0, 3.9, -3.9) <= r
                || dist_segment(x, y, -0.4, -3.9, 3.9, -3.9) <= r
                || dist_segment(x, y, 3.9, -3.9, 3.9, 0.4) <= r
        }
        TrayIconShape::HeartFilled => heart_sdf(x, y) <= 0.0,
        TrayIconShape::HeartOutline => heart_sdf(x, y).abs() <= 0.68,
        TrayIconShape::Quit => {
            let r = 0.82;
            dist_segment(x, y, -3.8, -3.8, 3.8, 3.8) <= r
                || dist_segment(x, y, 3.8, -3.8, -3.8, 3.8) <= r
        }
        TrayIconShape::MusicNote => {
            let head1 = (x + 2.4).hypot(y - 3.6) <= 2.2;
            let head2 = (x - 3.2).hypot(y - 2.6) <= 2.2;
            let stem1 = dist_segment(x, y, -0.5, 3.4, -0.5, -4.2) <= 0.85;
            let stem2 = dist_segment(x, y, 5.1, 2.4, 5.1, -5.2) <= 0.85;
            let beam = dist_segment(x, y, -0.5, -4.0, 5.1, -5.0) <= 1.25;
            head1 || head2 || stem1 || stem2 || beam
        }
    }
}

unsafe fn draw_golos_text(
    canvas: &mut Canvas,
    rect: [i32; 4],
    text: &str,
    size_px: f32,
    weight: i32,
    rgb: [u8; 3],
    right_align: bool,
) {
    use windows_sys::Win32::Foundation::RECT;
    use windows_sys::Win32::Graphics::Gdi::{
        CreateCompatibleDC, CreateFontW, DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX, DT_RIGHT,
        DT_SINGLELINE, DT_VCENTER, DeleteDC, DeleteObject, DrawTextW, SelectObject, SetBkColor,
        SetBkMode, SetTextColor, TRANSPARENT,
    };

    #[link(name = "gdi32")]
    unsafe extern "system" {
        fn CreateDIBSection(
            hdc: *mut c_void,
            lpbmi: *const BitmapInfo,
            usage: u32,
            ppvbits: *mut *mut c_void,
            hsection: *mut c_void,
            offset: u32,
        ) -> *mut c_void;
    }

    let tw = rect[2] - rect[0];
    let th = rect[3] - rect[1];
    if tw <= 2 || th <= 2 || text.is_empty() {
        return;
    }

    // 2x supersampling eliminates GDI stem snapping / pixelation at 10-14px.
    const SS: i32 = 2;
    let stw = tw * SS;
    let sth = th * SS;

    unsafe {
        let mem_dc = CreateCompatibleDC(std::ptr::null_mut());
        if mem_dc.is_null() {
            return;
        }
        let bmi = BitmapInfo {
            header: BitmapInfoHeader {
                bi_size: std::mem::size_of::<BitmapInfoHeader>() as u32,
                bi_width: stw,
                bi_height: -sth,
                bi_planes: 1,
                bi_bit_count: 32,
                bi_compression: 0,
                bi_size_image: 0,
                bi_xpels_per_meter: 0,
                bi_ypels_per_meter: 0,
                bi_clr_used: 0,
                bi_clr_important: 0,
            },
            colors: [0],
        };
        let mut bits: *mut c_void = std::ptr::null_mut();
        let dib = CreateDIBSection(mem_dc, &bmi, 0, &mut bits, std::ptr::null_mut(), 0);
        if dib.is_null() || bits.is_null() {
            let _ = DeleteDC(mem_dc);
            return;
        }
        let old_bmp = SelectObject(mem_dc, dib);
        let slice = std::slice::from_raw_parts_mut(bits as *mut u8, (stw * sth * 4) as usize);
        slice.fill(0);

        // GDI `CreateFontW` resolves by legacy TTF `nameID=1` (NOT typographic `nameID=16`)!
        // Match the exact static font face names embedded in GolosText-*.ttf so Medium & SemiBold
        // render crisply without synthetic faux-bolding.
        let (face_str, gdi_weight) = if ensure_golos_loaded() {
            if weight >= 650 {
                ("Golos Text\0", 700)
            } else if weight >= 550 {
                ("Golos Text SemiBold\0", 400)
            } else if weight >= 450 {
                ("Golos Text Medium\0", 400)
            } else {
                ("Golos Text\0", 400)
            }
        } else {
            ("Segoe UI\0", weight)
        };
        let face: Vec<u16> = face_str.encode_utf16().collect();

        let hfont = CreateFontW(
            -((size_px * SS as f32).round() as i32),
            0,
            0,
            0,
            gdi_weight,
            0,
            0,
            0,
            1, // DEFAULT_CHARSET
            0,
            0,
            4, // ANTIALIASED_QUALITY (clean alpha coverage without ClearType color fringing!)
            0,
            face.as_ptr(),
        );
        let old_font = SelectObject(mem_dc, hfont as _);
        let _ = SetBkMode(mem_dc, TRANSPARENT as i32);
        let _ = SetBkColor(mem_dc, 0x0000_0000);
        let _ = SetTextColor(mem_dc, 0x00FF_FFFF);

        let mut local_rc = RECT {
            left: 0,
            top: 0,
            right: stw,
            bottom: sth,
        };
        let mut wide: Vec<u16> = text.encode_utf16().collect();
        let align = if right_align { DT_RIGHT } else { DT_LEFT };
        let _ = DrawTextW(
            mem_dc,
            wide.as_mut_ptr(),
            wide.len() as i32,
            &mut local_rc,
            align | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );

        let src = std::slice::from_raw_parts(bits as *const u8, (stw * sth * 4) as usize);
        for ly in 0..th {
            for lx in 0..tw {
                let mut sum = 0u32;
                for sy in 0..SS {
                    for sx in 0..SS {
                        let si = (((ly * SS + sy) * stw + (lx * SS + sx)) * 4) as usize;
                        sum += src[si].max(src[si + 1]).max(src[si + 2]) as u32;
                    }
                }
                if sum > 0 {
                    let cov = (sum as f32 / (255.0 * (SS * SS) as f32)).clamp(0.0, 1.0);
                    canvas.blend_px(rect[0] + lx, rect[1] + ly, rgb[0], rgb[1], rgb[2], cov);
                }
            }
        }

        let _ = SelectObject(mem_dc, old_font);
        let _ = DeleteObject(hfont as _);
        let _ = SelectObject(mem_dc, old_bmp);
        let _ = DeleteObject(dib);
        let _ = DeleteDC(mem_dc);
    }
}

unsafe fn render_and_present_layered(hwnd: windows_sys::Win32::Foundation::HWND) {
    use windows_sys::Win32::Graphics::Gdi::{FW_BOLD, FW_MEDIUM, FW_NORMAL, FW_SEMIBOLD};

    let snap_opt = POPUP_STATE.lock().as_ref().map(|s| {
        (
            s.scale,
            s.win_w,
            s.win_h,
            s.pad_shadow,
            s.card_rect,
            s.header_rect,
            s.cover_rect,
            s.title_rect,
            s.artist_rect,
            s.time_rect,
            s.rail_rect,
            s.sep_ys.clone(),
            s.items.clone(),
            s.hover_t.clone(),
            s.snapshot.clone(),
            s.anim_phase,
        )
    });
    let Some((
        scale,
        win_w,
        win_h,
        pad_shadow,
        card_rect,
        header_rect,
        cover_rect,
        title_rect,
        artist_rect,
        time_rect,
        rail_rect,
        sep_ys,
        items,
        hover_t,
        snap,
        anim_phase,
    )) = snap_opt
    else {
        return;
    };

    let px = |v: f32| (v * scale).round() as i32;
    let mut canvas = Canvas::new(win_w as usize, win_h as usize);
    let acc = snap.accent_rgb;
    let is_light = snap.is_light;

    // Cover-reactive Liquid Glass palette (1:1 with main Nimbus chrome_glass!)
    let (
        card_top,
        card_bot,
        rim_col,
        spec_rgb,
        spec_a,
        divider_col,
        text_primary,
        text_secondary,
        text_muted,
        tile_idle,
        tile_hov,
        play_idle,
        play_hov,
        play_fg,
        row_hov_rgb,
    ) = if is_light {
        let top = adaptive_tint_rgb(253, acc, 0.08, None);
        let bot = adaptive_tint_rgb(236, acc, 0.14, None);
        let rim = adaptive_tint_rgb(20, acc, 0.16, None);
        let fill_t = adaptive_tint_rgb(16, acc, 0.14, None);
        let play_b = adaptive_tint_rgb(22, acc, 0.14, None);
        (
            [top[0], top[1], top[2], 245],
            [bot[0], bot[1], bot[2], 248],
            [rim[0], rim[1], rim[2], 34],
            [255, 255, 255],
            0.85,
            [rim[0], rim[1], rim[2], 24],
            [20, 22, 26],
            [78, 84, 96],
            [116, 122, 134],
            [fill_t[0], fill_t[1], fill_t[2], 18],
            [fill_t[0], fill_t[1], fill_t[2], 34],
            [play_b[0], play_b[1], play_b[2], 250],
            [acc[0], acc[1], acc[2], 255],
            [255, 255, 255],
            [fill_t[0], fill_t[1], fill_t[2], 24],
        )
    } else {
        let top = adaptive_tint_rgb(38, acc, 0.16, None);
        let bot = adaptive_tint_rgb(13, acc, 0.10, None);
        let rim = adaptive_tint_rgb(245, acc, 0.18, None);
        let fill_t = adaptive_tint_rgb(240, acc, 0.14, None);
        let play_b = adaptive_tint_rgb(246, acc, 0.10, None);
        (
            [top[0], top[1], top[2], 240],
            [bot[0], bot[1], bot[2], 246],
            [rim[0], rim[1], rim[2], 38],
            rim,
            0.22,
            [rim[0], rim[1], rim[2], 22],
            [246, 248, 252],
            [180, 186, 198],
            [132, 138, 150],
            [fill_t[0], fill_t[1], fill_t[2], 16],
            [fill_t[0], fill_t[1], fill_t[2], 34],
            [play_b[0], play_b[1], play_b[2], 252],
            [255, 255, 255, 255],
            [14, 15, 20],
            [fill_t[0], fill_t[1], fill_t[2], 26],
        )
    };

    let card_r = 22.0 * scale;

    // 1. Soft multi-layer ambient shadow + cover-reactive Liquid Glass card
    canvas.draw_soft_shadow(card_rect, card_r, pad_shadow as f32, if is_light { 0.22 } else { 0.44 });
    canvas.fill_round_rect_grad(card_rect, card_r, card_top, card_bot);

    // Subtle soft accent ambient glow strictly clipped INSIDE the rounded glass card!
    canvas.draw_radial_glow(
        (cover_rect[0] + cover_rect[2]) as f32 * 0.5,
        (cover_rect[1] + cover_rect[3]) as f32 * 0.5,
        78.0 * scale,
        acc,
        if is_light { 0.10 } else { 0.20 },
        Some((card_rect, card_r)),
    );

    canvas.stroke_round_rect_inside(card_rect, card_r, 1.0 * scale.max(1.0), rim_col);
    canvas.draw_top_specular(card_rect, card_r, spec_rgb, spec_a);

    // 2. Header: Nimbus logo + Golos Text wordmark + subtle live status pill
    let logo_rc = [
        header_rect[0],
        header_rect[1] + px(3.0),
        header_rect[0] + px(24.0),
        header_rect[3] - px(3.0),
    ];
    canvas.draw_logo_colored(logo_rc, text_primary, 0.96);

    unsafe {
        draw_golos_text(
            &mut canvas,
            [
                header_rect[0] + px(30.0),
                header_rect[1],
                header_rect[2] - px(80.0),
                header_rect[3],
            ],
            "Nimbus",
            14.0 * scale,
            FW_BOLD as i32,
            text_primary,
            false,
        );
    }

    // Subtle status pill right-aligned in header
    let status_txt = if snap.is_playing {
        if snap.is_russian { "Играет" } else { "Playing" }
    } else if snap.track_title.is_some() {
        if snap.is_russian { "Пауза" } else { "Paused" }
    } else if snap.is_russian {
        "Ожидание"
    } else {
        "Idle"
    };
    let pill_w = px(68.0);
    let pill_rc = [
        header_rect[2] - pill_w,
        header_rect[1] + px(3.0),
        header_rect[2],
        header_rect[3] - px(3.0),
    ];
    canvas.fill_round_rect(pill_rc, 10.0 * scale, tile_idle);
    if snap.is_playing {
        // Animated 3-bar mini equalizer inside the live status pill.
        let eq_x0 = pill_rc[0] + px(6.5);
        let eq_cy = (pill_rc[1] + pill_rc[3]) as f32 * 0.5;
        let bar_w = (2.0 * scale).round().max(1.0) as i32;
        let bar_gap = (1.6 * scale).round().max(1.0) as i32;
        let bar_col = [acc[0], acc[1], acc[2], 255];
        for b in 0..3 {
            let phase = anim_phase + b as f32 * 1.45;
            let h_frac = 0.36 + 0.64 * (phase.sin() * 0.5 + 0.5);
            let bh = (h_frac * 9.0 * scale).round().max(2.0) as i32;
            let bx0 = eq_x0 + b * (bar_w + bar_gap);
            let by0 = (eq_cy - bh as f32 * 0.5).round() as i32;
            canvas.fill_round_rect([bx0, by0, bx0 + bar_w, by0 + bh], bar_w as f32 * 0.5, bar_col);
        }
    } else {
        let dot_cx = pill_rc[0] as f32 + 9.0 * scale;
        let dot_cy = (pill_rc[1] + pill_rc[3]) as f32 * 0.5;
        let dot_r = px(2.8);
        canvas.fill_round_rect(
            [
                dot_cx as i32 - dot_r,
                dot_cy as i32 - dot_r,
                dot_cx as i32 + dot_r,
                dot_cy as i32 + dot_r,
            ],
            dot_r as f32,
            [text_muted[0], text_muted[1], text_muted[2], 255],
        );
    }
    unsafe {
        draw_golos_text(
            &mut canvas,
            [pill_rc[0] + px(if snap.is_playing { 19.0 } else { 15.0 }), pill_rc[1], pill_rc[2] - px(4.0), pill_rc[3]],
            status_txt,
            10.0 * scale,
            FW_MEDIUM as i32,
            text_secondary,
            false,
        );
    }

    // 3. Hero Now Playing cover (50×50 rounded art + rim + shadow)
    let cov_r = 12.0 * scale;
    canvas.draw_soft_shadow(cover_rect, cov_r, 8.0 * scale, 0.28);
    if let Some((cw, ch, ref bytes)) = snap.cover_rgba {
        canvas.draw_rounded_cover(cover_rect, cov_r, cw, ch, bytes);
    } else {
        canvas.fill_round_rect_grad(
            cover_rect,
            cov_r,
            [acc[0], acc[1], acc[2], 70],
            tile_idle,
        );
        canvas.draw_sdf_icon(
            (cover_rect[0] + cover_rect[2]) as f32 * 0.5,
            (cover_rect[1] + cover_rect[3]) as f32 * 0.5,
            scale * 1.15,
            text_secondary,
            TrayIconShape::MusicNote,
        );
    }
    canvas.stroke_round_rect_inside(cover_rect, cov_r, 1.0 * scale.max(1.0), rim_col);

    // Track title, artist & tabular timestamp in Golos Text
    if let Some(ref title) = snap.track_title {
        let artist = snap.track_artist.as_deref().unwrap_or("SoundCloud");
        let time_str = if snap.duration_secs > 0.1 {
            format!(
                "{} / {}",
                format_time(snap.position_secs),
                format_time(snap.duration_secs)
            )
        } else {
            String::new()
        };
        unsafe {
            draw_golos_text(
                &mut canvas,
                title_rect,
                title,
                13.0 * scale,
                FW_SEMIBOLD as i32,
                text_primary,
                false,
            );
            draw_golos_text(
                &mut canvas,
                artist_rect,
                artist,
                11.5 * scale,
                FW_NORMAL as i32,
                text_secondary,
                false,
            );
            if !time_str.is_empty() {
                draw_golos_text(
                    &mut canvas,
                    time_rect,
                    &time_str,
                    10.5 * scale,
                    FW_MEDIUM as i32,
                    text_muted,
                    false,
                );
            }
        }
    } else {
        let idle = if snap.is_russian {
            "Ничего не играет"
        } else {
            "Nothing playing"
        };
        unsafe {
            draw_golos_text(
                &mut canvas,
                [title_rect[0], cover_rect[1], title_rect[2], cover_rect[3]],
                idle,
                12.5 * scale,
                FW_MEDIUM as i32,
                text_muted,
                false,
            );
        }
    }

    // 4. Sleek 3px progress rail with cover-accent gradient fill
    let rr = (rail_rect[3] - rail_rect[1]) as f32 * 0.5;
    canvas.fill_round_rect(rail_rect, rr, tile_idle);
    let prog = snap.progress.clamp(0.0, 1.0);
    if prog > 0.004 {
        let rw = ((rail_rect[2] - rail_rect[0]) as f32 * prog).round() as i32;
        if rw >= 2 {
            let tip = if is_light {
                acc
            } else {
                [
                    ((acc[0] as f32 * 0.30) + 185.0).clamp(0.0, 255.0) as u8,
                    ((acc[1] as f32 * 0.30) + 185.0).clamp(0.0, 255.0) as u8,
                    ((acc[2] as f32 * 0.30) + 185.0).clamp(0.0, 255.0) as u8,
                ]
            };
            canvas.fill_round_rect_grad(
                [rail_rect[0], rail_rect[1], rail_rect[0] + rw, rail_rect[3]],
                rr,
                [acc[0], acc[1], acc[2], 235],
                [tip[0], tip[1], tip[2], 255],
            );
        }
    }

    // 5. Hairline divider
    for &sy in &sep_ys {
        canvas.draw_hline(
            card_rect[0] + px(14.0),
            card_rect[2] - px(14.0),
            sy,
            divider_col,
        );
    }

    // 6. Floating Stage Deck transport buttons + compact action rows with smooth hover interpolation
    for (idx, item) in items.iter().enumerate() {
        let ht = hover_t.get(idx).copied().unwrap_or(0.0);
        let is_transport = matches!(
            item.kind,
            ItemKind::Prev | ItemKind::PlayPause | ItemKind::Next | ItemKind::Like
        );
        if is_transport {
            let cx = (item.rect[0] + item.rect[2]) as f32 * 0.5;
            let cy = (item.rect[1] + item.rect[3]) as f32 * 0.5;
            if item.kind == ItemKind::PlayPause {
                let rad = 13.0 * scale;
                // Soft luminous accent halo behind Play key clipped inside the card!
                canvas.draw_radial_glow(
                    cx,
                    cy + 2.0 * scale,
                    28.0 * scale,
                    acc,
                    (if is_light { 0.14 } else { 0.18 }) + 0.14 * ht,
                    Some((card_rect, card_r)),
                );
                let bg = lerp_rgba4(play_idle, play_hov, ht);
                canvas.fill_round_rect(item.rect, rad, bg);
                let shape = if snap.is_playing {
                    TrayIconShape::Pause
                } else {
                    TrayIconShape::Play
                };
                canvas.draw_sdf_icon(cx, cy, scale * 1.05, play_fg, shape);
            } else {
                let rad = 12.0 * scale;
                let bg = lerp_rgba4(tile_idle, tile_hov, ht);
                canvas.fill_round_rect(item.rect, rad, bg);
                canvas.stroke_round_rect_inside(item.rect, rad, 1.0 * scale.max(1.0), divider_col);
                let (icon_rgb, shape) = match item.kind {
                    ItemKind::Prev => (
                        [
                            lerp_u8(text_secondary[0], text_primary[0], ht),
                            lerp_u8(text_secondary[1], text_primary[1], ht),
                            lerp_u8(text_secondary[2], text_primary[2], ht),
                        ],
                        TrayIconShape::Prev,
                    ),
                    ItemKind::Next => (
                        [
                            lerp_u8(text_secondary[0], text_primary[0], ht),
                            lerp_u8(text_secondary[1], text_primary[1], ht),
                            lerp_u8(text_secondary[2], text_primary[2], ht),
                        ],
                        TrayIconShape::Next,
                    ),
                    ItemKind::Like => (
                        if snap.is_liked {
                            [255, 55, 95]
                        } else {
                            [
                                lerp_u8(text_secondary[0], text_primary[0], ht),
                                lerp_u8(text_secondary[1], text_primary[1], ht),
                                lerp_u8(text_secondary[2], text_primary[2], ht),
                            ]
                        },
                        if snap.is_liked {
                            TrayIconShape::HeartFilled
                        } else {
                            TrayIconShape::HeartOutline
                        },
                    ),
                    _ => (text_primary, TrayIconShape::Play),
                };
                canvas.draw_sdf_icon(cx, cy, scale * 0.96, icon_rgb, shape);
            }
        } else {
            if ht > 0.01 {
                let hov_rgba = if item.is_danger {
                    [239, 68, 68, (32.0 * ht) as u8]
                } else {
                    [row_hov_rgb[0], row_hov_rgb[1], row_hov_rgb[2], (row_hov_rgb[3] as f32 * ht) as u8]
                };
                canvas.fill_round_rect(item.rect, 10.0 * scale, hov_rgba);
            }
            let (text_rgb, icon_rgb, shape) = if item.is_danger {
                ([248, 113, 113], [248, 113, 113], TrayIconShape::Quit)
            } else {
                (
                    text_primary,
                    [
                        lerp_u8(text_secondary[0], text_primary[0], ht),
                        lerp_u8(text_secondary[1], text_primary[1], ht),
                        lerp_u8(text_secondary[2], text_primary[2], ht),
                    ],
                    TrayIconShape::Open,
                )
            };
            let ic_cx = item.rect[0] as f32 + 16.0 * scale;
            let ic_cy = (item.rect[1] + item.rect[3]) as f32 * 0.5;
            canvas.draw_sdf_icon(ic_cx, ic_cy, scale * 0.90, icon_rgb, shape);
            unsafe {
                draw_golos_text(
                    &mut canvas,
                    [
                        item.rect[0] + px(34.0),
                        item.rect[1],
                        item.rect[2] - px(10.0),
                        item.rect[3],
                    ],
                    &item.label,
                    12.5 * scale,
                    FW_MEDIUM as i32,
                    text_rgb,
                    false,
                );
            }
        }
    }

    let pixels: std::sync::Arc<[u8]> = canvas.data.into();
    let alpha = {
        let mut state = POPUP_STATE.lock();
        let Some(state) = state.as_mut() else { return };
        state.pixels = Some(pixels.clone());
        tray_alpha(state.opened_at)
    };
    unsafe { present_layered(hwnd, win_w, win_h, &pixels, alpha) };
}

fn tray_alpha(opened_at: Option<std::time::Instant>) -> u8 {
    let Some(opened_at) = opened_at else { return 255 };
    let t = (opened_at.elapsed().as_secs_f32() / 0.14).clamp(0.0, 1.0);
    (255.0 * (1.0 - (1.0 - t).powi(3))).round() as u8
}

unsafe fn monitor_dpi(monitor: windows_sys::Win32::Graphics::Gdi::HMONITOR) -> Option<u32> {
    use windows_sys::Win32::Foundation::FreeLibrary;
    use windows_sys::Win32::Graphics::Gdi::HMONITOR;
    use windows_sys::Win32::System::LibraryLoader::{
        GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
    };
    let name: Vec<_> = "shcore.dll".encode_utf16().chain([0]).collect();
    let lib =
        unsafe { LoadLibraryExW(name.as_ptr(), std::ptr::null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32) };
    if lib.is_null() {
        return None;
    }
    let dpi =
        unsafe { GetProcAddress(lib, c"GetDpiForMonitor".as_ptr().cast()) }.and_then(|address| {
            let get: unsafe extern "system" fn(HMONITOR, i32, *mut u32, *mut u32) -> i32 =
                unsafe { std::mem::transmute(address) };
            let (mut x, mut y) = (0, 0);
            (unsafe { get(monitor, 0, &mut x, &mut y) } == 0 && x > 0).then_some(x)
        });
    unsafe { FreeLibrary(lib) };
    dpi
}

unsafe fn present_layered(
    hwnd: windows_sys::Win32::Foundation::HWND,
    win_w: i32,
    win_h: i32,
    pixels: &[u8],
    alpha: u8,
) {
    use windows_sys::Win32::Foundation::POINT;
    use windows_sys::Win32::Graphics::Gdi::{
        CreateCompatibleDC, DeleteDC, DeleteObject, GetDC, ReleaseDC, SelectObject,
    };

    #[link(name = "gdi32")]
    unsafe extern "system" {
        fn CreateDIBSection(
            hdc: *mut c_void,
            lpbmi: *const BitmapInfo,
            usage: u32,
            ppvbits: *mut *mut c_void,
            hsection: *mut c_void,
            offset: u32,
        ) -> *mut c_void;
    }
    #[link(name = "user32")]
    unsafe extern "system" {
        fn UpdateLayeredWindow(
            hwnd: windows_sys::Win32::Foundation::HWND,
            hdcdst: *mut c_void,
            pptdst: *const POINT,
            psize: *const WinSize,
            hdcsrc: *mut c_void,
            pptsrc: *const POINT,
            crkey: u32,
            pblend: *const BlendFunction,
            dwflags: u32,
        ) -> i32;
    }

    unsafe {
        let screen_dc = GetDC(std::ptr::null_mut());
        let mem_dc = CreateCompatibleDC(screen_dc);
        let bmi = BitmapInfo {
            header: BitmapInfoHeader {
                bi_size: std::mem::size_of::<BitmapInfoHeader>() as u32,
                bi_width: win_w,
                bi_height: -win_h,
                bi_planes: 1,
                bi_bit_count: 32,
                bi_compression: 0,
                bi_size_image: 0,
                bi_xpels_per_meter: 0,
                bi_ypels_per_meter: 0,
                bi_clr_used: 0,
                bi_clr_important: 0,
            },
            colors: [0],
        };
        let mut bits: *mut c_void = std::ptr::null_mut();
        let dib = CreateDIBSection(mem_dc, &bmi, 0, &mut bits, std::ptr::null_mut(), 0);
        if !dib.is_null() && !bits.is_null() {
            std::ptr::copy_nonoverlapping(pixels.as_ptr(), bits as *mut u8, pixels.len());
            let old_bmp = SelectObject(mem_dc, dib);
            let src_pt = POINT { x: 0, y: 0 };
            let sz = WinSize {
                cx: win_w,
                cy: win_h,
            };
            let blend = BlendFunction {
                blend_op: 0,
                blend_flags: 0,
                source_constant_alpha: alpha,
                alpha_format: 1,
            };
            let _ = UpdateLayeredWindow(
                hwnd,
                screen_dc,
                std::ptr::null(),
                &sz,
                mem_dc,
                &src_pt,
                0,
                &blend,
                2,
            );
            let _ = SelectObject(mem_dc, old_bmp);
            let _ = DeleteObject(dib);
        }
        let _ = DeleteDC(mem_dc);
        let _ = ReleaseDC(std::ptr::null_mut(), screen_dc);
    }
}
}

#[cfg(target_os = "windows")]
pub use win_imp::{enable_win_dark_menus, show_dark_tray_menu};

#[cfg(not(target_os = "windows"))]
pub fn enable_win_dark_menus() {}

#[cfg(not(target_os = "windows"))]
pub fn show_dark_tray_menu(
    _tx: &std::sync::mpsc::Sender<rc_ui_core::TrayCommand>,
    _wake_slot: &rc_ui_core::UiWakeSlot,
    _live_snapshot: std::sync::Arc<parking_lot::Mutex<rc_ui_core::TrayMenuSnapshot>>,
) {
}
