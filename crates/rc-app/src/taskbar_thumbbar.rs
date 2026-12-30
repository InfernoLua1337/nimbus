//! Windows taskbar thumbnail toolbar buttons (Previous / Play-Pause / Next) via `ITaskbarList3`.
//!
//! Subclasses the main Nimbus HWND for `WM_COMMAND` (`THBN_CLICKED`) and `TaskbarButtonCreated`,
//! forwarding clicks through the existing `TrayCommand` channel so Jam permissions, SMTC, Discord RPC,
//! and UI state stay completely unified.

use parking_lot::Mutex;
use rc_ui_core::{TrayCommand, TrayMenuSnapshot, UiWakeSlot, wake_ui};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};
use std::sync::mpsc::Sender;
use std::time::Duration;

const ID_PREV: u32 = 1001;
const ID_PLAY_PAUSE: u32 = 1002;
const ID_NEXT: u32 = 1003;

static PREV_WNDPROC: AtomicIsize = AtomicIsize::new(0);
static TASKBAR_CREATED_MSG: AtomicU32 = AtomicU32::new(0);
static RECREATE_PENDING: AtomicBool = AtomicBool::new(false);
static CMD_CTX: Mutex<Option<(Sender<TrayCommand>, UiWakeSlot)>> = Mutex::new(None);

#[cfg(target_os = "windows")]
pub fn install(
    hwnd_raw: usize,
    tx: Sender<TrayCommand>,
    wake_slot: UiWakeSlot,
    snapshot: Arc<Mutex<TrayMenuSnapshot>>,
) {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
        CoUninitialize,
    };
    use windows::Win32::UI::Shell::{
        ITaskbarList3, THB_FLAGS, THB_ICON, THB_TOOLTIP, THBF_ENABLED, THUMBBUTTON, TaskbarList,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        DestroyIcon, DispatchMessageW, GWLP_WNDPROC, HICON, IsWindow, MSG, PM_REMOVE,
        PeekMessageW, RegisterWindowMessageW, SetWindowLongPtrW, TranslateMessage,
    };

    *CMD_CTX.lock() = Some((tx, wake_slot));

    let msg_name: Vec<u16> = "TaskbarButtonCreated\0".encode_utf16().collect();
    let created_msg = unsafe { RegisterWindowMessageW(windows::core::PCWSTR(msg_name.as_ptr())) };
    TASKBAR_CREATED_MSG.store(created_msg, Ordering::Release);

    let hwnd = HWND(hwnd_raw as *mut std::ffi::c_void);
    unsafe {
        let prev = SetWindowLongPtrW(hwnd, GWLP_WNDPROC, thumbbar_wndproc as *const () as isize);
        PREV_WNDPROC.store(prev, Ordering::Release);
    }

    let _ = std::thread::Builder::new()
        .name("rc-taskbar-thumbbar".to_string())
        .spawn(move || {
            let com_hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
            let need_uninit = com_hr.is_ok();

            let icon_prev = make_glyph_icon(Glyph::Prev);
            let icon_play = make_glyph_icon(Glyph::Play);
            let icon_pause = make_glyph_icon(Glyph::Pause);
            let icon_next = make_glyph_icon(Glyph::Next);

            let taskbar: Option<ITaskbarList3> = unsafe {
                CoCreateInstance(&TaskbarList, None, CLSCTX_INPROC_SERVER)
                    .ok()
                    .and_then(|tb: ITaskbarList3| tb.HrInit().ok().map(|()| tb))
            };

            if let Some(ref tb) = taskbar {
                let mut added = false;
                let mut last_state: Option<(bool, bool)> = None;

                loop {
                    let h = HWND(hwnd_raw as *mut std::ffi::c_void);
                    if !unsafe { IsWindow(Some(h)).as_bool() } {
                        break;
                    }

                    let (is_playing, is_russian) = {
                        let s = snapshot.lock();
                        (s.is_playing, s.is_russian)
                    };

                    if RECREATE_PENDING.swap(false, Ordering::AcqRel) {
                        added = false;
                        last_state = None;
                    }

                    let mask = THB_ICON | THB_TOOLTIP | THB_FLAGS;
                    let build_buttons = || -> [THUMBBUTTON; 3] {
                        let (prev_tip, mid_tip, next_tip) = if is_russian {
                            (
                                "Предыдущий трек",
                                if is_playing { "Пауза" } else { "Воспроизвести" },
                                "Следующий трек",
                            )
                        } else {
                            (
                                "Previous track",
                                if is_playing { "Pause" } else { "Play" },
                                "Next track",
                            )
                        };
                        [
                            THUMBBUTTON {
                                dwMask: mask,
                                iId: ID_PREV,
                                iBitmap: 0,
                                hIcon: icon_prev,
                                szTip: encode_tip(prev_tip),
                                dwFlags: THBF_ENABLED,
                            },
                            THUMBBUTTON {
                                dwMask: mask,
                                iId: ID_PLAY_PAUSE,
                                iBitmap: 0,
                                hIcon: if is_playing { icon_pause } else { icon_play },
                                szTip: encode_tip(mid_tip),
                                dwFlags: THBF_ENABLED,
                            },
                            THUMBBUTTON {
                                dwMask: mask,
                                iId: ID_NEXT,
                                iBitmap: 0,
                                hIcon: icon_next,
                                szTip: encode_tip(next_tip),
                                dwFlags: THBF_ENABLED,
                            },
                        ]
                    };

                    if !added {
                        let buttons = build_buttons();
                        if unsafe { tb.ThumbBarAddButtons(h, &buttons) }.is_ok() {
                            added = true;
                            last_state = Some((is_playing, is_russian));
                        }
                    } else if last_state != Some((is_playing, is_russian)) {
                        let buttons = build_buttons();
                        if unsafe { tb.ThumbBarUpdateButtons(h, &buttons) }.is_ok() {
                            last_state = Some((is_playing, is_russian));
                        }
                    }

                    // Pump any STA COM messages on this apartment thread before sleeping.
                    unsafe {
                        let mut msg = MSG::default();
                        while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                            let _ = TranslateMessage(&msg);
                            DispatchMessageW(&msg);
                        }
                    }
                    std::thread::sleep(Duration::from_millis(500));
                }
            }

            for icon in [icon_prev, icon_play, icon_pause, icon_next] {
                if !icon.0.is_null() {
                    let _ = unsafe { DestroyIcon(icon) };
                }
            }
            if need_uninit {
                unsafe { CoUninitialize() };
            }
            let _ = HICON::default();
        });
}

