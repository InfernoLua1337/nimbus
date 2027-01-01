//! UI-agnostic Windows system helpers shared by both egui and GPUI frontends
//! (monitor refresh rate, Windows version string, native Win32 Registry autostart).

#[cfg(target_os = "windows")]
pub fn monitor_refresh_hz(hwnd: isize) -> u32 {
    use windows_sys::Win32::Graphics::Gdi::{
        DEVMODEW, ENUM_CURRENT_SETTINGS, EnumDisplaySettingsW, GetMonitorInfoW,
        MONITOR_DEFAULTTOPRIMARY, MONITORINFOEXW, MonitorFromWindow,
    };
    unsafe {
        let mut dm: DEVMODEW = std::mem::zeroed();
        dm.dmSize = std::mem::size_of::<DEVMODEW>() as u16;
        if hwnd != 0 {
            let hmon = MonitorFromWindow(hwnd as _, MONITOR_DEFAULTTOPRIMARY);
            if !hmon.is_null() {
                let mut info: MONITORINFOEXW = std::mem::zeroed();
                info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
                if GetMonitorInfoW(hmon, &mut info.monitorInfo as *mut _ as *mut _) != 0
                    && EnumDisplaySettingsW(
                        info.szDevice.as_ptr(),
                        ENUM_CURRENT_SETTINGS,
                        &mut dm,
                    ) != 0
                    && dm.dmDisplayFrequency > 1
                {
                    return dm.dmDisplayFrequency.clamp(30, 360);
                }
            }
        }
        if EnumDisplaySettingsW(std::ptr::null(), ENUM_CURRENT_SETTINGS, &mut dm) != 0
            && dm.dmDisplayFrequency > 1
        {
            return dm.dmDisplayFrequency.clamp(30, 360);
        }
    }
    60
}

#[cfg(not(target_os = "windows"))]
pub fn monitor_refresh_hz(_hwnd: isize) -> u32 {
    60
}

#[cfg(target_os = "windows")]
fn windows_version_tuple() -> Option<(u32, u32, u32)> {
    use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
    #[repr(C)]
    struct RtlOsVersionInfoW {
        dw_os_version_info_size: u32,
        dw_major_version: u32,
        dw_minor_version: u32,
        dw_build_number: u32,
        dw_platform_id: u32,
        sz_csd_version: [u16; 128],
    }
    type RtlGetVersionFn = unsafe extern "system" fn(*mut RtlOsVersionInfoW) -> i32;
    unsafe {
        let ntdll: Vec<u16> = "ntdll.dll\0".encode_utf16().collect();
        let hmod = GetModuleHandleW(ntdll.as_ptr());
        if !hmod.is_null()
            && let Some(proc_fn) = GetProcAddress(hmod, c"RtlGetVersion".as_ptr().cast())
        {
            let rtl_get_version: RtlGetVersionFn = std::mem::transmute(proc_fn);
            let mut info: RtlOsVersionInfoW = std::mem::zeroed();
            info.dw_os_version_info_size = std::mem::size_of::<RtlOsVersionInfoW>() as u32;
            if rtl_get_version(&mut info) == 0 {
                return Some((info.dw_major_version, info.dw_minor_version, info.dw_build_number));
            }
        }
    }
    None
}

/// Returns true on Windows 11 (build >= 22000). Cached once via `OnceLock`.
/// Used to avoid Windows 10's notoriously laggy DWM `ACCENT_ENABLE_ACRYLICBLURBEHIND`.
pub fn is_windows_11() -> bool {
    #[cfg(target_os = "windows")]
    {
        static IS_WIN11: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *IS_WIN11.get_or_init(|| {
            windows_version_tuple()
                .is_some_and(|(maj, _, build)| maj > 10 || (maj == 10 && build >= 22000))
        })
    }
    #[cfg(not(target_os = "windows"))]
    {
        false
    }
}

#[cfg(target_os = "windows")]
pub fn windows_version_string() -> String {
    if let Some((maj, min, build)) = windows_version_tuple() {
        let win_name = if maj == 10 && build >= 22000 {
            "Windows 11"
        } else if maj == 10 {
            "Windows 10"
        } else {
            "Windows"
        };
        return format!("{win_name} ({maj}.{min}.{build})");
    }
    "Windows (unknown build)".to_string()
}

