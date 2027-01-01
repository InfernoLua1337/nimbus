#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod crash;
mod taskbar_thumbbar;
mod tray_menu;

use parking_lot::Mutex;
use rc_ui_core::{TrayCommand, TrayMenuSnapshot, UiWakeSlot, new_wake_slot, wake_ui};
use std::sync::Arc;
use std::sync::mpsc;
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

// High-resolution master logo (preserves exact aspect ratio when rendered to icons & taskbar)
const LOGO_HD_PNG: &[u8] = include_bytes!("../assets/logo_hd.png");

thread_local! {
    static LAST_PANIC_LOC: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}

fn panic_payload_message(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "non-string panic payload".to_string()
    }
}

fn is_graphics_related_error(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    [
        "window initialization",
        "open_window",
        "windowsplatform",
        "linuxplatform",
        "d3d11",
        "d3d_",
        "dxgi",
        "directx",
        "directcomposition",
        "wgpu",
        "vulkan",
        "wayland",
        "swapchain",
        "swap chain",
        "shader",
        "hlsl",
        "gpu",
        "adapter",
        "graphics",
        "renderer",
        "warp",
        "device removed",
        "device lost",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

fn is_graphics_panic_location(loc: &str) -> bool {
    let lower = loc.to_ascii_lowercase();
    [
        "gpui_renderer_d3d11",
        "gpui_renderer_wgpu",
        "gpui_platform_windows",
        "gpui_platform_linux",
        "directx_renderer",
        "directx_devices",
        "directx_atlas",
        "d3d11",
        "dxgi",
        "wgpu",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

fn crash_log_path() -> Option<std::path::PathBuf> {
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()));
    let dir = if let Some(ed) = exe_dir
        && ed.join("portable.flag").exists()
    {
        ed.join("data")
    } else {
        dirs::config_dir()?.join("Nimbus")
    };
    let _ = std::fs::create_dir_all(&dir);
    Some(dir.join("crash.log"))
}

fn rotate_log_if_needed(path: &std::path::Path, max_bytes: u64) {
    if std::fs::metadata(path).is_ok_and(|info| info.len() > max_bytes) {
        let backup = path.with_extension("log.old");
        let _ = std::fs::remove_file(&backup);
        if std::fs::rename(path, &backup).is_err() {
            let _ = std::fs::remove_file(path);
        }
    }
}

fn install_nimbus_crash_log_hook() {
    let prev = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let loc = info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
            .unwrap_or_else(|| "unknown location".to_string());
        LAST_PANIC_LOC.with(|slot| {
            *slot.borrow_mut() = Some(loc.clone());
        });
        if let Some(log_path) = crash_log_path() {
            rotate_log_if_needed(&log_path, 1024 * 1024);
            if let Ok(mut file) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(log_path)
            {
                use std::io::Write as _;
                let payload = panic_payload_message(info.payload());
                let bt = std::backtrace::Backtrace::force_capture();
                let _ = writeln!(
                    file,
                    "\n=== Nimbus Panic ===\nLocation: {loc}\nMessage: {payload}\nBacktrace:\n{bt}"
                );
            }
        }
        prev(info);
    }));
}