#[cfg(target_os = "windows")]
unsafe extern "system" fn thumbbar_wndproc(
    hwnd: windows::Win32::Foundation::HWND,
    msg: u32,
    wparam: windows::Win32::Foundation::WPARAM,
    lparam: windows::Win32::Foundation::LPARAM,
) -> windows::Win32::Foundation::LRESULT {
    use windows::Win32::Foundation::LRESULT;
    use windows::Win32::UI::Shell::THBN_CLICKED;
    use windows::Win32::UI::WindowsAndMessaging::{CallWindowProcW, DefWindowProcW, WM_COMMAND};

    let created_msg = TASKBAR_CREATED_MSG.load(Ordering::Acquire);
    if created_msg != 0 && msg == created_msg {
        RECREATE_PENDING.store(true, Ordering::Release);
    } else if msg == WM_COMMAND {
        let hi = ((wparam.0 >> 16) & 0xFFFF) as u32;
        let lo = (wparam.0 & 0xFFFF) as u32;
        if hi == THBN_CLICKED {
            let cmd = match lo {
                ID_PREV => Some(TrayCommand::PrevTrack),
                ID_PLAY_PAUSE => Some(TrayCommand::TogglePlayPause),
                ID_NEXT => Some(TrayCommand::NextTrack),
                _ => None,
            };
            if let Some(cmd) = cmd {
                if let Some((ref tx, ref wake_slot)) = *CMD_CTX.lock() {
                    let _ = tx.send(cmd);
                    wake_ui(wake_slot);
                }
                return LRESULT(0);
            }
        }
    }

    let prev = PREV_WNDPROC.load(Ordering::Acquire);
    if prev != 0 {
        let prev_fn: unsafe extern "system" fn(
            windows::Win32::Foundation::HWND,
            u32,
            windows::Win32::Foundation::WPARAM,
            windows::Win32::Foundation::LPARAM,
        ) -> LRESULT = unsafe { std::mem::transmute(prev) };
        unsafe { CallWindowProcW(Some(prev_fn), hwnd, msg, wparam, lparam) }
    } else {
        unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
    }
}

#[cfg(target_os = "windows")]
fn encode_tip(s: &str) -> [u16; 260] {
    let mut buf = [0u16; 260];
    for (dst, src) in buf.iter_mut().take(259).zip(s.encode_utf16()) {
        *dst = src;
    }
    buf
}