#[cfg(target_os = "linux")]
pub fn windows_version_string() -> String {
    if let Ok(content) = std::fs::read_to_string("/etc/os-release") {
        for line in content.lines() {
            if let Some(val) = line.strip_prefix("PRETTY_NAME=") {
                let cleaned = val.trim().trim_matches('"').trim_matches('\'');
                if !cleaned.is_empty() {
                    return cleaned.to_string();
                }
            }
        }
    }
    "Linux".to_string()
}

#[cfg(not(any(target_os = "windows", target_os = "linux")))]
pub fn windows_version_string() -> String {
    std::env::consts::OS.to_string()
}

#[cfg(target_os = "windows")]
mod win_reg {
    pub const HKEY_CURRENT_USER: isize = -2147483647isize;
    pub const KEY_QUERY_VALUE: u32 = 0x0001;
    pub const KEY_SET_VALUE: u32 = 0x0002;
    pub const REG_SZ: u32 = 1;
    pub const ERROR_SUCCESS: i32 = 0;

    #[link(name = "advapi32")]
    unsafe extern "system" {
        pub fn RegOpenKeyExW(
            hkey: isize,
            lp_sub_key: *const u16,
            ul_options: u32,
            sam_desired: u32,
            phk_result: *mut isize,
        ) -> i32;
        pub fn RegQueryValueExW(
            hkey: isize,
            lp_value_name: *const u16,
            lp_reserved: *mut u32,
            lp_type: *mut u32,
            lp_data: *mut u8,
            lpcb_data: *mut u32,
        ) -> i32;
        pub fn RegSetValueExW(
            hkey: isize,
            lp_value_name: *const u16,
            reserved: u32,
            dw_type: u32,
            lp_data: *const u8,
            cb_data: u32,
        ) -> i32;
        pub fn RegDeleteValueW(hkey: isize, lp_value_name: *const u16) -> i32;
        pub fn RegCloseKey(hkey: isize) -> i32;
    }

    pub fn to_wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }
}

/// Checks `HKCU\Software\Microsoft\Windows\CurrentVersion\Run\Nimbus` (or legacy `Rustsound`)
/// via native Win32 Registry API (zero synchronous `reg.exe` subprocess spawns).
#[cfg(target_os = "windows")]
pub fn is_windows_autostart_enabled() -> bool {
    let subkey = win_reg::to_wide(r"Software\Microsoft\Windows\CurrentVersion\Run");
    let mut hkey: isize = 0;
    unsafe {
        if win_reg::RegOpenKeyExW(
            win_reg::HKEY_CURRENT_USER,
            subkey.as_ptr(),
            0,
            win_reg::KEY_QUERY_VALUE,
            &mut hkey,
        ) != win_reg::ERROR_SUCCESS
        {
            return false;
        }
        let mut found = false;
        for name in ["Nimbus", "Rustsound"] {
            let value_name = win_reg::to_wide(name);
            let mut reg_type: u32 = 0;
            let mut size: u32 = 0;
            let status = win_reg::RegQueryValueExW(
                hkey,
                value_name.as_ptr(),
                std::ptr::null_mut(),
                &mut reg_type,
                std::ptr::null_mut(),
                &mut size,
            );
            if status == win_reg::ERROR_SUCCESS && size > 0 {
                found = true;
                break;
            }
        }
        win_reg::RegCloseKey(hkey);
        found
    }
}

#[cfg(target_os = "linux")]
fn linux_autostart_path() -> Option<std::path::PathBuf> {
    let config_dir = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(std::path::PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join(".config")))?;
    Some(config_dir.join("autostart").join("nimbus.desktop"))
}

#[cfg(target_os = "linux")]
pub fn is_windows_autostart_enabled() -> bool {
    let Some(path) = linux_autostart_path() else {
        return false;
    };
    std::fs::read_to_string(path)
        .map(|s| !s.lines().any(|l| l.trim() == "Hidden=true"))
        .unwrap_or(false)
}