fn main() {
    crash::install_crash_hook();
    install_nimbus_crash_log_hook();
    let _ = tracing_subscriber::fmt()
        // A GUI launch can inherit closed console pipes. Logging must not panic
        // on a second write to stderr when the primary writer is gone.
        .log_internal_errors(false)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("warn")),
        )
        .try_init();

    let args: Vec<String> = std::env::args().skip(1).collect();
    let start_minimized = args.iter().any(|a| a == "--minimized");
    let warp_mode = args.iter().any(|arg| arg == "--safe-warp");
    let safe_mode = warp_mode || args.iter().any(|arg| arg == "--safe");
    let stage = if warp_mode { "WARP" } else if safe_mode { "safe" } else { "normal" };
    startup_log(stage, "Starting UI");
    let events: Vec<rc_core::ipc::IpcLinkEvent> = args
        .iter()
        .filter_map(|arg| extract_inbox_event(arg))
        .collect();

    let _instance_guard = match acquire_single_instance(&events) {
        Some(guard) => guard,
        None => return,
    };
    if !args.iter().any(|arg| arg == "--startup-retry") {
        queue_inbox_events(&events);
    }

    #[cfg(all(feature = "gpui-ui", target_os = "windows"))]
    {
        // Configure GPUI graphics flags BEFORE spawning the system tray worker thread so
        // `std::env::set_var` executes strictly while the process is single-threaded.
        if safe_mode || warp_mode {
            // SAFETY: No background threads have been spawned yet in `main()`.
            unsafe {
                std::env::set_var("GPUI_DISABLE_DIRECT_COMPOSITION", "1");
            }
        }
        if warp_mode {
            // SAFETY: No background threads have been spawned yet in `main()`.
            unsafe {
                std::env::set_var("NIMBUS_GPUI_WARP", "1");
            }
        }
    }

    tray_menu::enable_win_dark_menus();

    let wake_slot = new_wake_slot();
    let tray_snapshot: Arc<Mutex<TrayMenuSnapshot>> =
        Arc::new(Mutex::new(TrayMenuSnapshot::default()));
    let (tray_tx, tray_rx) = mpsc::channel::<TrayCommand>();
    let decoded_logo = image::load_from_memory(LOGO_HD_PNG).ok().map(Arc::new);
    let _tray_guard = setup_system_tray(
        tray_tx.clone(),
        wake_slot.clone(),
        tray_snapshot.clone(),
        decoded_logo.as_deref(),
    );
    spawn_window_icon_setter(tray_tx, wake_slot.clone(), tray_snapshot.clone(), decoded_logo);

    #[cfg(feature = "gpui-ui")]
    let run_result: Result<Result<(), String>, Box<dyn std::any::Any + Send>> = {
        let opts = rc_gpui::GpuiLaunchOptions {
            start_minimized: start_minimized && _tray_guard.is_some(),
            safe_mode,
            warp_mode,
            tray_rx: Some(tray_rx),
            tray_snapshot: tray_snapshot.clone(),
            wake_slot: wake_slot.clone(),
        };
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            rc_gpui::run_gpui_app(opts).map_err(|e| format!("{e:#}"))
        }))
    };

    #[cfg(not(feature = "gpui-ui"))]
    compile_error!("Enable the `gpui-ui` feature on `rc-app`.");

    match run_result {
        Ok(Ok(())) => {}
        other => {
            let (reason, is_panic, is_graphics_failure) = match &other {
                Ok(Err(e)) => (e.clone(), false, is_graphics_related_error(e)),
                Err(payload) => {
                    let msg = panic_payload_message(payload.as_ref());
                    let loc = LAST_PANIC_LOC.with(|slot| slot.borrow_mut().take());
                    let gfx = is_graphics_related_error(&msg)
                        || loc.as_deref().is_some_and(is_graphics_panic_location);
                    let details = match loc.as_deref() {
                        Some(l) => format!("PANIC at {l}: {msg}"),
                        None => format!("PANIC: {msg}"),
                    };
                    (details, true, gfx)
                }
                Ok(Ok(())) => unreachable!(),
            };
            startup_log(stage, &reason);
            if !is_graphics_failure {
                let ru = rc_ui_core::i18n::detect_system_locale_code() == "ru";
                let startup_log_path = std::env::temp_dir().join("Nimbus-Startup.log");
                let crash_path = crash_log_path();
                let extra_log = if is_panic {
                    if let Some(cp) = crash_path {
                        if ru {
                            format!("\nЖурнал падения: {}", cp.display())
                        } else {
                            format!("\nCrash log: {}", cp.display())
                        }
                    } else {
                        String::new()
                    }
                } else {
                    String::new()
                };
                let title = if is_panic {
                    if ru {
                        "Внутренняя ошибка Nimbus (не связана с видеокартой):"
                    } else {
                        "Internal Nimbus error (unrelated to GPU):"
                    }
                } else if ru {
                    "Не удалось запустить Nimbus:"
                } else {
                    "Failed to start Nimbus:"
                };
                let log_label = if ru { "Журнал" } else { "Log" };
                show_startup_error(&format!(
                    "{title}\n\n{reason}\n\n{log_label}: {}{extra_log}",
                    startup_log_path.display()
                ));
                std::process::exit(1);
            }
            if !warp_mode {
                let next_stage = if safe_mode { "--safe-warp" } else { "--safe" };
                // Event loop permits one instance per process.
                drop(_tray_guard);
                drop(_instance_guard);
                match std::env::current_exe().and_then(|exe| {
                    std::process::Command::new(exe)
                        .args(args.iter().filter(|arg| {
                            !matches!(arg.as_str(), "--safe" | "--safe-warp" | "--startup-retry")
                        }))
                        .arg(next_stage)
                        .arg("--startup-retry")
                        .spawn()
                }) {
                    Ok(_) => return,
                    Err(error) => {
                        let ru = rc_ui_core::i18n::detect_system_locale_code() == "ru";
                        let startup_log_path = std::env::temp_dir().join("Nimbus-Startup.log");
                        show_startup_error(&if ru {
                            format!(
                                "Не удалось запустить режим совместимости: {error}\n\nЖурнал: {}",
                                startup_log_path.display()
                            )
                        } else {
                            format!(
                                "Failed to start compatibility mode: {error}\n\nLog: {}",
                                startup_log_path.display()
                            )
                        });
                    }
                }
            } else {
                let ru = rc_ui_core::i18n::detect_system_locale_code() == "ru";
                let startup_log_path = std::env::temp_dir().join("Nimbus-Startup.log");
                show_startup_error(&if ru {
                    format!(
                        "Не удалось открыть окно Nimbus через программный рендерер.\n\n{reason}\n\nЖурнал: {}",
                        startup_log_path.display()
                    )
                } else {
                    format!(
                        "Failed to open the Nimbus window with the software renderer.\n\n{reason}\n\nLog: {}",
                        startup_log_path.display()
                    )
                });
            }
            std::process::exit(1);
        }
    }
}

