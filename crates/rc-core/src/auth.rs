use crate::models::UserProfile;
use anyhow::{Context, Result, anyhow};
use futures_util::StreamExt;
use rc_net::NetClient;
use std::sync::Arc;
use std::time::Duration;

pub const SOUNDCLOUD_SIGNIN_URL: &str = "https://soundcloud.com/signin";
pub const APP_USER_AGENT: &str = concat!("Nimbus/", env!("CARGO_PKG_VERSION"));
pub const BROWSER_USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/136.0.0.0 Safari/537.36 Edg/136.0.0.0";

/// Отдельные этапы браузерного входа для понятного статуса в UI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BrowserLoginStage {
    LaunchingBrowser,
    WaitingForSignIn,
    VerifyingSession,
    SavingSession,
    VerificationRetrying {
        reason: String,
        retry_in_secs: u64,
    },
}

/// Умный парсер токена (поддерживает чистый токен, `OAuth ...`, URL-encoded `%2D` и cookie-строку).
pub fn parse_oauth_token_input(raw: &str) -> Option<String> {
    fn clean(raw: &str) -> Option<String> {
        let raw = raw.trim().trim_matches(['"', '\'']).trim();
        let decoded = if raw.contains('%') {
            // Percent decoding must not turn a literal '+' into a space.
            let escaped = raw.replace('+', "%2B");
            url::form_urlencoded::parse(format!("v={escaped}").as_bytes())
                .next()?
                .1
                .into_owned()
        } else {
            raw.to_owned()
        };
        let token = decoded.trim();
        if (12..=4096).contains(&token.len())
            && token.bytes().all(|b| {
                b.is_ascii_alphanumeric()
                    || matches!(b, b'-' | b'_' | b'.' | b'~' | b'+' | b'/' | b'=')
            })
        {
            Some(token.to_owned())
        } else {
            None
        }
    }
    let raw = raw.trim().trim_matches(['"', '\'']).trim();
    if raw.contains("oauth_token=") || raw.contains(';') {
        return raw
            .split(';')
            .find_map(|part| part.trim().strip_prefix("oauth_token=").and_then(clean));
    }
    let raw = raw.strip_prefix("Authorization:").unwrap_or(raw).trim();
    let raw = raw
        .strip_prefix("OAuth ")
        .or_else(|| raw.strip_prefix("oauth "))
        .or_else(|| raw.strip_prefix("Bearer "))
        .unwrap_or(raw);
    clean(raw)
}

/// Автоматически извлекает актуальный публичный `client_id` из JS-бандлов `soundcloud.com`
/// (с резервным переходом на `m.soundcloud.com`, если основной домен заблокирован провайдером).
pub async fn fetch_fresh_client_id(net: &NetClient) -> Result<String> {
    let mut last_err: Option<anyhow::Error> = None;
    for page_url in ["https://soundcloud.com/", "https://m.soundcloud.com/"] {
        let html_resp = match tokio::time::timeout(
            Duration::from_secs(12),
            net.get_bytes(page_url, &[]),
        )
        .await
        {
            Ok(Ok(r)) => r,
            Ok(Err(e)) => {
                last_err = Some(e.context(format!("Не удалось загрузить {page_url} для получения client_id")));
                continue;
            }
            Err(_) => {
                last_err = Some(anyhow!("Таймаут загрузки {page_url} (12 с), этап получения client_id"));
                continue;
            }
        };
        if !html_resp.status.is_success() {
            last_err = Some(anyhow!(
                "SoundCloud ({page_url}) вернул HTTP {} при получении client_id",
                html_resp.status
            ));
            continue;
        }
        let Ok(html) = html_resp.text() else {
            continue;
        };

        let mut script_urls = Vec::new();
        let mut rest = html.as_str();
        let marker = "https://a-v2.sndcdn.com/assets/";
        while let Some(idx) = rest.find(marker) {
            let after = &rest[idx..];
            if let Some(end) = after.find(['"', '\'']) {
                let candidate = &after[..end];
                if candidate.ends_with(".js") && !script_urls.contains(&candidate.to_string()) {
                    script_urls.push(candidate.to_string());
                }
                rest = &after[end..];
            } else {
                break;
            }
        }

        let candidates: Vec<String> = script_urls.into_iter().rev().take(10).collect();
        let mut fetches = futures_util::stream::iter(candidates)
            .map(|url| async move {
                let resp = tokio::time::timeout(Duration::from_secs(15), net.get_bytes(&url, &[]))
                    .await
                    .ok()?
                    .ok()?;
                if !resp.status.is_success() {
                    return None;
                }
                let js = resp.text().ok()?;
                extract_client_id_from_js(&js)
            })
            .buffer_unordered(4);

        while let Some(found) = fetches.next().await {
            if let Some(cid) = found {
                return Ok(cid);
            }
        }
        last_err = Some(anyhow!(
            "Не удалось автоматически получить client_id со страницы {page_url}"
        ));
    }

    Err(last_err.unwrap_or_else(|| {
        anyhow!("Не удалось автоматически получить client_id со страницы SoundCloud")
    }))
}

