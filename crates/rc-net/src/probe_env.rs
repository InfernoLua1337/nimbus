//! Read-only network environment detector (DPI tools, VPN/proxy apps, proxy env vars).
//! Never modifies system settings or spawns blocking subprocesses.

#[derive(Debug, Clone, Default)]
pub struct NetEnvInfo {
    pub dpi_tools: Vec<String>,
    pub vpn_tools: Vec<String>,
    pub env_proxy_set: bool,
}

impl NetEnvInfo {
    pub fn summary(&self) -> String {
        let mut parts = Vec::new();
        if !self.dpi_tools.is_empty() {
            parts.push(format!("dpi=[{}]", self.dpi_tools.join(",")));
        }
        if !self.vpn_tools.is_empty() {
            parts.push(format!("vpn=[{}]", self.vpn_tools.join(",")));
        }
        if self.env_proxy_set {
            parts.push("env_proxy=yes".to_string());
        }
        if parts.is_empty() {
            "clean".to_string()
        } else {
            parts.join(" ")
        }
    }
}

const DPI_PROCESS_NAMES: &[&str] = &[
    "winws",
    "winws1",
    "winws2",
    "zapret",
    "goodbyedpi",
    "byedpi",
    "ciadpi",
    "nfqws",
    "nfqws2",
    "tpws",
    "dvtws",
    "spoofdpi",
];

const VPN_PROCESS_NAMES: &[&str] = &[
    "sing-box",
    "xray",
    "v2ray",
    "nekoray",
    "nekobox",
    "hiddify",
    "clash",
    "mihomo",
    "wireguard",
    "amneziawg",
    "amneziavpn",
    "openvpn",
    "outline",
    "happ",
    "v2rayn",
];

fn match_tool(proc_name: &str, patterns: &[&str]) -> Option<String> {
    let lower = proc_name.to_ascii_lowercase();
    let stem = lower.strip_suffix(".exe").unwrap_or(&lower);
    patterns
        .iter()
        .find(|&&p| stem == p || stem.starts_with(&format!("{p}-")) || stem.starts_with(&format!("{p}_")))
        .map(|&p| p.to_string())
}

fn push_unique(list: &mut Vec<String>, item: String) {
    if !list.contains(&item) {
        list.push(item);
    }
}

fn env_proxy_configured() -> bool {
    ["HTTPS_PROXY", "https_proxy", "HTTP_PROXY", "http_proxy", "ALL_PROXY", "all_proxy"]
        .iter()
        .any(|k| std::env::var(k).is_ok_and(|v| !v.trim().is_empty()))
}

/// Performs a fast, non-blocking snapshot of running DPI/VPN tools and proxy env vars.
pub fn detect_net_env() -> NetEnvInfo {
    let mut info = NetEnvInfo {
        env_proxy_set: env_proxy_configured(),
        ..Default::default()
    };
    for name in list_process_names() {
        if let Some(tool) = match_tool(&name, DPI_PROCESS_NAMES) {
            push_unique(&mut info.dpi_tools, tool);
        }
        if let Some(tool) = match_tool(&name, VPN_PROCESS_NAMES) {
            push_unique(&mut info.vpn_tools, tool);
        }
    }
    info.dpi_tools.sort();
    info.vpn_tools.sort();
    info
}

#[cfg(windows)]
fn list_process_names() -> Vec<String> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };

    let mut names = Vec::new();
    // SAFETY: Standard Win32 ToolHelp32 snapshot; handle is always closed before return.
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == INVALID_HANDLE_VALUE {
            return names;
        }
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        if Process32FirstW(snap, &mut entry) != 0 {
            loop {
                let len = entry
                    .szExeFile
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(entry.szExeFile.len());
                if len > 0 {
                    names.push(String::from_utf16_lossy(&entry.szExeFile[..len]));
                }
                if Process32NextW(snap, &mut entry) == 0 {
                    break;
                }
            }
        }
        CloseHandle(snap);
    }
    names
}

#[cfg(target_os = "linux")]
fn list_process_names() -> Vec<String> {
    let mut names = Vec::new();
    let Ok(rd) = std::fs::read_dir("/proc") else {
        return names;
    };
    for entry in rd.flatten() {
        let file = entry.file_name();
        let Some(s) = file.to_str() else {
            continue;
        };
        if !s.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        if let Ok(comm) = std::fs::read_to_string(entry.path().join("comm")) {
            let trimmed = comm.trim();
            if !trimmed.is_empty() {
                names.push(trimmed.to_string());
            }
        }
    }
    names
}

#[cfg(not(any(windows, target_os = "linux")))]
fn list_process_names() -> Vec<String> {
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_known_dpi_and_vpn_process_names() {
        assert_eq!(match_tool("winws.exe", DPI_PROCESS_NAMES).as_deref(), Some("winws"));
        assert_eq!(match_tool("GoodbyeDPI.EXE", DPI_PROCESS_NAMES).as_deref(), Some("goodbyedpi"));
        assert_eq!(match_tool("sing-box.exe", VPN_PROCESS_NAMES).as_deref(), Some("sing-box"));
        assert_eq!(match_tool("chrome.exe", DPI_PROCESS_NAMES), None);
        assert_eq!(match_tool("notepad.exe", VPN_PROCESS_NAMES), None);
    }

    #[test]
    fn summary_formats_clean_and_populated_states() {
        assert_eq!(NetEnvInfo::default().summary(), "clean");
        let populated = NetEnvInfo {
            dpi_tools: vec!["winws".into()],
            vpn_tools: vec!["sing-box".into()],
            env_proxy_set: true,
        };
        assert_eq!(populated.summary(), "dpi=[winws] vpn=[sing-box] env_proxy=yes");
    }
}