fn startup_log(stage: &str, message: &str) {
    use std::io::Write;
    let path = std::env::temp_dir().join("Nimbus-Startup.log");
    rotate_log_if_needed(&path, 256 * 1024);
    if let Ok(mut log) = std::fs::OpenOptions::new().append(true).create(true).open(path) {
        let _ = writeln!(log, "[{stage}] {message}");
    }
}

fn show_startup_error(message: &str) {
    #[cfg(target_os = "windows")]
    {
        use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW};
        let text: Vec<u16> = message.encode_utf16().chain([0]).collect();
        let title: Vec<u16> = "Nimbus".encode_utf16().chain([0]).collect();
        unsafe {
            MessageBoxW(
                std::ptr::null_mut(),
                text.as_ptr(),
                title.as_ptr(),
                MB_OK | MB_ICONERROR,
            );
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        eprintln!("Nimbus error: {message}");
    }
}

#[cfg(target_os = "windows")]
struct SingleInstanceGuard(isize);

#[cfg(target_os = "windows")]
impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        if self.0 != 0 {
            unsafe {
                let _ =
                    windows_sys::Win32::Foundation::CloseHandle(self.0 as *mut std::ffi::c_void);
            }
        }
    }
}

#[cfg(not(target_os = "windows"))]
struct SingleInstanceGuard(Option<std::path::PathBuf>);

#[cfg(not(target_os = "windows"))]
impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        if let Some(path) = self.0.take() {
            let _ = std::fs::remove_file(path);
        }
    }
}