pub fn extract_client_id_from_js(js: &str) -> Option<String> {
    for needle in [
        "client_id:\"",
        "client_id:'",
        "client_id=\"",
        "\"client_id\":\"",
        "client_id=",
    ] {
        let mut search = js;
        while let Some(pos) = search.find(needle) {
            let start = pos + needle.len();
            let tail = &search[start..];
            let candidate: String = tail
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
                .collect();
            if candidate.len() >= 24 && candidate.len() <= 40 {
                return Some(candidate);
            }
            search = &search[start..];
        }
    }
    None
}

/// Extracts SoundCloud's live numeric `app_version` from `soundcloud.com` HTML.
pub fn extract_app_version_from_html(html: &str) -> Option<String> {
    for needle in [
        "window.__sc_version=\"",
        "window.__sc_version='",
        "\"app_version\":\"",
        "app_version=",
    ] {
        let mut search = html;
        while let Some(pos) = search.find(needle) {
            let start = pos + needle.len();
            let tail = &search[start..];
            let candidate: String = tail.chars().take_while(|c| c.is_ascii_digit()).collect();
            if (6..=16).contains(&candidate.len()) {
                return Some(candidate);
            }
            search = &search[start..];
        }
    }
    None
}

/// Fetches the current `app_version` (and any `Set-Cookie` session cookies) from `soundcloud.com`.
pub async fn fetch_fresh_app_version(
    net: &NetClient,
) -> Result<(Option<String>, std::collections::HashMap<String, String>)> {
    let resp = tokio::time::timeout(
        Duration::from_secs(10),
        net.get_bytes(
            "https://soundcloud.com/",
            &[
                ("User-Agent", BROWSER_USER_AGENT),
                (
                    "Accept",
                    "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8",
                ),
            ],
        ),
    )
    .await
    .context("Таймаут загрузки soundcloud.com при получении app_version")?
    .context("Не удалось загрузить soundcloud.com для получения app_version")?;
    let cookies = crate::captcha::parse_set_cookies(&resp.headers);
    if !resp.status.is_success() {
        return Ok((None, cookies));
    }
    let version = resp.text().ok().and_then(|html| extract_app_version_from_html(&html));
    Ok((version, cookies))
}

/// Открывает только официальный HTTPS URL входа SoundCloud через Windows ShellExecuteW.
pub fn open_in_default_browser(url: &str) -> bool {
    let Ok(parsed) = url::Url::parse(url) else {
        return false;
    };
    if parsed.scheme() != "https"
        || parsed.port_or_known_default() != Some(443)
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || !matches!(
            parsed.host_str(),
            Some("soundcloud.com" | "secure.soundcloud.com")
        )
    {
        return false;
    }
    #[cfg(target_os = "windows")]
    {
        use std::ffi::c_void;

        #[link(name = "ole32")]
        unsafe extern "system" {
            fn CoInitializeEx(pvreserved: *mut c_void, dwcoinit: u32) -> i32;
            fn CoUninitialize();
        }
        #[link(name = "shell32")]
        unsafe extern "system" {
            fn ShellExecuteW(
                hwnd: *mut c_void,
                lpoperation: *const u16,
                lpfile: *const u16,
                lpparameters: *const u16,
                lpdirectory: *const u16,
                nshowcmd: i32,
            ) -> isize;
        }

        // COINIT_APARTMENTTHREADED (0x2) | COINIT_DISABLE_OLE1DDE (0x4)
        let hr = unsafe { CoInitializeEx(std::ptr::null_mut(), 0x2 | 0x4) };
        let need_uninit = hr == 0 || hr == 1; // S_OK or S_FALSE

        let op: Vec<u16> = "open\0".encode_utf16().collect();
        let file: Vec<u16> = url.encode_utf16().chain(std::iter::once(0)).collect();
        let rc = unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                op.as_ptr(),
                file.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                5, // SW_SHOW
            )
        };
        if need_uninit {
            unsafe { CoUninitialize() };
        }
        rc > 32
    }
    #[cfg(target_os = "linux")]
    {
        std::process::Command::new("xdg-open")
            .arg(url)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .is_ok()
    }
    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    {
        let _ = url;
        false
    }
}