#[cfg(not(any(target_os = "windows", target_os = "linux")))]
pub fn is_windows_autostart_enabled() -> bool {
    false
}

/// Enables or disables autostart via native Win32 Registry API (`advapi32`),
/// automatically migrating away from legacy `Rustsound` registry entries.
#[cfg(target_os = "windows")]
pub fn set_windows_autostart(enabled: bool, start_minimized: bool) -> bool {
    let subkey = win_reg::to_wide(r"Software\Microsoft\Windows\CurrentVersion\Run");
    let value_name = win_reg::to_wide("Nimbus");
    let legacy_name = win_reg::to_wide("Rustsound");
    let mut hkey: isize = 0;
    unsafe {
        if win_reg::RegOpenKeyExW(
            win_reg::HKEY_CURRENT_USER,
            subkey.as_ptr(),
            0,
            win_reg::KEY_SET_VALUE,
            &mut hkey,
        ) != win_reg::ERROR_SUCCESS
        {
            return false;
        }
        let ok = if enabled {
            if let Ok(exe) = std::env::current_exe() {
                let cmd = if start_minimized {
                    format!("\"{}\" --minimized", exe.display())
                } else {
                    format!("\"{}\"", exe.display())
                };
                let wide_val = win_reg::to_wide(&cmd);
                let byte_len = (wide_val.len() * std::mem::size_of::<u16>()) as u32;
                let wrote = win_reg::RegSetValueExW(
                    hkey,
                    value_name.as_ptr(),
                    0,
                    win_reg::REG_SZ,
                    wide_val.as_ptr().cast(),
                    byte_len,
                ) == win_reg::ERROR_SUCCESS;
                if wrote {
                    let _ = win_reg::RegDeleteValueW(hkey, legacy_name.as_ptr());
                }
                wrote
            } else {
                false
            }
        } else {
            let res = win_reg::RegDeleteValueW(hkey, value_name.as_ptr());
            let _ = win_reg::RegDeleteValueW(hkey, legacy_name.as_ptr());
            res == win_reg::ERROR_SUCCESS || res == 2
        };
        win_reg::RegCloseKey(hkey);
        ok
    }
}

#[cfg(target_os = "linux")]
pub fn set_windows_autostart(enabled: bool, start_minimized: bool) -> bool {
    let Some(path) = linux_autostart_path() else {
        return false;
    };
    if !enabled {
        return match std::fs::remove_file(&path) {
            Ok(()) => true,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => true,
            Err(_) => false,
        };
    }
    let Ok(exe) = std::env::current_exe() else {
        return false;
    };
    if let Some(parent) = path.parent()
        && std::fs::create_dir_all(parent).is_err()
    {
        return false;
    }
    let exec_line = if start_minimized {
        format!("\"{}\" --minimized", exe.display())
    } else {
        format!("\"{}\"", exe.display())
    };
    let desktop = format!(
        "[Desktop Entry]\nType=Application\nName=Nimbus\nComment=Nimbus SoundCloud Player\nExec={exec_line}\nIcon=nimbus\nTerminal=false\nCategories=AudioVideo;Audio;Music;Player;\nX-GNOME-Autostart-enabled=true\n"
    );
    std::fs::write(&path, desktop).is_ok()
}

#[cfg(not(any(target_os = "windows", target_os = "linux")))]
pub fn set_windows_autostart(_enabled: bool, _start_minimized: bool) -> bool {
    false
}

/// Primary monitor width in logical-ish pixels (falls back to 1920.0).
#[cfg(target_os = "windows")]
pub fn primary_screen_width_px() -> f32 {
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSCREEN};
    let w = unsafe { GetSystemMetrics(SM_CXSCREEN) };
    if w > 320 { w as f32 } else { 1920.0 }
}

#[cfg(not(target_os = "windows"))]
pub fn primary_screen_width_px() -> f32 {
    1920.0
}

/// Returns true when the foreground window belongs to the current process.
#[cfg(target_os = "windows")]
pub fn is_current_process_foreground() -> bool {
    use windows_sys::Win32::System::Threading::GetCurrentProcessId;
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};
    unsafe {
        let fg = GetForegroundWindow();
        if fg.is_null() {
            return false;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(fg, &mut pid);
        pid == GetCurrentProcessId()
    }
}