fn percent_decode(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'+' {
            out.push(b' ');
            i += 1;
        } else if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (
                (bytes[i + 1] as char).to_digit(16),
                (bytes[i + 2] as char).to_digit(16),
            )
        {
            out.push(((hi << 4) | lo) as u8);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Accepts direct `https://soundcloud.com/...` URLs, `nimbus://open?url=...`,
/// and `nimbus://jam?code=NMB-XXX` (or `nimbus://jam/NMB-XXX`) room invite links.
fn extract_inbox_event(raw: &str) -> Option<rc_core::ipc::IpcLinkEvent> {
    let trimmed = raw.trim();
    if rc_core::ipc::is_soundcloud_url(trimmed) {
        return Some(rc_core::ipc::IpcLinkEvent::SoundCloudUrl(
            trimmed.to_string(),
        ));
    }
    let rest = trimmed
        .strip_prefix("nimbus://")
        .or_else(|| trimmed.strip_prefix("NIMBUS://"))?;
    let (route, rest_after_route) = match rest.split_once('?') {
        Some((r, q)) => (r.trim_end_matches('/').to_ascii_lowercase(), Some(q)),
        None => (rest.to_ascii_lowercase(), None),
    };
    if route == "theme" || route.starts_with("theme/") {
        let candidate = if let Some(q) = rest_after_route {
            q.split('&')
                .find_map(|pair| pair.split_once('=').filter(|(k, _)| *k == "code").map(|(_, v)| v))
                .map(percent_decode)?
        } else {
            rest.split_once('/')?.1.to_string()
        };
        return rc_core::ipc::normalize_theme_code(&candidate)
            .map(rc_core::ipc::IpcLinkEvent::ThemeImport);
    }
    if route == "jam" || route.starts_with("jam/") {
        let candidate = if let Some(q) = rest_after_route {
            q.split('&')
                .find_map(|pair| pair.split_once('=').filter(|(k, _)| *k == "code").map(|(_, v)| v))
                .map(percent_decode)?
        } else {
            rest.split_once('/')?.1.to_string()
        };
        return rc_core::ipc::normalize_jam_code(&candidate)
            .map(rc_core::ipc::IpcLinkEvent::JamJoin);
    }
    let query = rest_after_route?;
    for pair in query.split('&') {
        if let Some((k, v)) = pair.split_once('=')
            && k == "url"
        {
            let decoded = percent_decode(v);
            if rc_core::ipc::is_soundcloud_url(&decoded) {
                return Some(rc_core::ipc::IpcLinkEvent::SoundCloudUrl(decoded));
            }
        }
    }
    None
}

fn queue_inbox_events(events: &[rc_core::ipc::IpcLinkEvent]) {
    for ev in events {
        let res = match ev {
            rc_core::ipc::IpcLinkEvent::SoundCloudUrl(url) => {
                rc_core::ipc::queue_soundcloud_url(url)
            }
            rc_core::ipc::IpcLinkEvent::JamJoin(code) => rc_core::ipc::queue_jam_code(code),
            rc_core::ipc::IpcLinkEvent::ThemeImport(code) => rc_core::ipc::queue_theme_code(code),
        };
        if res.is_err() {
            let ru = rc_ui_core::i18n::detect_system_locale_code() == "ru";
            show_startup_error(if ru {
                "Не удалось передать ссылку в Nimbus."
            } else {
                "Failed to pass the link to Nimbus."
            });
        }
    }
}

/// Ensures only one Nimbus instance runs at a time; focuses the existing window and forwards URLs if already open.
#[cfg(target_os = "windows")]
fn acquire_single_instance(events: &[rc_core::ipc::IpcLinkEvent]) -> Option<SingleInstanceGuard> {
    use windows_sys::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError};
    use windows_sys::Win32::System::Threading::CreateMutexW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        FindWindowW, SW_RESTORE, SW_SHOW, SetForegroundWindow, ShowWindow,
    };

    let mutex_name: Vec<u16> = "Local\\Nimbus_SingleInstance_Mutex_v1\0"
        .encode_utf16()
        .collect();
    unsafe {
        let handle = CreateMutexW(std::ptr::null(), 1, mutex_name.as_ptr());
        if handle.is_null() {
            let ru = rc_ui_core::i18n::detect_system_locale_code() == "ru";
            show_startup_error(if ru {
                "Не удалось создать блокировку экземпляра Nimbus. Повтори запуск."
            } else {
                "Failed to create the Nimbus instance lock. Please try launching again."
            });
            return None;
        }
        if GetLastError() == ERROR_ALREADY_EXISTS {
            queue_inbox_events(events);
            let title_nimbus: Vec<u16> = "Nimbus\0".encode_utf16().collect();
            let hwnd = FindWindowW(std::ptr::null(), title_nimbus.as_ptr());
            if !hwnd.is_null() {
                let _ = ShowWindow(hwnd, SW_SHOW);
                let _ = ShowWindow(hwnd, SW_RESTORE);
                let _ = SetForegroundWindow(hwnd);
            }
            let _ = windows_sys::Win32::Foundation::CloseHandle(handle);
            return None;
        }
        Some(SingleInstanceGuard(handle as isize))
    }
}

