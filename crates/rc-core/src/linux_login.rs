//! Native Linux built-in SoundCloud sign-in via an isolated Chromium-family browser window
//! controlled over loopback Chrome DevTools Protocol (CDP).
//!
//! Zero extra native build dependencies (no WebKitGTK/GTK headers required). Supports Nimbus's
//! proxy / PAC anti-block bridge and captures `HttpOnly` `oauth_token` cookies strictly for
//! `soundcloud.com` / `secure.soundcloud.com`.

use crate::auth::{
    BrowserLoginStage, SOUNDCLOUD_SIGNIN_URL, is_strict_soundcloud_cookie_domain,
    parse_oauth_token_input,
};
use anyhow::{Result, anyhow};
use futures_util::{SinkExt, StreamExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use tokio_tungstenite::tungstenite::Message;

const CHROMIUM_CANDIDATES: &[&str] = &[
    "google-chrome",
    "google-chrome-stable",
    "chromium",
    "chromium-browser",
    "brave",
    "brave-browser",
    "microsoft-edge",
    "microsoft-edge-stable",
    "vivaldi",
    "vivaldi-stable",
    "thorium-browser",
    "ungoogled-chromium",
    "opera",
];

const EXTRA_PATHS: &[&str] = &[
    "/usr/bin/google-chrome-stable",
    "/usr/bin/google-chrome",
    "/usr/bin/chromium",
    "/usr/bin/chromium-browser",
    "/usr/bin/brave-browser",
    "/usr/bin/brave",
    "/usr/bin/microsoft-edge-stable",
    "/usr/bin/microsoft-edge",
    "/usr/bin/vivaldi-stable",
    "/usr/bin/vivaldi",
    "/opt/google/chrome/google-chrome",
    "/opt/brave.com/brave/brave-browser",
    "/opt/microsoft/msedge/microsoft-edge",
    "/snap/bin/chromium",
];

pub(crate) enum LinuxLoginError {
    /// No Chromium-family browser is installed or failed to launch CDP.
    RuntimeUnavailable(anyhow::Error),
    /// User closed the window, cancelled, timed out, or verification failed.
    Aborted(anyhow::Error),
}

fn is_executable_file(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path)
        .map(|m| m.is_file() && (m.permissions().mode() & 0o111 != 0))
        .unwrap_or(false)
}

/// Finds the first available Chromium-family browser executable on Linux.
pub fn find_chromium_browser() -> Option<PathBuf> {
    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            for bin in CHROMIUM_CANDIDATES {
                let candidate = dir.join(bin);
                if is_executable_file(&candidate) {
                    return Some(candidate);
                }
            }
        }
    }
    for abs in EXTRA_PATHS {
        let p = Path::new(abs);
        if is_executable_file(p) {
            return Some(p.to_path_buf());
        }
    }
    None
}

/// Returns `true` when a Chromium-based browser suitable for isolated sign-in is installed.
pub fn is_chromium_available() -> bool {
    find_chromium_browser().is_some()
}

struct TempProfileDir(PathBuf);

impl TempProfileDir {
    fn create() -> Result<Self> {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "nimbus-signin-{}-{stamp}-{seq}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
        }
        Ok(Self(dir))
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempProfileDir {
    fn drop(&mut self) {
        let dir = self.0.clone();
        if std::fs::remove_dir_all(&dir).is_ok() || !dir.exists() {
            return;
        }
        std::thread::spawn(move || {
            for _ in 0..20 {
                std::thread::sleep(Duration::from_millis(200));
                if std::fs::remove_dir_all(&dir).is_ok() || !dir.exists() {
                    break;
                }
            }
        });
    }
}

/// Ensures the spawned isolated browser process is terminated if login finishes or is aborted.
struct BrowserChildGuard {
    child: Child,
}

impl BrowserChildGuard {
    fn has_exited(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(Some(_)) | Err(_))
    }