#[cfg(not(target_os = "windows"))]
pub fn is_current_process_foreground() -> bool {
    true
}

/// Returns true when another application (exclusive or borderless fullscreen game like Dota 2,
/// F11 browser video, etc.) genuinely fills the entire monitor's client area, excluding Nimbus
/// itself, the Windows desktop, File Explorer windows, taskbar shell windows, and maximized
/// desktop windows.
#[cfg(target_os = "windows")]
pub fn is_other_app_fullscreen() -> bool {
    use windows_sys::Win32::Foundation::{POINT, RECT};
    use windows_sys::Win32::Graphics::Gdi::{
        ClientToScreen, GetMonitorInfoW, MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromWindow,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcessId;
    use windows_sys::Win32::UI::Shell::{
        QUNS_RUNNING_D3D_FULL_SCREEN, QUERY_USER_NOTIFICATION_STATE,
        SHQueryUserNotificationState,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetClassNameW, GetClientRect, GetDesktopWindow, GetForegroundWindow, GetShellWindow,
        GetWindowRect, GetWindowThreadProcessId, IsZoomed,
    };
    unsafe {
        let fg = GetForegroundWindow();
        if fg.is_null() || fg == GetDesktopWindow() || fg == GetShellWindow() {
            return false;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(fg, &mut pid);
        if pid == GetCurrentProcessId() {
            return false;
        }
        let mut buf = [0u16; 64];
        let len = GetClassNameW(fg, buf.as_mut_ptr(), buf.len() as i32);
        if len > 0 {
            let cls = String::from_utf16_lossy(&buf[..len as usize]);
            if matches!(
                cls.as_str(),
                "Progman"
                    | "WorkerW"
                    | "Shell_TrayWnd"
                    | "Shell_SecondaryTrayWnd"
                    | "CabinetWClass"
                    | "ExploreWClass"
                    | "TaskListThumbnailWnd"
                    | "Windows.UI.Core.CoreWindow"
            ) {
                return false;
            }
        }
        let mut quns: QUERY_USER_NOTIFICATION_STATE = 0;
        if SHQueryUserNotificationState(&mut quns) == 0 && quns == QUNS_RUNNING_D3D_FULL_SCREEN {
            return true;
        }
        let mut cr: RECT = std::mem::zeroed();
        if GetClientRect(fg, &mut cr) == 0 {
            return false;
        }
        let mut origin = POINT { x: 0, y: 0 };
        if ClientToScreen(fg, &mut origin) == 0 {
            return false;
        }
        let hmon = MonitorFromWindow(fg, MONITOR_DEFAULTTOPRIMARY);
        if hmon.is_null() {
            return false;
        }
        let mut mi: MONITORINFO = std::mem::zeroed();
        mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(hmon, &mut mi) == 0 {
            return false;
        }
        let mr = mi.rcMonitor;
        // Normal maximized windows with an auto-hidden taskbar still carry an outward DWM frame
        // (e.g. `wr.left == -8`), whereas borderless fullscreen games (including Dota 2/SDL_app,
        // which keep `WS_CAPTION` set) sit flush on the monitor rect with `IsZoomed == 0`.
        if IsZoomed(fg) != 0 {
            let mut wr: RECT = std::mem::zeroed();
            if GetWindowRect(fg, &mut wr) != 0 && wr.left < mr.left - 2 && wr.top < mr.top - 2 {
                return false;
            }
        }
        let cl = origin.x;
        let ct = origin.y;
        let cright = origin.x + cr.right;
        let cbottom = origin.y + cr.bottom;
        cl <= mr.left + 1 && ct <= mr.top + 1 && cright >= mr.right - 1 && cbottom >= mr.bottom - 1
    }
}

#[cfg(not(target_os = "windows"))]
pub fn is_other_app_fullscreen() -> bool {
    false
}

/// Detects fullscreen games / exclusive D3D / borderless fullscreen foreground apps via
/// `SHQueryUserNotificationState` combined with foreground monitor geometry check.
#[cfg(target_os = "windows")]
pub fn is_fullscreen_game_active() -> bool {
    use windows_sys::Win32::UI::Shell::{
        QUNS_BUSY, QUNS_RUNNING_D3D_FULL_SCREEN, QUERY_USER_NOTIFICATION_STATE,
        SHQueryUserNotificationState,
    };
    if is_current_process_foreground() || is_desktop_foreground() {
        return false;
    }
    let mut state: QUERY_USER_NOTIFICATION_STATE = 0;
    let hr = unsafe { SHQueryUserNotificationState(&mut state) };
    if hr == 0 {
        if state == QUNS_RUNNING_D3D_FULL_SCREEN {
            return true;
        }
        if state == QUNS_BUSY {
            return is_other_app_fullscreen();
        }
    }
    is_other_app_fullscreen()
}

#[cfg(not(target_os = "windows"))]
pub fn is_fullscreen_game_active() -> bool {
    false
}

/// Applies `WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST` to a floating overlay window
/// matched by its Win32 window title so clicks never steal keyboard/mouse focus from games/browsers.
#[cfg(target_os = "windows")]
pub fn make_window_noactivate_topmost(title: &str) -> bool {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        FindWindowW, GWL_EXSTYLE, GetWindowLongPtrW, HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOMOVE,
        SWP_NOSIZE, SetWindowLongPtrW, SetWindowPos, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
        WS_EX_TOPMOST,
    };
    let wide: Vec<u16> = OsStr::new(title).encode_wide().chain(Some(0)).collect();
    unsafe {
        let hwnd = FindWindowW(std::ptr::null(), wide.as_ptr());
        if hwnd.is_null() {
            return false;
        }
        let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let desired = ex | (WS_EX_NOACTIVATE as isize) | (WS_EX_TOOLWINDOW as isize) | (WS_EX_TOPMOST as isize);
        if ex != desired {
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, desired);
        }
        SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
        true
    }
}