/// Проверяет `oauth_token` запросом `GET /me` (с авто-обновлением устаревшего `client_id`),
/// шифрует через Windows DPAPI и сохраняет профиль.
pub(crate) async fn verify_token(
    net: &NetClient,
    raw_input: &str,
    client_id: Option<&str>,
    refresh_client_id: impl Future<Output = Result<String>>,
) -> Result<(String, UserProfile)> {
    let token = parse_oauth_token_input(raw_input)
        .ok_or_else(|| anyhow!("Введённая строка не похожа на токен SoundCloud"))?;

    let base = crate::api::OFFICIAL_API_BASE;
    let auth_header = format!("OAuth {token}");
    let headers = [
        ("Authorization", auth_header.as_str()),
        ("User-Agent", BROWSER_USER_AGENT),
        ("Accept", "application/json, text/javascript, */*; q=0.01"),
        ("Origin", "https://soundcloud.com"),
        ("Referer", "https://soundcloud.com/"),
    ];

    let url = match client_id.filter(|s| s.len() >= 20) {
        Some(cid) => format!("{base}/me?client_id={cid}"),
        None => format!("{base}/me"),
    };
    let mut resp = net
        .get_bytes(&url, &headers)
        .await
        .context("Ошибка сети при проверке токена SoundCloud")?;

    if (resp.status.as_u16() == 401 || resp.status.as_u16() == 403)
        && let Ok(fresh_cid) = refresh_client_id.await
    {
        let retry_url = format!("{base}/me?client_id={fresh_cid}");
        if let Ok(r2) = net.get_bytes(&retry_url, &headers).await {
            resp = r2;
        }
    }

    match resp.status.as_u16() {
        401 => anyhow::bail!(
            "SoundCloud отклонил сессию. Войди на официальном сайте и подключи действующую сессию."
        ),
        403 => anyhow::bail!(
            "SoundCloud отклонил запрос (HTTP 403). Проверь подключение и официальный сайт; если есть проверка безопасности, пройди её там."
        ),
        429 => anyhow::bail!("SoundCloud ограничил число запросов. Подожди и повтори вход."),
        code if !resp.status.is_success() => {
            anyhow::bail!("SoundCloud не подтвердил сессию (HTTP {code}).")
        }
        _ => {}
    }

    let profile: UserProfile = resp
        .json()
        .context("Некорректный ответ профиля SoundCloud")?;
    if profile.id == 0 {
        return Err(anyhow!("SoundCloud вернул пустой профиль"));
    }

    Ok((token, profile))
}

pub(crate) fn is_strict_soundcloud_cookie_domain(domain: &str) -> bool {
    let d = domain.trim().trim_start_matches('.').to_ascii_lowercase();
    d == "soundcloud.com" || d == "secure.soundcloud.com"
}

/// Formats a validated proxy URL for WebView2 `--proxy-server=...`.
/// Returns `None` if the proxy URL contains credentials (caller should use the local bridge instead).
pub(crate) fn format_direct_proxy_server_arg(raw_proxy_url: &str) -> Result<Option<String>> {
    let normalized = rc_net::validate_proxy_url(raw_proxy_url)
        .context("Некорректный адрес прокси для окна входа")?;
    let parsed = url::Url::parse(&normalized)
        .map_err(|e| anyhow!("Некорректный URL прокси: {e}"))?;
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Ok(None);
    }
    let host = parsed
        .host_str()
        .ok_or_else(|| anyhow!("В адресе прокси не указан хост"))?;
    let scheme = match parsed.scheme() {
        "socks5h" => "socks5",
        other => other,
    };
    let port = parsed.port_or_known_default().unwrap_or(8080);
    Ok(Some(format!("--proxy-server={scheme}://{host}:{port}")))
}