#[cfg(target_os = "windows")]
#[derive(Clone, Copy)]
enum Glyph {
    Prev,
    Play,
    Pause,
    Next,
}

/// Renders a crisp 32x32 anti-aliased white media glyph into a Windows `HICON`.
#[cfg(target_os = "windows")]
fn make_glyph_icon(glyph: Glyph) -> windows::Win32::UI::WindowsAndMessaging::HICON {
    use windows::Win32::Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateBitmap, CreateDIBSection, DIB_RGB_COLORS,
        DeleteObject, HGDIOBJ,
    };
    use windows::Win32::UI::WindowsAndMessaging::{CreateIconIndirect, HICON, ICONINFO};

    const S: usize = 32;
    let mut bgra = vec![0u8; S * S * 4];

    let blend = |buf: &mut [u8], x: usize, y: usize, cov: f32| {
        if x >= S || y >= S || cov <= 0.0 {
            return;
        }
        let a = (cov.clamp(0.0, 1.0) * 245.0).round() as u8;
        let idx = (y * S + x) * 4;
        if a > buf[idx + 3] {
            // White glyph in BGRA (non-premultiplied / clean on dark taskbar preview).
            buf[idx] = 248;
            buf[idx + 1] = 248;
            buf[idx + 2] = 250;
            buf[idx + 3] = a;
        }
    };

    // 4x4 supersampling for crisp edges on every DPI.
    for y in 0..S {
        for x in 0..S {
            let mut hits = 0u32;
            for sy in 0..4 {
                for sx in 0..4 {
                    let px = x as f32 + (sx as f32 + 0.5) * 0.25;
                    let py = y as f32 + (sy as f32 + 0.5) * 0.25;
                    let inside = match glyph {
                        Glyph::Play => {
                            // Triangle pointing right, centered around (16, 16)
                            if (10.5..=23.5).contains(&px) {
                                let t = (px - 10.5) / 13.0;
                                let half = (1.0 - t) * 7.8;
                                (py - 16.0).abs() <= half
                            } else {
                                false
                            }
                        }
                        Glyph::Pause => {
                            ((9.5..=14.0).contains(&px) || (18.0..=22.5).contains(&px))
                                && (8.0..=24.0).contains(&py)
                        }
                        Glyph::Prev => {
                            let bar = (8.0..=11.0).contains(&px) && (8.5..=23.5).contains(&py);
                            let tri = if (12.0..=23.0).contains(&px) {
                                let t = (23.0 - px) / 11.0;
                                let half = (1.0 - t) * 7.2;
                                (py - 16.0).abs() <= half
                            } else {
                                false
                            };
                            bar || tri
                        }
                        Glyph::Next => {
                            let bar = (21.0..=24.0).contains(&px) && (8.5..=23.5).contains(&py);
                            let tri = if (9.0..=20.0).contains(&px) {
                                let t = (px - 9.0) / 11.0;
                                let half = (1.0 - t) * 7.2;
                                (py - 16.0).abs() <= half
                            } else {
                                false
                            };
                            bar || tri
                        }
                    };
                    if inside {
                        hits += 1;
                    }
                }
            }
            if hits > 0 {
                blend(&mut bgra, x, y, hits as f32 / 16.0);
            }
        }
    }

    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: S as i32,
            biHeight: -(S as i32), // top-down
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };

    unsafe {
        let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
        let Ok(hbm_color) = CreateDIBSection(None, &bmi, DIB_RGB_COLORS, &mut bits, None, 0) else {
            return HICON::default();
        };
        if !bits.is_null() {
            std::ptr::copy_nonoverlapping(bgra.as_ptr(), bits as *mut u8, bgra.len());
        }
        let mask_bytes = vec![0u8; (S * S) / 8];
        let hbm_mask = CreateBitmap(S as i32, S as i32, 1, 1, Some(mask_bytes.as_ptr() as *const _));
        let info = ICONINFO {
            fIcon: true.into(),
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: hbm_mask,
            hbmColor: hbm_color,
        };
        let icon = CreateIconIndirect(&info).unwrap_or_default();
        let _ = DeleteObject(HGDIOBJ(hbm_color.0));
        let _ = DeleteObject(HGDIOBJ(hbm_mask.0));
        icon
    }
}

#[cfg(not(target_os = "windows"))]
pub fn install(
    _hwnd_raw: usize,
    _tx: Sender<TrayCommand>,
    _wake_slot: UiWakeSlot,
    _snapshot: Arc<Mutex<TrayMenuSnapshot>>,
) {
}