#[cfg(unix)]
fn acquire_single_instance(events: &[rc_core::ipc::IpcLinkEvent]) -> Option<SingleInstanceGuard> {
    use std::io::Write;
    use std::os::unix::net::{UnixListener, UnixStream};

    let base = std::env::var_os("XDG_RUNTIME_DIR")
        .filter(|v| !v.is_empty())
        .map(std::path::PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let sock_path = base.join("nimbus-single-instance.sock");

    if sock_path.exists() {
        if let Ok(mut stream) = UnixStream::connect(&sock_path) {
            queue_inbox_events(events);
            let _ = stream.write_all(b"W");
            return None;
        }
        let _ = std::fs::remove_file(&sock_path);
    }

    match UnixListener::bind(&sock_path) {
        Ok(listener) => {
            let _ = std::thread::Builder::new()
                .name("rc-single-instance".to_string())
                .spawn(move || {
                    for _ in listener.incoming().flatten() {
                        // Inbox events are drained automatically by the UI loop.
                    }
                });
            Some(SingleInstanceGuard(Some(sock_path)))
        }
        Err(_) => Some(SingleInstanceGuard(None)),
    }
}

/// Resizes a pre-decoded Nimbus app icon cleanly for tray/taskbar icons (avoids 3x 1024x1024 PNG decodes).
fn resize_badge_rgba(img: &image::DynamicImage, target_sz: u32) -> Vec<u8> {
    img.resize_exact(target_sz, target_sz, image::imageops::FilterType::Lanczos3)
        .to_rgba8()
        .into_raw()
}

/// Converts RGBA pixels into a 32-bit alpha Windows `HICON`.
#[cfg(target_os = "windows")]
unsafe fn create_hicon_from_rgba(rgba: &[u8], w: i32, h: i32) -> *mut std::ffi::c_void {
    use windows_sys::Win32::Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateBitmap, CreateDIBSection, DIB_RGB_COLORS,
        DeleteObject,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{CreateIconIndirect, ICONINFO};

    let mut bmi: BITMAPINFO = unsafe { std::mem::zeroed() };
    bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
    bmi.bmiHeader.biWidth = w;
    // Negative height creates a top-down DIB matching image row order.
    bmi.bmiHeader.biHeight = -h;
    bmi.bmiHeader.biPlanes = 1;
    bmi.bmiHeader.biBitCount = 32;
    bmi.bmiHeader.biCompression = BI_RGB;

    let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
    let hbm_color = unsafe {
        CreateDIBSection(
            std::ptr::null_mut(),
            &bmi,
            DIB_RGB_COLORS,
            &mut bits,
            std::ptr::null_mut(),
            0,
        )
    };
    if hbm_color.is_null() || bits.is_null() {
        return std::ptr::null_mut();
    }

    let px_count = (w * h) as usize;
    let dst = unsafe { std::slice::from_raw_parts_mut(bits as *mut u8, px_count * 4) };
    for i in 0..px_count {
        let s = i * 4;
        // Windows HICON uses BGRA channel order.
        dst[s] = rgba[s + 2];
        dst[s + 1] = rgba[s + 1];
        dst[s + 2] = rgba[s];
        dst[s + 3] = rgba[s + 3];
    }

    let hbm_mask = unsafe { CreateBitmap(w, h, 1, 1, std::ptr::null()) };
    if hbm_mask.is_null() {
        unsafe {
            DeleteObject(hbm_color);
        }
        return std::ptr::null_mut();
    }

    let ii = ICONINFO {
        fIcon: 1,
        xHotspot: 0,
        yHotspot: 0,
        hbmMask: hbm_mask,
        hbmColor: hbm_color,
    };
    let hicon = unsafe { CreateIconIndirect(&ii) };
    unsafe {
        DeleteObject(hbm_color);
        DeleteObject(hbm_mask);
    }
    hicon
}

/// Applies the full-color multi-size Nimbus icon to the main window (`ICON_SMALL` + `ICON_BIG`)
/// via `WM_SETICON` once the GPUI window is registered, ensuring crisp titlebar, taskbar, and Alt+Tab icons.
#[cfg(target_os = "windows")]
fn spawn_window_icon_setter(
    tray_tx: mpsc::Sender<TrayCommand>,
    wake_slot: UiWakeSlot,
    tray_snapshot: Arc<Mutex<TrayMenuSnapshot>>,
    decoded_logo: Option<Arc<image::DynamicImage>>,
) {
    let _ = std::thread::Builder::new()
        .name("rc-window-icon".to_string())
        .spawn(move || {
            use windows_sys::Win32::UI::WindowsAndMessaging::{
                FindWindowW, GetSystemMetrics, GetWindowThreadProcessId, ICON_BIG, ICON_SMALL,
                SM_CXICON, SM_CXSMICON, SendMessageW, WM_SETICON,
            };

            let title: Vec<u16> = "Nimbus\0".encode_utf16().collect();
            let my_pid = std::process::id();
            let mut target_hwnd = std::ptr::null_mut();

            for _ in 0..80 {
                let hwnd = unsafe { FindWindowW(std::ptr::null(), title.as_ptr()) };
                if !hwnd.is_null() {
                    let mut pid = 0u32;
                    unsafe {
                        GetWindowThreadProcessId(hwnd, &mut pid);
                    }
                    if pid == my_pid {
                        target_hwnd = hwnd;
                        break;
                    }
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            if target_hwnd.is_null() {
                return;
            }

            let big_sz = unsafe { GetSystemMetrics(SM_CXICON) }.clamp(32, 256) as u32;
            let sm_sz = unsafe { GetSystemMetrics(SM_CXSMICON) }.clamp(16, 64) as u32;

            if let Some(ref logo) = decoded_logo {
                let big_rgba = resize_badge_rgba(logo, big_sz);
                let hicon_big = unsafe { create_hicon_from_rgba(&big_rgba, big_sz as i32, big_sz as i32) };
                if !hicon_big.is_null() {
                    unsafe {
                        SendMessageW(target_hwnd, WM_SETICON, ICON_BIG as usize, hicon_big as isize);
                    }
                }
                let sm_rgba = resize_badge_rgba(logo, sm_sz);
                let hicon_sm = unsafe { create_hicon_from_rgba(&sm_rgba, sm_sz as i32, sm_sz as i32) };
                if !hicon_sm.is_null() {
                    unsafe {
                        SendMessageW(target_hwnd, WM_SETICON, ICON_SMALL as usize, hicon_sm as isize);
                    }
                }
            }
            // Release the decoded 1024x1024 image immediately after icons are applied.
            drop(decoded_logo);
            taskbar_thumbbar::install(target_hwnd as usize, tray_tx, wake_slot, tray_snapshot);
        });
}

#[cfg(not(target_os = "windows"))]
fn spawn_window_icon_setter(
    _tray_tx: mpsc::Sender<TrayCommand>,
    _wake_slot: UiWakeSlot,
    _tray_snapshot: Arc<Mutex<TrayMenuSnapshot>>,
    _decoded_logo: Option<Arc<image::DynamicImage>>,
) {
}

#[cfg(target_os = "windows")]
fn setup_system_tray(
    tx: mpsc::Sender<TrayCommand>,
    wake_slot: UiWakeSlot,
    tray_snapshot: Arc<Mutex<TrayMenuSnapshot>>,
    decoded_logo: Option<&image::DynamicImage>,
) -> Option<TrayIcon> {
    let icon = decoded_logo.and_then(|img| {
        let rgba = resize_badge_rgba(img, 64);
        Icon::from_rgba(rgba, 64, 64).ok()
    });
    let icon = icon?;

    let Ok(tray) = TrayIconBuilder::new()
        .with_tooltip("Nimbus")
        .with_icon(icon)
        .build()
    else {
        return None;
    };

    // Event-driven TrayIconEvent listener:
    // - Left click / double click: open Nimbus window
    // - Right click: open custom obsidian-dark + orange owner-drawn Nimbus tray menu!
    let _ = std::thread::Builder::new()
        .name("rc-tray-click".to_string())
        .spawn(move || {
            let tray_ev_rx = TrayIconEvent::receiver();
            while let Ok(ev) = tray_ev_rx.recv() {
                match ev {
                    TrayIconEvent::DoubleClick { .. }
                    | TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    } => {
                        let _ = tx.send(TrayCommand::ShowWindow);
                        wake_ui(&wake_slot);
                    }
                    TrayIconEvent::Click {
                        button: MouseButton::Right,
                        button_state: MouseButtonState::Up,
                        ..
                    } => {
                        tray_menu::show_dark_tray_menu(&tx, &wake_slot, tray_snapshot.clone());
                    }
                    _ => {}
                }
            }
        });

    Some(tray)
}

#[cfg(not(target_os = "windows"))]
fn setup_system_tray(
    tx: mpsc::Sender<TrayCommand>,
    wake_slot: UiWakeSlot,
    tray_snapshot: Arc<Mutex<TrayMenuSnapshot>>,
    decoded_logo: Option<&image::DynamicImage>,
) -> Option<TrayIcon> {
    use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};

    let icon = decoded_logo
        .and_then(|img| Icon::from_rgba(resize_badge_rgba(img, 64), 64, 64).ok())?;
    let ru = tray_snapshot.lock().is_russian;
    let menu = Menu::new();
    let item_open = MenuItem::new(if ru { "Открыть Nimbus" } else { "Open Nimbus" }, true, None);
    let item_play = MenuItem::new(
        if ru { "Воспроизвести / Пауза" } else { "Play / Pause" },
        true,
        None,
    );
    let item_prev = MenuItem::new(if ru { "Предыдущий" } else { "Previous" }, true, None);
    let item_next = MenuItem::new(if ru { "Следующий" } else { "Next" }, true, None);
    let item_like = MenuItem::new(if ru { "Нравится" } else { "Like" }, true, None);
    let item_quit = MenuItem::new(if ru { "Выход" } else { "Quit" }, true, None);
    let sep1 = PredefinedMenuItem::separator();
    let sep2 = PredefinedMenuItem::separator();
    let _ = menu.append_items(&[
        &item_open,
        &sep1,
        &item_play,
        &item_prev,
        &item_next,
        &item_like,
        &sep2,
        &item_quit,
    ]);

    let id_open = item_open.id().clone();
    let id_play = item_play.id().clone();
    let id_prev = item_prev.id().clone();
    let id_next = item_next.id().clone();
    let id_like = item_like.id().clone();
    let id_quit = item_quit.id().clone();

    let tray = TrayIconBuilder::new()
        .with_tooltip("Nimbus")
        .with_icon(icon)
        .with_menu(Box::new(menu))
        .build()
        .ok()?;

    let tx_click = tx.clone();
    let wake_click = wake_slot.clone();
    let _ = std::thread::Builder::new()
        .name("rc-tray-click".to_string())
        .spawn(move || {
            let tray_ev_rx = TrayIconEvent::receiver();
            while let Ok(ev) = tray_ev_rx.recv() {
                if matches!(
                    ev,
                    TrayIconEvent::DoubleClick { .. }
                        | TrayIconEvent::Click {
                            button: MouseButton::Left,
                            button_state: MouseButtonState::Up,
                            ..
                        }
                ) {
                    let _ = tx_click.send(TrayCommand::ShowWindow);
                    wake_ui(&wake_click);
                }
            }
        });

    let _ = std::thread::Builder::new()
        .name("rc-tray-menu".to_string())
        .spawn(move || {
            let menu_rx = MenuEvent::receiver();
            while let Ok(ev) = menu_rx.recv() {
                let cmd = if ev.id == id_open {
                    Some(TrayCommand::ShowWindow)
                } else if ev.id == id_play {
                    Some(TrayCommand::TogglePlayPause)
                } else if ev.id == id_prev {
                    Some(TrayCommand::PrevTrack)
                } else if ev.id == id_next {
                    Some(TrayCommand::NextTrack)
                } else if ev.id == id_like {
                    Some(TrayCommand::LikeCurrentTrack)
                } else if ev.id == id_quit {
                    Some(TrayCommand::Quit)
                } else {
                    None
                };
                if let Some(cmd) = cmd {
                    let _ = tx.send(cmd);
                    wake_ui(&wake_slot);
                }
            }
        });

    Some(tray)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn graphics_error_classifier_skips_ui_layout_panics() {
        let msg = "min > max, or either was NaN. min = 200.0, max = 164.8";
        let loc = "crates/rc-gpui/src/views/shell.rs:722:10";
        assert!(!is_graphics_related_error(msg));
        assert!(!is_graphics_panic_location(loc));
        assert!(!is_graphics_related_error("database disk image is malformed"));
    }

    #[test]
    fn graphics_error_classifier_matches_real_gpu_failures() {
        assert!(is_graphics_related_error(
            "GPUI window initialization failed: DXGI_ERROR_DEVICE_REMOVED"
        ));
        assert!(is_graphics_related_error(
            "GPUI WindowsPlatform initialization failed: error"
        ));
        assert!(is_graphics_panic_location(
            "vendor/gpui_renderer_d3d11/src/directx_devices.rs:155:10"
        ));
        assert!(is_graphics_panic_location(
            "crates/gpui_platform_windows/src/window.rs:42:5"
        ));
    }

    #[test]
    fn panic_payload_message_extracts_str_and_string() {
        let s: &str = "layout boom";
        let owned = String::from("owned boom");
        let other: i32 = 42;
        assert_eq!(panic_payload_message(&s), "layout boom");
        assert_eq!(panic_payload_message(&owned), "owned boom");
        assert_eq!(panic_payload_message(&other), "non-string panic payload");
    }
}