#[cfg(any(target_os = "windows", target_os = "linux"))]
struct BrowserProxyPlan {
    args: Vec<String>,
    _bridge: Option<rc_net::LocalBridgeHandle>,
}

#[cfg(any(target_os = "windows", target_os = "linux"))]
async fn prepare_browser_proxy(net: &Arc<NetClient>) -> Result<BrowserProxyPlan> {
    let cfg = net.config();
    match cfg.mode {
        rc_net::NetMode::UpstreamProxy => {
            if let Some(raw) = cfg
                .upstream_proxy
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                && let Some(arg) = format_direct_proxy_server_arg(raw)?
            {
                return Ok(BrowserProxyPlan {
                    args: vec![arg, "--disable-quic".to_string()],
                    _bridge: None,
                });
            }
            // Proxy with credentials or empty upstream: route SoundCloud via local rc-net bridge.
            let bridge = rc_net::start_local_bridge(net.clone(), 0)
                .await
                .context("Не удалось запустить локальный мост прокси для окна входа")?;
            let pac_url = bridge.pac_url();
            Ok(BrowserProxyPlan {
                args: vec![
                    format!("--proxy-pac-url={pac_url}"),
                    "--disable-quic".to_string(),
                ],
                _bridge: Some(bridge),
            })
        }
        rc_net::NetMode::AutoAntiBlock => {
            let bridge = rc_net::start_local_bridge(net.clone(), 0)
                .await
                .context("Не удалось запустить встроенный локальный обход для окна входа")?;
            let pac_url = bridge.pac_url();
            let net_warm = net.clone();
            let _ = tokio::time::timeout(Duration::from_secs(8), async move {
                tokio::join!(
                    net_warm.ensure_strategy_for_host("soundcloud.com", 443),
                    net_warm.ensure_strategy_for_host("a-v2.sndcdn.com", 443),
                    net_warm.ensure_strategy_for_host("api-v2.soundcloud.com", 443),
                );
            })
            .await;
            Ok(BrowserProxyPlan {
                args: vec![
                    format!("--proxy-pac-url={pac_url}"),
                    "--disable-quic".to_string(),
                ],
                _bridge: Some(bridge),
            })
        }
        rc_net::NetMode::Direct => Ok(BrowserProxyPlan {
            args: Vec::new(),
            _bridge: None,
        }),
    }
}

/// Запускает встроенное окно Microsoft Edge WebView2 с пробросом прокси/PAC-моста Nimbus
/// и нативным чтением HttpOnly cookie `oauth_token` через `ICoreWebView2CookieManager`.
pub(crate) async fn browser_auto_login_with_bridge<T, F, Fut, S>(
    net: Arc<NetClient>,
    mut on_stage: S,
    mut confirm: F,
) -> Result<T>
where
    F: FnMut(String) -> Fut,
    Fut: std::future::Future<Output = Result<T>>,
    S: FnMut(BrowserLoginStage),
{
    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    {
        let _ = (net, &mut on_stage, confirm);
        anyhow::bail!("Встроенный вход не поддерживается на этой платформе");
    }

    #[cfg(target_os = "linux")]
    {
        on_stage(BrowserLoginStage::LaunchingBrowser);
        if !crate::linux_login::is_chromium_available() {
            anyhow::bail!(
                "Для автоматического входа на Linux установи Chromium-браузер (chromium, google-chrome, brave, microsoft-edge или vivaldi) либо войди по токену."
            );
        }
        let proxy_plan = prepare_browser_proxy(&net).await?;
        let res = crate::linux_login::login_via_chromium(
            proxy_plan.args.clone(),
            &mut on_stage,
            &mut confirm,
        )
        .await;
        drop(proxy_plan);
        match res {
            Ok(profile) => Ok(profile),
            Err(crate::linux_login::LinuxLoginError::Aborted(err)) => Err(err),
            Err(crate::linux_login::LinuxLoginError::RuntimeUnavailable(err)) => Err(anyhow!(
                "Не удалось открыть окно входа Chromium ({err:#}). Установи chromium / google-chrome / brave или войди по токену."
            )),
        }
    }

    #[cfg(target_os = "windows")]
    {
        on_stage(BrowserLoginStage::LaunchingBrowser);
        if !crate::webview2_login::is_webview2_available() {
            anyhow::bail!(
                "Для встроенного входа нужен Microsoft Edge WebView2 Runtime. Установи его с сайта Microsoft или войди по токену."
            );
        }
        let proxy_plan = prepare_browser_proxy(&net).await?;
        let res = crate::webview2_login::login_via_webview2(
            proxy_plan.args.clone(),
            &mut on_stage,
            &mut confirm,
        )
        .await;
        drop(proxy_plan);
        match res {
            Ok(profile) => Ok(profile),
            Err(crate::webview2_login::WebView2LoginError::Aborted(err)) => Err(err),
            Err(crate::webview2_login::WebView2LoginError::RuntimeUnavailable(err)) => Err(anyhow!(
                "Не удалось открыть встроенное окно WebView2 ({err:#}). Установи Microsoft Edge WebView2 Runtime или войди по токену."
            )),
        }
    }
}