#[cfg(not(target_os = "windows"))]
pub fn make_window_noactivate_topmost(_title: &str) -> bool {
    false
}

/// Returns `true` ONLY when the Windows Desktop (`Progman` or `WorkerW`) or Taskbar (`Shell_TrayWnd`)
/// is the active foreground window — hides the Dynamic Island inside ALL browsers, apps, games, and Nimbus.
#[cfg(target_os = "windows")]
pub fn is_desktop_foreground() -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetClassNameW, GetForegroundWindow};
    unsafe {
        let fg = GetForegroundWindow();
        if fg.is_null() {
            return true;
        }
        let mut buf = [0u16; 64];
        let len = GetClassNameW(fg, buf.as_mut_ptr(), buf.len() as i32);
        if len <= 0 {
            return false;
        }
        let cls = String::from_utf16_lossy(&buf[..len as usize]);
        matches!(cls.as_str(), "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd")
    }
}

#[cfg(not(target_os = "windows"))]
pub fn is_desktop_foreground() -> bool {
    false
}

#[cfg(target_os = "windows")]
pub fn is_window_minimized(hwnd: isize) -> bool {
    if hwnd == 0 {
        return false;
    }
    use windows_sys::Win32::UI::WindowsAndMessaging::IsIconic;
    unsafe { IsIconic(hwnd as _) != 0 }
}

#[cfg(not(target_os = "windows"))]
pub fn is_window_minimized(_hwnd: isize) -> bool {
    false
}

#[cfg(target_os = "windows")]
pub fn is_window_maximized(hwnd: isize) -> bool {
    if hwnd == 0 {
        return false;
    }
    use windows_sys::Win32::UI::WindowsAndMessaging::IsZoomed;
    unsafe { IsZoomed(hwnd as _) != 0 }
}

#[cfg(not(target_os = "windows"))]
pub fn is_window_maximized(_hwnd: isize) -> bool {
    false
}