    fn terminate(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for BrowserChildGuard {
    fn drop(&mut self) {
        self.terminate();
    }
}

/// Validates and parses Chromium's `DevToolsActivePort` file into a strictly loopback `ws://127.0.0.1` URL.
fn parse_devtools_active_port(raw: &str) -> Option<String> {
    let mut lines = raw.lines().map(str::trim).filter(|l| !l.is_empty());
    let port: u16 = lines.next()?.parse().ok()?;
    if port == 0 {
        return None;
    }
    let path = lines.next()?;
    if !path.starts_with("/devtools/browser/") || path.contains(['?', '#', ' ', '\r', '\n']) {
        return None;
    }
    Some(format!("ws://127.0.0.1:{port}{path}"))
}

async fn wait_for_devtools_ws_url(
    profile_dir: &Path,
    child: &mut BrowserChildGuard,
) -> Result<String, LinuxLoginError> {
    let port_file = profile_dir.join("DevToolsActivePort");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    loop {
        if child.has_exited() {
            return Err(LinuxLoginError::Aborted(anyhow!(
                "Окно браузера закрылось до инициализации входа."
            )));
        }
        if let Ok(text) = std::fs::read_to_string(&port_file)
            && let Some(ws_url) = parse_devtools_active_port(&text)
        {
            return Ok(ws_url);
        }
        if tokio::time::Instant::now() >= deadline {
            return Err(LinuxLoginError::RuntimeUnavailable(anyhow!(
                "Не удалось подключиться к окну входа Chromium (DevToolsActivePort не создан)"
            )));
        }
        tokio::time::sleep(Duration::from_millis(120)).await;
    }
}

fn extract_oauth_token_from_cdp_cookies(value: &serde_json::Value) -> Option<String> {
    let cookies = value.get("result")?.get("cookies")?.as_array()?;
    let mut fallback: Option<String> = None;
    for cookie in cookies {
        let name = cookie.get("name").and_then(|v| v.as_str()).unwrap_or("");
        if name != "oauth_token" {
            continue;
        }
        let domain = cookie.get("domain").and_then(|v| v.as_str()).unwrap_or("");
        if !is_strict_soundcloud_cookie_domain(domain) {
            continue;
        }
        let raw_val = cookie.get("value").and_then(|v| v.as_str()).unwrap_or("");
        let Some(parsed) = parse_oauth_token_input(raw_val) else {
            continue;
        };
        let norm_domain = domain.trim().trim_start_matches('.').to_ascii_lowercase();
        if norm_domain == "soundcloud.com" {
            return Some(parsed);
        }
        if fallback.is_none() {
            fallback = Some(parsed);
        }
    }
    fallback
}

/// Opens an isolated Chromium app window pointing to `https://soundcloud.com/signin`,
/// polls `Storage.getCookies` via loopback CDP until a valid `oauth_token` appears,
/// and invokes `confirm(token)` while keeping the window open until verification succeeds.
pub(crate) async fn login_via_chromium<T, F, Fut, S>(
    proxy_args: Vec<String>,
    on_stage: &mut S,
    confirm: &mut F,
) -> Result<T, LinuxLoginError>
where
    F: FnMut(String) -> Fut,
    Fut: std::future::Future<Output = Result<T>>,
    S: FnMut(BrowserLoginStage),
{
    let browser = find_chromium_browser().ok_or_else(|| {
        LinuxLoginError::RuntimeUnavailable(anyhow!(
            "Не найден Chromium-браузер (chromium, google-chrome, brave, microsoft-edge, vivaldi)."
        ))
    })?;
    let profile_dir = TempProfileDir::create().map_err(|e| {
        LinuxLoginError::RuntimeUnavailable(anyhow!(
            "Не удалось создать временный профиль для входа: {e}"
        ))
    })?;

    let mut cmd = Command::new(&browser);
    cmd.arg(format!("--user-data-dir={}", profile_dir.path().display()))
        .arg(format!("--app={SOUNDCLOUD_SIGNIN_URL}"))
        .arg("--window-size=540,760")
        .arg("--new-window")
        .arg("--remote-debugging-port=0")
        .arg("--remote-debugging-address=127.0.0.1")
        .arg("--no-first-run")
        .arg("--no-default-browser-check")
        .arg("--disable-extensions")
        .arg("--disable-sync")
        .arg("--disable-background-networking")
        .arg("--disable-features=Translate")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    for arg in proxy_args {
        cmd.arg(arg);
    }

    let child = cmd.spawn().map_err(|e| {
        LinuxLoginError::RuntimeUnavailable(anyhow!(
            "Не удалось запустить {}: {e}",
            browser.display()
        ))
    })?;
    let mut guard = BrowserChildGuard { child };

    let ws_url = wait_for_devtools_ws_url(profile_dir.path(), &mut guard).await?;
    let (mut ws, _) = tokio::time::timeout(
        Duration::from_secs(10),
        tokio_tungstenite::connect_async(&ws_url),
    )
    .await
    .map_err(|_| {
        LinuxLoginError::RuntimeUnavailable(anyhow!("Таймаут подключения к окну входа Chromium"))
    })?
    .map_err(|e| {
        LinuxLoginError::RuntimeUnavailable(anyhow!("Ошибка WebSocket CDP при входе: {e}"))
    })?;

    on_stage(BrowserLoginStage::WaitingForSignIn);

    let deadline = tokio::time::Instant::now() + Duration::from_secs(300);
    let mut req_id: u64 = 1;
    let mut last_attempt: Option<(String, tokio::time::Instant)> = None;
    let mut last_error: Option<anyhow::Error> = None;

    loop {
        if guard.has_exited() {
            return Err(LinuxLoginError::Aborted(last_error.unwrap_or_else(|| {
                anyhow!("Окно входа закрыто до подтверждения входа.")
            })));
        }
        if tokio::time::Instant::now() >= deadline {
            return Err(LinuxLoginError::Aborted(last_error.unwrap_or_else(|| {
                anyhow!("Время ожидания входа истекло (5 минут). Попробуй снова.")
            })));
        }

        let id = req_id;
        req_id = req_id.wrapping_add(1);
        let payload = serde_json::json!({
            "id": id,
            "method": "Storage.getCookies",
            "params": {}
        })
        .to_string();
        if ws.send(Message::Text(payload.into())).await.is_err() {
            return Err(LinuxLoginError::Aborted(last_error.unwrap_or_else(|| {
                anyhow!("Окно входа закрыто до подтверждения входа.")
            })));
        }

        // Wait for matching CDP response (skipping any async events).
        let response_deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        let mut found_token: Option<String> = None;
        while tokio::time::Instant::now() < response_deadline {
            let msg = tokio::time::timeout_at(response_deadline, ws.next()).await;
            match msg {
                Ok(Some(Ok(Message::Text(text)))) => {
                    if let Ok(json) = serde_json::from_str::<serde_json::Value>(&text)
                        && json.get("id").and_then(|v| v.as_u64()) == Some(id)
                    {
                        found_token = extract_oauth_token_from_cdp_cookies(&json);
                        break;
                    }
                }
                Ok(Some(Ok(Message::Close(_)))) | Ok(None) | Ok(Some(Err(_))) => {
                    return Err(LinuxLoginError::Aborted(last_error.unwrap_or_else(|| {
                        anyhow!("Окно входа закрыто до подтверждения входа.")
                    })));
                }
                Ok(Some(Ok(_))) => continue,
                Err(_) => break,
            }
        }

        if let Some(token) = found_token {
            let now = tokio::time::Instant::now();
            let skip = last_attempt
                .as_ref()
                .is_some_and(|(prev, retry_at)| prev == &token && now < *retry_at);
            if !skip {
                on_stage(BrowserLoginStage::VerifyingSession);
                let res = tokio::time::timeout_at(
                    deadline.min(now + Duration::from_secs(45)),
                    confirm(token.clone()),
                )
                .await;
                last_attempt = Some((token, tokio::time::Instant::now() + Duration::from_secs(12)));
                match res {
                    Ok(Ok(profile)) => {
                        let _ = ws.close(None).await;
                        guard.terminate();
                        return Ok(profile);
                    }
                    Ok(Err(err)) => {
                        let reason = format!("{err:#}");
                        last_error = Some(err);
                        on_stage(BrowserLoginStage::VerificationRetrying {
                            reason,
                            retry_in_secs: 12,
                        });
                    }
                    Err(_) => {
                        let msg = "SoundCloud не подтвердил сессию вовремя".to_string();
                        last_error = Some(anyhow!("{msg}"));
                        on_stage(BrowserLoginStage::VerificationRetrying {
                            reason: msg,
                            retry_in_secs: 12,
                        });
                    }
                }
            }
        }

        tokio::time::sleep(Duration::from_millis(450)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_valid_devtools_active_port_only() {
        assert_eq!(
            parse_devtools_active_port("39123\n/devtools/browser/abc-123-def\n").as_deref(),
            Some("ws://127.0.0.1:39123/devtools/browser/abc-123-def")
        );
        assert_eq!(parse_devtools_active_port("0\n/devtools/browser/abc"), None);
        assert_eq!(parse_devtools_active_port("39123\n/other/path"), None);
        assert_eq!(
            parse_devtools_active_port("39123\n/devtools/browser/abc?x=1"),
            None
        );
    }

    #[test]
    fn extracts_strict_soundcloud_oauth_cookie() {
        let payload = serde_json::json!({
            "id": 1,
            "result": {
                "cookies": [
                    { "name": "oauth_token", "domain": ".evil.com", "value": "2-999-badtoken123456" },
                    { "name": "oauth_token", "domain": "secure.soundcloud.com", "value": "2-111-securetoken123" },
                    { "name": "oauth_token", "domain": ".soundcloud.com", "value": "2-222-maintoken12345" }
                ]
            }
        });
        assert_eq!(
            extract_oauth_token_from_cdp_cookies(&payload).as_deref(),
            Some("2-222-maintoken12345")
        );
    }
}