/// Проверяет доступность встроенного окна входа (WebView2 на Windows, Chromium CDP на Linux).
pub fn has_supported_login_browser() -> bool {
    #[cfg(target_os = "windows")]
    {
        crate::webview2_login::is_webview2_available()
    }
    #[cfg(target_os = "linux")]
    {
        crate::linux_login::is_chromium_available()
    }
    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_various_oauth_token_formats() {
        assert_eq!(
            parse_oauth_token_input("2-298471-123456-AbCdEf123456").as_deref(),
            Some("2-298471-123456-AbCdEf123456")
        );
        assert_eq!(
            parse_oauth_token_input("Authorization: OAuth 2-298471-123456-AbCdEf123456").as_deref(),
            Some("2-298471-123456-AbCdEf123456")
        );
        assert_eq!(
            parse_oauth_token_input("2%2D298471%2D123456%2DAbCdEf123456").as_deref(),
            Some("2-298471-123456-AbCdEf123456")
        );
        assert_eq!(
            parse_oauth_token_input(
                "sc_anonymous_id=abc; oauth_token=2-298471-999-XyZ123456; foo=bar"
            )
            .as_deref(),
            Some("2-298471-999-XyZ123456")
        );
    }

    #[test]
    fn rejects_invalid_cookie_and_accepts_literal_plus() {
        assert_eq!(
            parse_oauth_token_input("foo=1234567890; bar=1234567890"),
            None
        );
        assert_eq!(
            parse_oauth_token_input("oauth_token=invalid; foo=1234567890"),
            None
        );
        assert_eq!(
            parse_oauth_token_input("token%2Babc+def123").as_deref(),
            Some("token+abc+def123")
        );
        assert_eq!(
            parse_oauth_token_input("token-1234567\nInjected: yes"),
            None
        );
    }

    #[test]
    fn extracts_client_id_from_bundle_js() {
        let js = r#"var x={foo:1,client_id:"aBcDeFgHiJkLmNoPqRsTuVwXyZ123456",bar:2};"#;
        assert_eq!(
            extract_client_id_from_js(js).as_deref(),
            Some("aBcDeFgHiJkLmNoPqRsTuVwXyZ123456")
        );
    }

    #[test]
    fn extracts_app_version_from_soundcloud_html() {
        let html = r#"<script>window.__sc_version="1748952100"</script>"#;
        assert_eq!(
            extract_app_version_from_html(html).as_deref(),
            Some("1748952100")
        );
        assert_eq!(extract_app_version_from_html("no version here"), None);
    }

    #[test]
    fn formats_direct_proxy_server_arg_and_handles_auth() {
        assert_eq!(
            format_direct_proxy_server_arg("socks5h://127.0.0.1:1080").unwrap(),
            Some("--proxy-server=socks5://127.0.0.1:1080".to_string())
        );
        assert_eq!(
            format_direct_proxy_server_arg("http://proxy.local:8080").unwrap(),
            Some("--proxy-server=http://proxy.local:8080".to_string())
        );
        assert_eq!(
            format_direct_proxy_server_arg("http://user:pass@proxy.local:8080").unwrap(),
            None
        );
    }
}