/// Returns physical window rect `[x, y, width, height]` if valid.
#[cfg(target_os = "windows")]
pub fn window_rect_physical(hwnd: isize) -> Option<[i32; 4]> {
    if hwnd == 0 {
        return None;
    }
    use windows_sys::Win32::Foundation::RECT;
    use windows_sys::Win32::UI::WindowsAndMessaging::GetWindowRect;
    unsafe {
        let mut rc: RECT = std::mem::zeroed();
        if GetWindowRect(hwnd as _, &mut rc) == 0 {
            return None;
        }
        let w = rc.right - rc.left;
        let h = rc.bottom - rc.top;
        if w > 0 && h > 0 {
            Some([rc.left, rc.top, w, h])
        } else {
            None
        }
    }
}

#[cfg(not(target_os = "windows"))]
pub fn window_rect_physical(_hwnd: isize) -> Option<[i32; 4]> {
    None
}

#[cfg(target_os = "windows")]
pub fn maximize_window(hwnd: isize) {
    if hwnd == 0 {
        return;
    }
    use windows_sys::Win32::UI::WindowsAndMessaging::{SW_MAXIMIZE, ShowWindowAsync};
    unsafe {
        let _ = ShowWindowAsync(hwnd as _, SW_MAXIMIZE);
    }
}

#[cfg(not(target_os = "windows"))]
pub fn maximize_window(_hwnd: isize) {}

/// Restores resizable frame style bits (`WS_THICKFRAME | WS_MAXIMIZEBOX | WS_MINIMIZEBOX`)
/// so manual edge/corner resizing continues to work after exiting fullscreen.
#[cfg(target_os = "windows")]
pub fn ensure_window_resizable(hwnd: isize) {
    if hwnd == 0 {
        return;
    }
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GWL_STYLE, GetWindowLongPtrW, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
        SWP_NOZORDER, SetWindowLongPtrW, SetWindowPos, WS_MAXIMIZEBOX, WS_MINIMIZEBOX,
        WS_THICKFRAME,
    };
    unsafe {
        let style = GetWindowLongPtrW(hwnd as _, GWL_STYLE);
        let desired =
            style | (WS_THICKFRAME as isize) | (WS_MAXIMIZEBOX as isize) | (WS_MINIMIZEBOX as isize);
        if style != desired {
            SetWindowLongPtrW(hwnd as _, GWL_STYLE, desired);
            let _ = SetWindowPos(
                hwnd as _,
                std::ptr::null_mut(),
                0,
                0,
                0,
                0,
                SWP_FRAMECHANGED | SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER,
            );
        }
    }
}

#[cfg(not(target_os = "windows"))]
pub fn ensure_window_resizable(_hwnd: isize) {}

#[cfg(target_os = "windows")]
pub fn is_window_visible(hwnd: isize) -> bool {
    if hwnd == 0 {
        return true;
    }
    use windows_sys::Win32::UI::WindowsAndMessaging::IsWindowVisible;
    // SAFETY: `IsWindowVisible` safely inspects a window handle.
    unsafe { IsWindowVisible(hwnd as _) != 0 }
}

#[cfg(not(target_os = "windows"))]
pub fn is_window_visible(_hwnd: isize) -> bool {
    true
}

/// Returns `true` when DWM has cloaked the window (e.g., it lives on another virtual desktop).
#[cfg(target_os = "windows")]
pub fn is_window_cloaked(hwnd: isize) -> bool {
    if hwnd == 0 {
        return false;
    }
    use windows_sys::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
    let mut cloaked: u32 = 0;
    // SAFETY: `cloaked` is valid writable stack memory of size `sizeof::<u32>()`.
    let hr = unsafe {
        DwmGetWindowAttribute(
            hwnd as _,
            DWMWA_CLOAKED as u32,
            (&raw mut cloaked).cast(),
            std::mem::size_of::<u32>() as u32,
        )
    };
    hr == 0 && cloaked != 0
}

#[cfg(not(target_os = "windows"))]
pub fn is_window_cloaked(_hwnd: isize) -> bool {
    false
}

/// Returns `true` when the window cannot be seen on screen (hidden to tray, minimized, or DWM-cloaked).
pub fn is_window_effectively_hidden(hwnd: isize) -> bool {
    !is_window_visible(hwnd) || is_window_minimized(hwnd) || is_window_cloaked(hwnd)
}

