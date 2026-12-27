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
pub fn windows_version_string() -> String {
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
                let win_name = if info.dw_major_version == 10 && info.dw_build_number >= 22000 {
                    "Windows 11"
                } else if info.dw_major_version == 10 {
                    "Windows 10"
                } else {
                    "Windows"
                };
                return format!(
                    "{win_name} ({}.{}.{})",
                    info.dw_major_version, info.dw_minor_version, info.dw_build_number
                );
            }
        }
    }
    "Windows (unknown build)".to_string()
}

#[cfg(not(target_os = "windows"))]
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

/// Checks `HKCU\Software\Microsoft\Windows\CurrentVersion\Run\Rustsound` via native Win32 Registry API
/// (zero synchronous `reg.exe` subprocess spawns).
#[cfg(target_os = "windows")]
pub fn is_windows_autostart_enabled() -> bool {
    let subkey = win_reg::to_wide(r"Software\Microsoft\Windows\CurrentVersion\Run");
    let value_name = win_reg::to_wide("Rustsound");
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
        win_reg::RegCloseKey(hkey);
        status == win_reg::ERROR_SUCCESS && size > 0
    }
}

#[cfg(not(target_os = "windows"))]
pub fn is_windows_autostart_enabled() -> bool {
    false
}

/// Enables or disables autostart via native Win32 Registry API (`advapi32`).
#[cfg(target_os = "windows")]
pub fn set_windows_autostart(enabled: bool, start_minimized: bool) -> bool {
    let subkey = win_reg::to_wide(r"Software\Microsoft\Windows\CurrentVersion\Run");
    let value_name = win_reg::to_wide("Rustsound");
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
                win_reg::RegSetValueExW(
                    hkey,
                    value_name.as_ptr(),
                    0,
                    win_reg::REG_SZ,
                    wide_val.as_ptr().cast(),
                    byte_len,
                ) == win_reg::ERROR_SUCCESS
            } else {
                false
            }
        } else {
            let res = win_reg::RegDeleteValueW(hkey, value_name.as_ptr());
            res == win_reg::ERROR_SUCCESS || res == 2
        };
        win_reg::RegCloseKey(hkey);
        ok
    }
}

#[cfg(not(target_os = "windows"))]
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

/// Returns true when another application (game, browser video, etc.) occupies the full monitor.
#[cfg(target_os = "windows")]
pub fn is_other_app_fullscreen() -> bool {
    use windows_sys::Win32::Foundation::RECT;
    use windows_sys::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromWindow,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcessId;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetDesktopWindow, GetForegroundWindow, GetShellWindow, GetWindowRect,
        GetWindowThreadProcessId,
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
        let mut wr: RECT = std::mem::zeroed();
        if GetWindowRect(fg, &mut wr) == 0 {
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
        wr.left <= mr.left && wr.top <= mr.top && wr.right >= mr.right && wr.bottom >= mr.bottom
    }
}

#[cfg(not(target_os = "windows"))]
pub fn is_other_app_fullscreen() -> bool {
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