/// Returns physical client area size `[width, height]` if valid.
#[cfg(target_os = "windows")]
pub fn window_client_size_physical(hwnd: isize) -> Option<[u32; 2]> {
    if hwnd == 0 {
        return None;
    }
    use windows_sys::Win32::Foundation::RECT;
    use windows_sys::Win32::UI::WindowsAndMessaging::GetClientRect;
    // SAFETY: `rc` is valid writable stack memory passed to `GetClientRect`.
    unsafe {
        let mut rc: RECT = std::mem::zeroed();
        if GetClientRect(hwnd as _, &mut rc) == 0 {
            return None;
        }
        let w = rc.right - rc.left;
        let h = rc.bottom - rc.top;
        if w > 0 && h > 0 {
            Some([w as u32, h as u32])
        } else {
            None
        }
    }
}

#[cfg(not(target_os = "windows"))]
pub fn window_client_size_physical(_hwnd: isize) -> Option<[u32; 2]> {
    None
}

/// Hides the window to the system tray (`SW_HIDE`) without terminating the process.
#[cfg(target_os = "windows")]
pub fn hide_window_to_tray(hwnd: isize) {
    if hwnd == 0 {
        return;
    }
    use windows_sys::Win32::UI::WindowsAndMessaging::{SW_HIDE, ShowWindow};
    // SAFETY: `ShowWindow(SW_HIDE)` hides the caller's live window handle.
    unsafe {
        let _ = ShowWindow(hwnd as _, SW_HIDE);
    }
}

#[cfg(not(target_os = "windows"))]
pub fn hide_window_to_tray(_hwnd: isize) {}

/// Restores a maximized/fullscreen window to a normal resizable windowed rect (or centered default 1200x780).
#[cfg(target_os = "windows")]
pub fn restore_window_to_rect(hwnd: isize, saved_rect: Option<[i32; 4]>) {
    if hwnd == 0 {
        return;
    }
    use windows_sys::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GWL_STYLE, GetWindowLongPtrW, IsIconic, IsZoomed, SW_RESTORE, SWP_FRAMECHANGED,
        SWP_NOACTIVATE, SWP_NOZORDER, SetWindowLongPtrW, SetWindowPos, ShowWindow,
        WS_MAXIMIZEBOX, WS_MINIMIZEBOX, WS_THICKFRAME,
    };
    unsafe {
        if IsZoomed(hwnd as _) != 0 || IsIconic(hwnd as _) != 0 {
            let _ = ShowWindow(hwnd as _, SW_RESTORE);
        }
        let style = GetWindowLongPtrW(hwnd as _, GWL_STYLE);
        let desired =
            style | (WS_THICKFRAME as isize) | (WS_MAXIMIZEBOX as isize) | (WS_MINIMIZEBOX as isize);
        if style != desired {
            SetWindowLongPtrW(hwnd as _, GWL_STYLE, desired);
        }

        let mut mi: MONITORINFO = std::mem::zeroed();
        mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        let hmon = MonitorFromWindow(hwnd as _, MONITOR_DEFAULTTONEAREST);
        let work = if !hmon.is_null() && GetMonitorInfoW(hmon, &mut mi) != 0 {
            mi.rcWork
        } else {
            windows_sys::Win32::Foundation::RECT {
                left: 0,
                top: 0,
                right: 1920,
                bottom: 1080,
            }
        };
        let work_w = (work.right - work.left).max(600);
        let work_h = (work.bottom - work.top).max(400);

        let [x, y, w, h] = match saved_rect {
            Some([sx, sy, sw, sh])
                if sw >= 400
                    && sh >= 140
                    && (sw < work_w - 4 || sh < work_h - 4) =>
            {
                let cw = sw.clamp(400, work_w);
                let ch = sh.clamp(140, work_h);
                let cx = sx.clamp(work.left, (work.right - cw).max(work.left));
                let cy = sy.clamp(work.top, (work.bottom - ch).max(work.top));
                [cx, cy, cw, ch]
            }
            _ => {
                let cw = 1200.min((work_w as f32 * 0.88) as i32).max(400);
                let ch = 780.min((work_h as f32 * 0.88) as i32).max(140);
                let cx = work.left + (work_w - cw) / 2;
                let cy = work.top + (work_h - ch) / 2;
                [cx, cy, cw, ch]
            }
        };

        let _ = SetWindowPos(
            hwnd as _,
            std::ptr::null_mut(),
            x,
            y,
            w,
            h,
            SWP_FRAMECHANGED | SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
}

#[cfg(not(target_os = "windows"))]
pub fn restore_window_to_rect(_hwnd: isize, _saved_rect: Option<[i32; 4]>) {}

/// Restores a window (including from minimized or hidden-to-tray state) and brings it to the
/// foreground reliably on Windows, even when invoked from a `WS_EX_NOACTIVATE` overlay thread.
#[cfg(target_os = "windows")]
pub fn restore_and_focus_window(hwnd: isize) {
    if hwnd == 0 {
        return;
    }
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        BringWindowToTop, GetForegroundWindow, GetWindowThreadProcessId, IsIconic, IsWindow,
        IsWindowVisible, SW_RESTORE, SW_SHOW, SetForegroundWindow, ShowWindow,
    };
    unsafe {
        let target = hwnd as HWND;
        if IsWindow(target) == 0 {
            return;
        }
        if IsWindowVisible(target) == 0 {
            let _ = ShowWindow(target, SW_SHOW);
        }
        if IsIconic(target) != 0 {
            let _ = ShowWindow(target, SW_RESTORE);
        } else {
            let _ = ShowWindow(target, SW_SHOW);
        }
        let fg = GetForegroundWindow();
        let fg_tid = if !fg.is_null() {
            GetWindowThreadProcessId(fg, std::ptr::null_mut())
        } else {
            0
        };
        let cur_tid = GetCurrentThreadId();
        let target_tid = GetWindowThreadProcessId(target, std::ptr::null_mut());
        let attach_fg = fg_tid != 0 && fg_tid != cur_tid;
        let attach_tgt = target_tid != 0 && target_tid != cur_tid && target_tid != fg_tid;
        if attach_fg {
            let _ = AttachThreadInput(cur_tid, fg_tid, 1);
        }
        if attach_tgt {
            let _ = AttachThreadInput(cur_tid, target_tid, 1);
        }
        let _ = BringWindowToTop(target);
        let _ = SetForegroundWindow(target);
        if attach_tgt {
            let _ = AttachThreadInput(cur_tid, target_tid, 0);
        }
        if attach_fg {
            let _ = AttachThreadInput(cur_tid, fg_tid, 0);
        }
    }
}

#[cfg(not(target_os = "windows"))]
pub fn restore_and_focus_window(_hwnd: isize) {}

/// Advises Windows to trim dormant pages from the process working set (e.g. when hidden to tray).
/// Safe and non-destructive: pages are transparently faulted back in if accessed later.
#[cfg(target_os = "windows")]
pub fn trim_process_working_set() {
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, SetProcessWorkingSetSize};
    // SAFETY: Passing `usize::MAX` for both min and max is the documented Win32 idiom
    // equivalent to `EmptyWorkingSet` on the current process pseudo-handle.
    unsafe {
        let _ = SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
    }
}

#[cfg(not(target_os = "windows"))]
pub fn trim_process_working_set() {}

/// Initiates a native Windows OS window drag (with Aero Snap support) from a custom client titlebar.
/// Uses `PostMessageW(WM_SYSCOMMAND, SC_MOVE | HTCAPTION)` so GPUI finishes dispatching `WM_LBUTTONDOWN`
/// and releases its `RefCell` borrows before Windows enters the modal move loop.
#[cfg(target_os = "windows")]
pub fn start_window_drag(hwnd: isize) {
    if hwnd == 0 {
        return;
    }
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::ReleaseCapture;
    use windows_sys::Win32::UI::WindowsAndMessaging::{PostMessageW, SC_MOVE, WM_SYSCOMMAND};
    unsafe {
        let _ = ReleaseCapture();
        let _ = PostMessageW(hwnd as _, WM_SYSCOMMAND, (SC_MOVE | 0x0002) as usize, 0);
    }
}

#[cfg(not(target_os = "windows"))]
pub fn start_window_drag(_hwnd: isize) {}
