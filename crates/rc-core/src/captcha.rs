use anyhow::{Context, Result};
use http::{HeaderMap, StatusCode};
use rc_net::NetClient;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use url::Url;

pub const SOUNDCLOUD_HOME_URL: &str = "https://soundcloud.com/";

/// Validates that a cookie name/value pair is safe to serialize into an HTTP `Cookie` header.
fn is_safe_cookie_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
}

fn is_safe_cookie_value(val: &str) -> bool {
    !val.is_empty()
        && val.len() <= 4096
        && val
            .bytes()
            .all(|b| (0x21..=0x7E).contains(&b) && b != b';' && b != b'"' && b != b'\\')
}

/// Checks whether a cookie name should be captured and persisted for SoundCloud API requests.
/// Explicitly excludes `oauth_token` because it is managed separately in DPAPI token storage.
fn is_persisted_session_cookie_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    if lower == "oauth_token" {
        return false;
    }
    matches!(
        lower.as_str(),
        "datadome" | "sc_anonymous_id" | "sc_tracking_anonymous_id"
    )
}

/// Parses `Set-Cookie` headers from a SoundCloud HTTP response into session cookies.
pub fn parse_set_cookies(headers: &HeaderMap) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for val in headers.get_all(http::header::SET_COOKIE).iter() {
        let Ok(raw) = val.to_str() else {
            continue;
        };
        let mut parts = raw.split(';');
        let Some(first) = parts.next() else {
            continue;
        };
        let Some((name, value)) = first.split_once('=') else {
            continue;
        };
        let name = name.trim();
        let value = value.trim();
        if !is_persisted_session_cookie_name(name)
            || !is_safe_cookie_name(name)
            || !is_safe_cookie_value(value)
        {
            continue;
        }
        let expired = parts.any(|attr| {
            let trimmed = attr.trim().to_ascii_lowercase();
            trimmed == "max-age=0" || trimmed.starts_with("max-age=-")
        });
        if expired {
            continue;
        }
        out.insert(name.to_string(), value.to_string());
    }
    out
}

/// Merges incoming cookies into `existing`, returning `true` if any value was added or updated.
pub fn merge_cookies(
    existing: &mut HashMap<String, String>,
    incoming: &HashMap<String, String>,
) -> bool {
    let mut changed = false;
    for (k, v) in incoming {
        if !is_safe_cookie_name(k) || !is_safe_cookie_value(v) {
            continue;
        }
        match existing.get(k) {
            Some(prev) if prev == v => {}
            _ => {
                existing.insert(k.clone(), v.clone());
                changed = true;
            }
        }
    }
    changed
}

/// Builds a deterministic HTTP `Cookie` header from persisted session cookies.
pub fn build_cookie_header(cookies: &HashMap<String, String>) -> Option<String> {
    if cookies.is_empty() {
        return None;
    }
    let mut pairs: Vec<(&str, &str)> = cookies
        .iter()
        .filter(|(k, v)| is_safe_cookie_name(k) && is_safe_cookie_value(v))
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    if pairs.is_empty() {
        return None;
    }
    pairs.sort_unstable_by_key(|(k, _)| *k);
    Some(
        pairs
            .into_iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join("; "),
    )
}

/// Strict domain allowlist for DataDome / SoundCloud challenge pages opened for the user.
pub fn is_valid_challenge_url(raw: &str) -> bool {
    let Ok(parsed) = Url::parse(raw.trim()) else {
        return false;
    };
    if parsed.scheme() != "https"
        || parsed.port_or_known_default() != Some(443)
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return false;
    }
    let Some(host) = parsed.host_str() else {
        return false;
    };
    let h = host.to_ascii_lowercase();
    h == "soundcloud.com"
        || h.ends_with(".soundcloud.com")
        || h == "captcha-delivery.com"
        || h.ends_with(".captcha-delivery.com")
}

/// Detects whether an HTTP response is a DataDome / security CAPTCHA challenge.
pub fn is_datadome_challenge_response(
    status: StatusCode,
    headers: &HeaderMap,
    body: &[u8],
) -> bool {
    let is_403 = status == StatusCode::FORBIDDEN;
    if is_403 {
        if headers.contains_key("x-dd-b")
            || headers.contains_key("x-datadome")
            || headers.contains_key("x-datadome-cid")
        {
            return true;
        }
        let has_datadome_cookie = headers
            .get_all(http::header::SET_COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .any(|s| s.to_ascii_lowercase().starts_with("datadome="));
        if has_datadome_cookie {
            return true;
        }
    }
    let ct = headers
        .get(http::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    let looks_html = ct.contains("text/html") || ct.contains("application/xhtml") || {
        let head: Vec<u8> = body
            .iter()
            .copied()
            .skip_while(|b| b.is_ascii_whitespace())
            .take(32)
            .collect();
        let s = String::from_utf8_lossy(&head).to_ascii_lowercase();
        s.starts_with("<!doctype html") || s.starts_with("<html")
    };
    if !status.is_success() || looks_html {
        let body_lower = String::from_utf8_lossy(body).to_lowercase();
        return body_lower.contains("captcha-delivery")
            || body_lower.contains("geo.captcha")
            || body_lower.contains("datadome")
            || body_lower.contains("challenge-platform")
            || body_lower.contains("cf-chl")
            || body_lower.contains("g-recaptcha")
            || body_lower.contains("hcaptcha")
            || body_lower.contains("temporarily restricted")
            || body_lower.contains("временно ограничен");
    }
    false
}

/// Extracts a validated DataDome challenge URL from JSON body, `Location` header, or HTML body.
pub fn extract_datadome_challenge_url(headers: &HeaderMap, body: &[u8]) -> Option<String> {
    if let Some(loc) = headers
        .get(http::header::LOCATION)
        .and_then(|v| v.to_str().ok())
        .filter(|u| is_valid_challenge_url(u))
    {
        return Some(loc.to_string());
    }

    if let Ok(val) = serde_json::from_slice::<serde_json::Value>(body)
        && let Some(u) = val
            .get("url")
            .and_then(|v| v.as_str())
            .filter(|u| is_valid_challenge_url(u))
    {
        return Some(u.to_string());
    }

    let text = String::from_utf8_lossy(body);
    let unescaped = text.replace("\\/", "/").replace("&amp;", "&");
    for needle in [
        "https://geo.captcha-delivery.com/",
        "https://ct.captcha-delivery.com/",
    ] {
        if let Some(start) = unescaped.find(needle) {
            let tail = &unescaped[start..];
            let end = tail
                .find(|c: char| {
                    c.is_whitespace() || matches!(c, '"' | '\'' | '<' | '>' | ')')
                })
                .unwrap_or(tail.len());
            let candidate = &tail[..end];
            if is_valid_challenge_url(candidate) {
                return Some(candidate.to_string());
            }
        }
    }
    None
}

/// Extracts the `cid` (or `initialCid`) query parameter from a DataDome challenge URL.
pub fn extract_challenge_cid(raw_url: &str) -> Option<String> {
    let parsed = Url::parse(raw_url.trim()).ok()?;
    let mut initial_cid = None;
    for (k, v) in parsed.query_pairs() {
        if k == "cid" && is_safe_cookie_value(&v) {
            return Some(v.into_owned());
        }
        if k == "initialCid" && is_safe_cookie_value(&v) {
            initial_cid = Some(v.into_owned());
        }
    }
    initial_cid
}

/// Extracts a safe `datadome` cookie value from a raw cookie assignment string
/// (e.g. `"datadome=XYZ; Path=/; Secure"`).
pub fn parse_datadome_cookie_value(raw_cookie: &str) -> Option<String> {
    for part in raw_cookie.split(';') {
        let trimmed = part.trim();
        if let Some((name, val)) = trimmed.split_once('=')
            && name.trim().eq_ignore_ascii_case("datadome")
        {
            let v = val.trim();
            if is_safe_cookie_value(v) {
                return Some(v.to_string());
            }
        }
    }
    None
}

/// Checks if a freshly polled `datadome` cookie value represents a newly solved challenge.
pub fn is_fresh_datadome_cookie(
    candidate: &str,
    previous_datadome: Option<&str>,
    challenge_cid: Option<&str>,
) -> bool {
    if !is_safe_cookie_value(candidate) {
        return false;
    }
    if previous_datadome.is_some_and(|prev| prev == candidate) {
        return false;
    }
    if challenge_cid.is_some_and(|cid| cid == candidate) {
        return false;
    }
    true
}

/// Collects `datadome` (preferring `soundcloud.com` over `captcha-delivery.com`) and
/// `sc_anonymous_id` (strictly `soundcloud.com`) from `(name, domain, value)` cookie tuples.
pub fn collect_challenge_cookies<'a>(
    entries: impl IntoIterator<Item = (&'a str, &'a str, &'a str)>,
) -> HashMap<String, String> {
    let mut out = HashMap::new();
    let mut dd_from_sc: Option<String> = None;
    let mut dd_from_captcha: Option<String> = None;
    for (name, raw_domain, value) in entries {
        let domain = raw_domain
            .trim()
            .trim_start_matches('.')
            .to_ascii_lowercase();
        if !is_safe_cookie_value(value) {
            continue;
        }
        let is_sc = domain == "soundcloud.com" || domain.ends_with(".soundcloud.com");
        let is_dd_host =
            domain == "captcha-delivery.com" || domain.ends_with(".captcha-delivery.com");
        match name {
            "datadome" if is_sc => {
                dd_from_sc = Some(value.to_string());
            }
            "datadome" if is_dd_host => {
                dd_from_captcha = Some(value.to_string());
            }
            "sc_anonymous_id" if is_sc => {
                out.insert("sc_anonymous_id".to_string(), value.to_string());
            }
            _ => {}
        }
    }
    if let Some(dd) = dd_from_sc.or(dd_from_captcha) {
        out.insert("datadome".to_string(), dd);
    }
    out
}

/// Request descriptor executed via `fetch()` inside a real Chromium `soundcloud.com` page context.
#[derive(Debug, Clone)]
pub struct BrowserFetchRequest {
    pub method: String,
    pub url: String,
    pub oauth_token: Option<String>,
}

/// Outcome of a `fetch()` executed inside the persistent Edge/Chromium session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BrowserFetchOutcome {
    Success { status: u16, body: String },
    Challenge { challenge_url: Option<String> },
    HttpError { status: u16, body: String },
    NetworkError(String),
}

/// Snapshot of the active browser page used to decide whether a DataDome block/challenge is active.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BrowserPageState {
    pub href: String,
    pub title: String,
    pub body_text: String,
    pub ready_state: String,
    pub has_challenge_iframe: bool,
}

impl BrowserPageState {
    pub fn is_soundcloud_origin(&self) -> bool {
        Url::parse(self.href.trim()).is_ok_and(|u| {
            u.scheme() == "https"
                && u.host_str().is_some_and(|h| {
                    let h = h.to_ascii_lowercase();
                    h == "soundcloud.com" || h.ends_with(".soundcloud.com")
                })
        })
    }

    pub fn is_challenge_or_block(&self) -> bool {
        is_challenge_or_block_page(
            &self.href,
            &self.title,
            &self.body_text,
            self.has_challenge_iframe,
        )
    }
}

/// Pure, Unicode-aware detector for DataDome / CAPTCHA / block pages.
pub fn is_challenge_or_block_page(
    href: &str,
    title: &str,
    body_text: &str,
    has_challenge_iframe: bool,
) -> bool {
    if has_challenge_iframe {
        return true;
    }
    if let Ok(parsed) = Url::parse(href.trim())
        && let Some(host) = parsed.host_str()
    {
        let h = host.to_ascii_lowercase();
        if h == "captcha-delivery.com"
            || h.ends_with(".captcha-delivery.com")
            || h.contains("captcha")
        {
            return true;
        }
    }
    let title_l = title.to_lowercase();
    let body_l = body_text.to_lowercase();
    const MARKERS: &[&str] = &[
        "access is temporarily restricted",
        "доступ временно ограничен",
        "captcha-delivery",
        "datadome",
        "verify you are human",
        "подтвердите, что вы не робот",
        "подтвердите, что вы человек",
        "you have been blocked",
        "вы заблокированы",
        "unusual traffic",
        "необычный трафик",
        "slide right to complete",
        "проведите вправо",
        "enable cookies",
        "just a moment",
        "please enable js",
        "dd-challenge",
        "security check",
        "проверка безопасности",
    ];
    title_l.contains("captcha")
        || MARKERS
            .iter()
            .any(|m| title_l.contains(m) || body_l.contains(m))
}

/// Parses the JSON string returned by our in-page `fetch()` evaluator.
pub fn parse_browser_fetch_outcome(raw: &str) -> BrowserFetchOutcome {
    let Ok(val) = serde_json::from_str::<serde_json::Value>(raw) else {
        return BrowserFetchOutcome::NetworkError("Invalid browser fetch JSON".to_string());
    };
    if let Some(err) = val.get("networkError").and_then(|v| v.as_str()) {
        return BrowserFetchOutcome::NetworkError(err.to_string());
    }
    let status = val.get("status").and_then(|v| v.as_u64()).unwrap_or(0) as u16;
    let ok = val.get("ok").and_then(|v| v.as_bool()).unwrap_or(false);
    let has_challenge = val
        .get("hasChallenge")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let body = val
        .get("bodyHead")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let challenge_url = val
        .get("challengeUrl")
        .and_then(|v| v.as_str())
        .filter(|u| is_valid_challenge_url(u))
        .map(str::to_string);

    if has_challenge {
        return BrowserFetchOutcome::Challenge { challenge_url };
    }
    if ok {
        let lower = body.to_lowercase();
        if lower.starts_with("<!doctype html") || lower.starts_with("<html") {
            return BrowserFetchOutcome::Challenge { challenge_url };
        }
        return BrowserFetchOutcome::Success { status, body };
    }
    if status == 403 {
        let lower = body.to_lowercase();
        if lower.contains("temporarily restricted")
            || lower.contains("временно ограничен")
            || lower.contains("datadome")
            || lower.contains("captcha")
        {
            return BrowserFetchOutcome::Challenge { challenge_url };
        }
    }
    BrowserFetchOutcome::HttpError { status, body }
}

fn default_persistent_browser_dir() -> PathBuf {
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        let dir = PathBuf::from(local).join("Nimbus").join("browser_session");
        if std::fs::create_dir_all(&dir).is_ok() {
            return dir;
        }
    }
    let dir = std::env::temp_dir().join("nimbus-browser-session");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

#[cfg(target_os = "windows")]
mod wv2_session {
    use super::{
        BrowserFetchOutcome, BrowserFetchRequest, BrowserPageState, collect_challenge_cookies,
        is_safe_cookie_value, parse_browser_fetch_outcome, parse_datadome_cookie_value,
    };
    use anyhow::{Result, anyhow};
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::path::PathBuf;
    use std::rc::Rc;
    use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU64, Ordering};
    use std::sync::{Arc, Mutex, Once};
    use std::time::Duration;
    use tokio::sync::oneshot;
    use webview2_com::Microsoft::Web::WebView2::Win32::{
        CreateCoreWebView2EnvironmentWithOptions, ICoreWebView2, ICoreWebView2_2,
        ICoreWebView2Controller, ICoreWebView2CookieManager, ICoreWebView2EnvironmentOptions,
    };
    use webview2_com::{
        AddScriptToExecuteOnDocumentCreatedCompletedHandler, CoreWebView2EnvironmentOptions,
        CreateCoreWebView2ControllerCompletedHandler,
        CreateCoreWebView2EnvironmentCompletedHandler, ExecuteScriptCompletedHandler,
        GetCookiesCompletedHandler, WebMessageReceivedEventHandler, take_pwstr,
    };
    use windows::Win32::Foundation::{COLORREF, E_POINTER, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
    use windows::Win32::Graphics::Dwm::{DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute};
    use windows::Win32::Graphics::Gdi::{CreateSolidBrush, HBRUSH};
    use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::HiDpi::GetDpiForWindow;
    use windows::Win32::UI::WindowsAndMessaging::{
        CS_HREDRAW, CS_VREDRAW, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
        GWLP_USERDATA, GetClientRect, GetMessageW, GetSystemMetrics, GetWindowLongPtrW, IDC_ARROW,
        LoadCursorW, MSG, PostMessageW, PostQuitMessage, RegisterClassW, SM_CXSCREEN, SM_CYSCREEN,
        SW_SHOW, SWP_NOACTIVATE, SWP_NOZORDER, SetForegroundWindow, SetWindowLongPtrW,
        SetWindowPos, ShowWindow, TranslateMessage, WM_APP, WM_CLOSE, WM_DESTROY, WM_SIZE,
        WNDCLASSW, WS_OVERLAPPEDWINDOW,
    };
    use windows::core::{BOOL, Interface, PCWSTR, PWSTR, w};

    const WINDOW_CLASS_NAME: PCWSTR = w!("NimbusWebView2SessionWindow");
    const WINDOW_TITLE: PCWSTR = w!("Проверка безопасности - Nimbus");
    const SOUNDCLOUD_COOKIE_URI: PCWSTR = w!("https://soundcloud.com");
    const CAPTCHA_COOKIE_URI: PCWSTR = w!("https://geo.captcha-delivery.com");
    const WM_USER_EXEC_CMD: u32 = WM_APP + 10;

    static REGISTER_CLASS: Once = Once::new();
    static ASYNC_REQ_SEQ: AtomicU64 = AtomicU64::new(1);

    enum WvCmd {
        SetCookie {
            name: String,
            value: String,
            domain: String,
            http_only: bool,
            reply: oneshot::Sender<Result<()>>,
        },
        Navigate {
            url: String,
            reply: oneshot::Sender<Result<()>>,
        },
        GetCookies {
            reply: oneshot::Sender<Result<HashMap<String, String>>>,
        },
        GetDatadomeCookies {
            reply: oneshot::Sender<Result<(Option<String>, Option<String>)>>,
        },
        EvalSync {
            script: String,
            reply: oneshot::Sender<Result<String>>,
        },
        EvalAsync {
            req_id: u64,
            script: String,
            reply: oneshot::Sender<Result<String>>,
        },
    }

    struct ComGuard {
        should_uninit: bool,
    }

    impl ComGuard {
        fn init_sta() -> Result<Self> {
            let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
            if hr.is_ok() {
                Ok(Self { should_uninit: true })
            } else if hr.0 == windows::Win32::Foundation::RPC_E_CHANGED_MODE.0 {
                Ok(Self { should_uninit: false })
            } else {
                Err(windows::core::Error::from_hresult(hr).into())
            }
        }
    }

    impl Drop for ComGuard {
        fn drop(&mut self) {
            if self.should_uninit {
                unsafe {
                    CoUninitialize();
                }
            }
        }
    }

    struct SharedControl {
        hwnd_raw: AtomicIsize,
        alive: AtomicBool,
        queue: Mutex<Vec<WvCmd>>,
        latest_challenge_cookie: Mutex<Option<String>>,
    }

    impl SharedControl {
        fn new() -> Self {
            Self {
                hwnd_raw: AtomicIsize::new(0),
                alive: AtomicBool::new(true),
                queue: Mutex::new(Vec::new()),
                latest_challenge_cookie: Mutex::new(None),
            }
        }

        fn post_message(&self, msg: u32) {
            let raw = self.hwnd_raw.load(Ordering::Acquire);
            if raw != 0 {
                let hwnd = HWND(raw as *mut _);
                unsafe {
                    let _ = PostMessageW(Some(hwnd), msg, WPARAM(0), LPARAM(0));
                }
            }
        }

        fn enqueue(&self, cmd: WvCmd) -> Result<()> {
            if !self.alive.load(Ordering::Acquire) {
                anyhow::bail!("Сессия WebView2 закрыта");
            }
            {
                let mut q = self.queue.lock().unwrap_or_else(|e| e.into_inner());
                q.push(cmd);
            }
            self.post_message(WM_USER_EXEC_CMD);
            Ok(())
        }
    }

    struct WindowState {
        hwnd: HWND,
        visible: bool,
        controller: Option<ICoreWebView2Controller>,
        webview: Option<ICoreWebView2>,
        cookie_manager: Option<ICoreWebView2CookieManager>,
        web_msg_token: i64,
        pending_async: Rc<RefCell<HashMap<u64, oneshot::Sender<Result<String>>>>>,
        control: Arc<SharedControl>,
    }

    impl WindowState {
        fn resize_webview(&self) {
            let Some(ref controller) = self.controller else {
                return;
            };
            let rect = if self.visible {
                let mut r = RECT::default();
                if unsafe { GetClientRect(self.hwnd, &mut r) }.is_err() {
                    return;
                }
                r
            } else {
                RECT {
                    left: 0,
                    top: 0,
                    right: 1280,
                    bottom: 800,
                }
            };
            unsafe {
                let _ = controller.SetBounds(rect);
            }
        }

        fn close_webview(&mut self) {
            self.pending_async.borrow_mut().clear();
            if let Some(ref webview) = self.webview
                && self.web_msg_token != 0
            {
                unsafe {
                    let _ = webview.remove_WebMessageReceived(self.web_msg_token);
                }
                self.web_msg_token = 0;
            }
            self.cookie_manager = None;
            self.webview = None;
            if let Some(controller) = self.controller.take() {
                unsafe {
                    let _ = controller.Close();
                }
            }
        }

        fn process_commands(&mut self) {
            let cmds: Vec<WvCmd> = {
                let mut q = self.control.queue.lock().unwrap_or_else(|e| e.into_inner());
                std::mem::take(&mut *q)
            };
            for cmd in cmds {
                self.handle_cmd(cmd);
            }
        }

        fn handle_cmd(&mut self, cmd: WvCmd) {
            match cmd {
                WvCmd::SetCookie {
                    name,
                    value,
                    domain,
                    http_only,
                    reply,
                } => {
                    let res = (|| -> Result<()> {
                        let cm = self
                            .cookie_manager
                            .as_ref()
                            .ok_or_else(|| anyhow!("CookieManager unavailable"))?;
                        let name_w = to_wide(&name);
                        let value_w = to_wide(&value);
                        let domain_w = to_wide(&domain);
                        let cookie = unsafe {
                            cm.CreateCookie(
                                PCWSTR::from_raw(name_w.as_ptr()),
                                PCWSTR::from_raw(value_w.as_ptr()),
                                PCWSTR::from_raw(domain_w.as_ptr()),
                                w!("/"),
                            )?
                        };
                        unsafe {
                            cookie.SetIsHttpOnly(http_only)?;
                            cookie.SetIsSecure(true)?;
                            cm.AddOrUpdateCookie(&cookie)?;
                        }
                        Ok(())
                    })();
                    let _ = reply.send(res);
                }
                WvCmd::Navigate { url, reply } => {
                    let res = (|| -> Result<()> {
                        let wv = self
                            .webview
                            .as_ref()
                            .ok_or_else(|| anyhow!("WebView2 unavailable"))?;
                        let url_w = to_wide(&url);
                        unsafe { wv.Navigate(PCWSTR::from_raw(url_w.as_ptr()))? };
                        Ok(())
                    })();
                    let _ = reply.send(res);
                }
                WvCmd::GetCookies { reply } => {
                    let Some(cm) = self.cookie_manager.clone() else {
                        let _ = reply.send(Err(anyhow!("CookieManager unavailable")));
                        return;
                    };
                    let reply_cell = Rc::new(RefCell::new(Some(reply)));
                    let reply_sc = reply_cell.clone();
                    let cm_fallback = cm.clone();
                    let handler = GetCookiesCompletedHandler::create(Box::new(move |hr, list_opt| {
                        let mut collected = Vec::<(String, String, String)>::new();
                        if hr.is_ok()
                            && let Some(list) = list_opt
                        {
                            extract_cookie_tuples(&list, &mut collected);
                        }
                        let map = collect_challenge_cookies(
                            collected
                                .iter()
                                .map(|(n, d, v)| (n.as_str(), d.as_str(), v.as_str())),
                        );
                        if map.contains_key("datadome") {
                            if let Some(tx) = reply_sc.borrow_mut().take() {
                                let _ = tx.send(Ok(map));
                            }
                            return Ok(());
                        }
                        let reply_cap = reply_sc.clone();
                        let cap_handler =
                            GetCookiesCompletedHandler::create(Box::new(move |hr2, list2_opt| {
                                if hr2.is_ok()
                                    && let Some(list2) = list2_opt
                                {
                                    extract_cookie_tuples(&list2, &mut collected);
                                }
                                let final_map = collect_challenge_cookies(
                                    collected
                                        .iter()
                                        .map(|(n, d, v)| (n.as_str(), d.as_str(), v.as_str())),
                                );
                                if let Some(tx) = reply_cap.borrow_mut().take() {
                                    let _ = tx.send(Ok(final_map));
                                }
                                Ok(())
                            }));
                        let res2 = unsafe { cm_fallback.GetCookies(CAPTCHA_COOKIE_URI, &cap_handler) };
                        if res2.is_err()
                            && let Some(tx) = reply_sc.borrow_mut().take()
                        {
                            let _ = tx.send(Ok(map));
                        }
                        Ok(())
                    }));
                    let call_res = unsafe { cm.GetCookies(SOUNDCLOUD_COOKIE_URI, &handler) };
                    if let Err(err) = call_res
                        && let Some(tx) = reply_cell.borrow_mut().take()
                    {
                        let _ = tx.send(Err(anyhow!("GetCookies failed: {err}")));
                    }
                }
                WvCmd::GetDatadomeCookies { reply } => {
                    let Some(cm) = self.cookie_manager.clone() else {
                        let _ = reply.send(Err(anyhow!("CookieManager unavailable")));
                        return;
                    };
                    let reply_cell = Rc::new(RefCell::new(Some(reply)));
                    let reply_sc = reply_cell.clone();
                    let cm_cap = cm.clone();
                    let handler = GetCookiesCompletedHandler::create(Box::new(move |hr, list_opt| {
                        let mut sc_dd: Option<String> = None;
                        if hr.is_ok()
                            && let Some(list) = list_opt
                        {
                            let mut entries = Vec::new();
                            extract_cookie_tuples(&list, &mut entries);
                            for (n, d, v) in entries {
                                let dom = d.trim().trim_start_matches('.').to_ascii_lowercase();
                                if n == "datadome"
                                    && (dom == "soundcloud.com" || dom.ends_with(".soundcloud.com"))
                                    && is_safe_cookie_value(&v)
                                {
                                    sc_dd = Some(v);
                                }
                            }
                        }
                        let reply_cap = reply_sc.clone();
                        let cap_handler =
                            GetCookiesCompletedHandler::create(Box::new(move |hr2, list2_opt| {
                                let mut cap_dd: Option<String> = None;
                                if hr2.is_ok()
                                    && let Some(list2) = list2_opt
                                {
                                    let mut entries2 = Vec::new();
                                    extract_cookie_tuples(&list2, &mut entries2);
                                    for (n, d, v) in entries2 {
                                        let dom =
                                            d.trim().trim_start_matches('.').to_ascii_lowercase();
                                        if n == "datadome"
                                            && (dom == "captcha-delivery.com"
                                                || dom.ends_with(".captcha-delivery.com"))
                                            && is_safe_cookie_value(&v)
                                        {
                                            cap_dd = Some(v);
                                        }
                                    }
                                }
                                if let Some(tx) = reply_cap.borrow_mut().take() {
                                    let _ = tx.send(Ok((sc_dd, cap_dd)));
                                }
                                Ok(())
                            }));
                        let res2 = unsafe { cm_cap.GetCookies(CAPTCHA_COOKIE_URI, &cap_handler) };
                        if res2.is_err()
                            && let Some(tx) = reply_sc.borrow_mut().take()
                        {
                            let _ = tx.send(Ok((None, None)));
                        }
                        Ok(())
                    }));
                    let call_res = unsafe { cm.GetCookies(SOUNDCLOUD_COOKIE_URI, &handler) };
                    if let Err(err) = call_res
                        && let Some(tx) = reply_cell.borrow_mut().take()
                    {
                        let _ = tx.send(Err(anyhow!("GetDatadomeCookies failed: {err}")));
                    }
                }
                WvCmd::EvalSync { script, reply } => {
                    let Some(ref wv) = self.webview else {
                        let _ = reply.send(Err(anyhow!("WebView2 unavailable")));
                        return;
                    };
                    let script_w = to_wide(&script);
                    let reply_cell = Rc::new(RefCell::new(Some(reply)));
                    let reply_cb = reply_cell.clone();
                    let handler = ExecuteScriptCompletedHandler::create(Box::new(move |hr, raw_json| {
                        if let Some(tx) = reply_cb.borrow_mut().take() {
                            match hr {
                                Ok(()) => {
                                    let unquoted = serde_json::from_str::<String>(&raw_json)
                                        .unwrap_or(raw_json);
                                    let _ = tx.send(Ok(unquoted));
                                }
                                Err(e) => {
                                    let _ = tx.send(Err(anyhow!("ExecuteScript failed: {e}")));
                                }
                            }
                        }
                        Ok(())
                    }));
                    let call_res = unsafe {
                        wv.ExecuteScript(PCWSTR::from_raw(script_w.as_ptr()), &handler)
                    };
                    if let Err(err) = call_res
                        && let Some(tx) = reply_cell.borrow_mut().take()
                    {
                        let _ = tx.send(Err(anyhow!("ExecuteScript invoke failed: {err}")));
                    }
                }
                WvCmd::EvalAsync {
                    req_id,
                    script,
                    reply,
                } => {
                    let Some(ref wv) = self.webview else {
                        let _ = reply.send(Err(anyhow!("WebView2 unavailable")));
                        return;
                    };
                    self.pending_async.borrow_mut().insert(req_id, reply);
                    let wrapped = format!(
                        "(async () => {{ try {{ const __r = await ({script}); window.chrome.webview.postMessage(JSON.stringify({{ __nimbusReqId: {req_id}, payload: String(__r ?? '') }})); }} catch (e) {{ window.chrome.webview.postMessage(JSON.stringify({{ __nimbusReqId: {req_id}, payload: JSON.stringify({{ networkError: String(e || 'js error') }}) }})); }} }})();"
                    );
                    let script_w = to_wide(&wrapped);
                    let pending_err = self.pending_async.clone();
                    let handler = ExecuteScriptCompletedHandler::create(Box::new(move |hr, _| {
                        if let Err(e) = hr
                            && let Some(tx) = pending_err.borrow_mut().remove(&req_id)
                        {
                            let _ = tx.send(Err(anyhow!("ExecuteScript async failed: {e}")));
                        }
                        Ok(())
                    }));
                    let call_res = unsafe {
                        wv.ExecuteScript(PCWSTR::from_raw(script_w.as_ptr()), &handler)
                    };
                    if let Err(err) = call_res
                        && let Some(tx) = self.pending_async.borrow_mut().remove(&req_id)
                    {
                        let _ = tx.send(Err(anyhow!("ExecuteScript invoke failed: {err}")));
                    }
                }
            }
        }
    }

    fn to_wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn pwstr_to_string_free(ptr: PWSTR) -> String {
        if ptr.is_null() {
            String::new()
        } else {
            take_pwstr(ptr)
        }
    }

    fn extract_cookie_tuples(
        list: &webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2CookieList,
        out: &mut Vec<(String, String, String)>,
    ) {
        let mut count: u32 = 0;
        if unsafe { list.Count(&mut count) }.is_err() {
            return;
        }
        for i in 0..count {
            let Ok(cookie) = (unsafe { list.GetValueAtIndex(i) }) else {
                continue;
            };
            let (name, domain, value) = unsafe {
                let mut name_p = PWSTR::null();
                let mut domain_p = PWSTR::null();
                let mut value_p = PWSTR::null();
                let _ = cookie.Name(&mut name_p);
                let _ = cookie.Domain(&mut domain_p);
                let _ = cookie.Value(&mut value_p);
                (
                    pwstr_to_string_free(name_p),
                    pwstr_to_string_free(domain_p),
                    pwstr_to_string_free(value_p),
                )
            };
            out.push((name, domain, value));
        }
    }

    fn register_window_class() -> Result<()> {
        let mut reg_err: Option<windows::core::Error> = None;
        REGISTER_CLASS.call_once(|| unsafe {
            let hinstance = GetModuleHandleW(None)
                .ok()
                .map(|h| HINSTANCE(h.0))
                .unwrap_or_default();
            let cursor = LoadCursorW(None, IDC_ARROW).unwrap_or_default();
            let bg: HBRUSH = CreateSolidBrush(COLORREF(0x00181512));
            let wc = WNDCLASSW {
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(wnd_proc),
                hInstance: hinstance,
                hCursor: cursor,
                hbrBackground: bg,
                lpszClassName: WINDOW_CLASS_NAME,
                ..Default::default()
            };
            let atom = RegisterClassW(&wc);
            if atom == 0 {
                let err = windows::core::Error::from_win32();
                if err.code().0 != 0x8007_0582_u32 as i32 {
                    reg_err = Some(err);
                }
            }
        });
        if let Some(err) = reg_err {
            return Err(err.into());
        }
        Ok(())
    }

    unsafe extern "system" fn wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        let state_ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WindowState };
        match msg {
            WM_SIZE => {
                if !state_ptr.is_null() {
                    unsafe { (*state_ptr).resize_webview() };
                }
                LRESULT(0)
            }
            WM_USER_EXEC_CMD => {
                if !state_ptr.is_null() {
                    unsafe { (*state_ptr).process_commands() };
                }
                LRESULT(0)
            }
            WM_CLOSE => {
                if !state_ptr.is_null() {
                    unsafe { (*state_ptr).close_webview() };
                }
                let _ = unsafe { DestroyWindow(hwnd) };
                LRESULT(0)
            }
            WM_DESTROY => {
                if !state_ptr.is_null() {
                    unsafe {
                        let state = &mut *state_ptr;
                        state.close_webview();
                        state.control.alive.store(false, Ordering::Release);
                        state.control.hwnd_raw.store(0, Ordering::Release);
                    }
                }
                unsafe { PostQuitMessage(0) };
                LRESULT(0)
            }
            _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
        }
    }

    fn enable_dark_titlebar(hwnd: HWND) {
        let dark: BOOL = BOOL::from(true);
        unsafe {
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_USE_IMMERSIVE_DARK_MODE,
                (&dark as *const BOOL).cast(),
                std::mem::size_of::<BOOL>() as u32,
            );
        }
    }

    pub(super) struct WebView2Session {
        control: Arc<SharedControl>,
        thread: Option<std::thread::JoinHandle<()>>,
        _bridge: rc_net::LocalBridgeHandle,
    }

    impl WebView2Session {
        pub(super) async fn launch(
            profile_dir: PathBuf,
            pac_url: String,
            initial_url: String,
            visible: bool,
            bridge: rc_net::LocalBridgeHandle,
        ) -> Result<Self> {
            if !crate::webview2_login::is_webview2_available() {
                anyhow::bail!(
                    "Microsoft Edge WebView2 Runtime не установлен. Установи WebView2 Runtime с официального сайта Microsoft."
                );
            }

            let control = Arc::new(SharedControl::new());
            let (ready_tx, ready_rx) = oneshot::channel::<Result<()>>();
            let thread_control = control.clone();
            let thread_name = if visible {
                "nimbus-wv2-challenge"
            } else {
                "nimbus-wv2-session"
            };
            let thread = std::thread::Builder::new()
                .name(thread_name.to_string())
                .spawn(move || {
                    run_session_thread(profile_dir, pac_url, initial_url, visible, thread_control, ready_tx);
                })
                .map_err(|e| anyhow!("Не удалось запустить поток WebView2: {e}"))?;

            match tokio::time::timeout(Duration::from_secs(15), ready_rx).await {
                Ok(Ok(Ok(()))) => Ok(Self {
                    control,
                    thread: Some(thread),
                    _bridge: bridge,
                }),
                Ok(Ok(Err(err))) => {
                    let _ = tokio::task::spawn_blocking(move || {
                        let _ = thread.join();
                    })
                    .await;
                    Err(err)
                }
                Ok(Err(_)) => {
                    let _ = tokio::task::spawn_blocking(move || {
                        let _ = thread.join();
                    })
                    .await;
                    Err(anyhow!("Поток WebView2 завершился до инициализации"))
                }
                Err(_) => {
                    control.alive.store(false, Ordering::Release);
                    control.post_message(WM_CLOSE);
                    let _ = tokio::task::spawn_blocking(move || {
                        let _ = thread.join();
                    })
                    .await;
                    Err(anyhow!("Таймаут инициализации WebView2"))
                }
            }
        }

        pub(super) fn is_alive(&self) -> bool {
            self.control.alive.load(Ordering::Acquire)
        }

        pub(super) async fn set_cookie(
            &self,
            name: &str,
            value: &str,
            domain: &str,
            http_only: bool,
        ) -> Result<()> {
            let (tx, rx) = oneshot::channel();
            self.control.enqueue(WvCmd::SetCookie {
                name: name.to_string(),
                value: value.to_string(),
                domain: domain.to_string(),
                http_only,
                reply: tx,
            })?;
            tokio::time::timeout(Duration::from_secs(5), rx)
                .await
                .map_err(|_| anyhow!("Таймаут установки cookie в WebView2"))?
                .map_err(|_| anyhow!("Сессия WebView2 закрыта"))?
        }

        pub(super) async fn navigate(&self, url: &str) -> Result<()> {
            let (tx, rx) = oneshot::channel();
            self.control.enqueue(WvCmd::Navigate {
                url: url.to_string(),
                reply: tx,
            })?;
            tokio::time::timeout(Duration::from_secs(5), rx)
                .await
                .map_err(|_| anyhow!("Таймаут навигации WebView2"))?
                .map_err(|_| anyhow!("Сессия WebView2 закрыта"))?
        }

        pub(super) async fn get_challenge_cookies(&self) -> Result<HashMap<String, String>> {
            let (tx, rx) = oneshot::channel();
            self.control.enqueue(WvCmd::GetCookies { reply: tx })?;
            tokio::time::timeout(Duration::from_secs(5), rx)
                .await
                .map_err(|_| anyhow!("Таймаут чтения cookies в WebView2"))?
                .map_err(|_| anyhow!("Сессия WebView2 закрыта"))?
        }

        pub(super) async fn get_datadome_cookies(&self) -> Result<(Option<String>, Option<String>)> {
            let (tx, rx) = oneshot::channel();
            self.control.enqueue(WvCmd::GetDatadomeCookies { reply: tx })?;
            tokio::time::timeout(Duration::from_secs(5), rx)
                .await
                .map_err(|_| anyhow!("Таймаут чтения datadome cookies в WebView2"))?
                .map_err(|_| anyhow!("Сессия WebView2 закрыта"))?
        }

        pub(super) fn take_challenge_cookie(&self) -> Option<String> {
            self.control
                .latest_challenge_cookie
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take()
        }

        pub(super) async fn eval_sync_string(&self, script: &str, timeout: Duration) -> Result<String> {
            let (tx, rx) = oneshot::channel();
            self.control.enqueue(WvCmd::EvalSync {
                script: script.to_string(),
                reply: tx,
            })?;
            tokio::time::timeout(timeout, rx)
                .await
                .map_err(|_| anyhow!("Таймаут выполнения JS в WebView2"))?
                .map_err(|_| anyhow!("Сессия WebView2 закрыта"))?
        }

        pub(super) async fn eval_async_string(
            &self,
            async_expr: &str,
            timeout: Duration,
        ) -> Result<String> {
            let req_id = ASYNC_REQ_SEQ.fetch_add(1, Ordering::Relaxed);
            let (tx, rx) = oneshot::channel();
            self.control.enqueue(WvCmd::EvalAsync {
                req_id,
                script: async_expr.to_string(),
                reply: tx,
            })?;
            tokio::time::timeout(timeout, rx)
                .await
                .map_err(|_| anyhow!("Таймаут async JS в WebView2"))?
                .map_err(|_| anyhow!("Сессия WebView2 закрыта"))?
        }

        pub(super) async fn inspect_page_state(&self) -> Result<BrowserPageState> {
            const JS: &str = r#"(() => {
                const bodyText = (document.body && document.body.innerText || '').slice(0, 4000);
                const hasFrame = Boolean(document.querySelector(
                    'iframe[src*="captcha-delivery"], iframe[src*="datadome"], #ddChallengeContainer, .dd-challenge'
                ));
                return JSON.stringify({
                    href: String(location.href || ''),
                    title: String(document.title || ''),
                    bodyText,
                    readyState: String(document.readyState || ''),
                    hasChallengeIframe: hasFrame,
                });
            })()"#;
            let raw = self.eval_sync_string(JS, Duration::from_secs(4)).await?;
            let val: serde_json::Value = serde_json::from_str(&raw)?;
            Ok(BrowserPageState {
                href: val["href"].as_str().unwrap_or("").to_string(),
                title: val["title"].as_str().unwrap_or("").to_string(),
                body_text: val["bodyText"].as_str().unwrap_or("").to_string(),
                ready_state: val["readyState"].as_str().unwrap_or("").to_string(),
                has_challenge_iframe: val["hasChallengeIframe"].as_bool().unwrap_or(false),
            })
        }

        pub(super) async fn execute_fetch(
            &self,
            req: &BrowserFetchRequest,
        ) -> Result<BrowserFetchOutcome> {
            let url_json = serde_json::to_string(&req.url)?;
            let method_json = serde_json::to_string(&req.method)?;
            let token_json = serde_json::to_string(&req.oauth_token)?;
            let js = format!(
                r#"(async () => {{
                    try {{
                        const headers = {{
                            'Accept': 'application/json, text/javascript, */*; q=0.01',
                        }};
                        const tok = {token_json};
                        if (tok) {{
                            headers['Authorization'] = 'OAuth ' + tok;
                        }}
                        const res = await fetch({url_json}, {{
                            method: {method_json},
                            credentials: 'include',
                            headers,
                        }});
                        const text = await res.text().catch(() => '');
                        const lower = text.toLowerCase();
                        const hasChallenge =
                            res.headers.get('x-dd-b') !== null ||
                            res.headers.get('x-datadome') !== null ||
                            lower.includes('captcha-delivery') ||
                            lower.includes('geo.captcha') ||
                            lower.includes('datadome') ||
                            lower.includes('temporarily restricted') ||
                            lower.includes('временно ограничен');
                        let challengeUrl = null;
                        try {{
                            const j = JSON.parse(text);
                            if (j && typeof j.url === 'string') challengeUrl = j.url;
                        }} catch (_) {{}}
                        return JSON.stringify({{
                            ok: res.ok,
                            status: res.status,
                            hasChallenge,
                            challengeUrl,
                            bodyHead: text.slice(0, 512),
                        }});
                    }} catch (e) {{
                        return JSON.stringify({{ networkError: String(e || 'fetch error') }});
                    }}
                }})()"#
            );
            let raw = self.eval_async_string(&js, Duration::from_secs(15)).await?;
            Ok(parse_browser_fetch_outcome(&raw))
        }

        pub(super) async fn probe_soundcloud_access(&self) -> Result<bool> {
            const JS: &str = r#"(async () => {
                try {
                    const res = await fetch('https://soundcloud.com/', {
                        method: 'GET',
                        credentials: 'include',
                        cache: 'no-store',
                    });
                    const text = await res.text().catch(() => '');
                    const lower = text.toLowerCase();
                    const blocked =
                        res.status === 403 ||
                        res.headers.get('x-dd-b') !== null ||
                        res.headers.get('x-datadome') !== null ||
                        lower.includes('captcha-delivery') ||
                        lower.includes('geo.captcha') ||
                        lower.includes('access is temporarily restricted') ||
                        lower.includes('доступ временно ограничен');
                    return (res.ok && !blocked) ? 'ok' : 'blocked';
                } catch (_) {
                    return 'error';
                }
            })()"#;
            let out = self.eval_async_string(JS, Duration::from_secs(10)).await?;
            Ok(out == "ok")
        }
    }

    impl Drop for WebView2Session {
        fn drop(&mut self) {
            self.control.alive.store(false, Ordering::Release);
            self.control.post_message(WM_CLOSE);
            if let Some(handle) = self.thread.take() {
                let _ = handle.join();
            }
        }
    }

    fn run_session_thread(
        profile_dir: PathBuf,
        pac_url: String,
        initial_url: String,
        visible: bool,
        control: Arc<SharedControl>,
        ready_tx: oneshot::Sender<Result<()>>,
    ) {
        let mut ready_tx = Some(ready_tx);
        let init_result = (|| -> Result<()> {
            let _com = ComGuard::init_sta()?;
            register_window_class()?;

            let hinstance = unsafe {
                GetModuleHandleW(None)
                    .ok()
                    .map(|h| HINSTANCE(h.0))
                    .unwrap_or_default()
            };
            let screen_w = unsafe { GetSystemMetrics(SM_CXSCREEN) };
            let screen_h = unsafe { GetSystemMetrics(SM_CYSCREEN) };
            let (base_w, base_h) = if visible { (560, 720) } else { (1280, 800) };
            let init_x = ((screen_w - base_w) / 2).max(40);
            let init_y = ((screen_h - base_h) / 2).max(40);

            let hwnd = unsafe {
                CreateWindowExW(
                    Default::default(),
                    WINDOW_CLASS_NAME,
                    WINDOW_TITLE,
                    WS_OVERLAPPEDWINDOW,
                    init_x,
                    init_y,
                    base_w,
                    base_h,
                    None,
                    None,
                    Some(hinstance),
                    None,
                )?
            };
            if visible {
                enable_dark_titlebar(hwnd);
                let dpi = unsafe { GetDpiForWindow(hwnd) };
                if dpi > 96 {
                    let w = (base_w as f32 * dpi as f32 / 96.0).round() as i32;
                    let h = (base_h as f32 * dpi as f32 / 96.0).round() as i32;
                    let x = ((screen_w - w) / 2).max(20);
                    let y = ((screen_h - h) / 2).max(20);
                    unsafe {
                        let _ = SetWindowPos(
                            hwnd,
                            None,
                            x,
                            y,
                            w,
                            h,
                            SWP_NOZORDER | SWP_NOACTIVATE,
                        );
                    }
                }
            }

            let pending_async: Rc<RefCell<HashMap<u64, oneshot::Sender<Result<String>>>>> =
                Rc::new(RefCell::new(HashMap::new()));
            let mut state = Box::new(WindowState {
                hwnd,
                visible,
                controller: None,
                webview: None,
                cookie_manager: None,
                web_msg_token: 0,
                pending_async: pending_async.clone(),
                control: control.clone(),
            });
            unsafe {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, (&mut *state as *mut WindowState) as isize);
            }
            control.hwnd_raw.store(hwnd.0 as isize, Ordering::Release);

            struct StatePtrCleanup(HWND);
            impl Drop for StatePtrCleanup {
                fn drop(&mut self) {
                    unsafe {
                        SetWindowLongPtrW(self.0, GWLP_USERDATA, 0);
                    }
                }
            }
            let _state_cleanup = StatePtrCleanup(hwnd);

            if visible {
                unsafe {
                    let _ = ShowWindow(hwnd, SW_SHOW);
                    let _ = SetForegroundWindow(hwnd);
                }
            }

            let options = CoreWebView2EnvironmentOptions::default();
            if !pac_url.is_empty() {
                unsafe {
                    options.set_additional_browser_arguments(format!("--proxy-pac-url={pac_url}"));
                }
            }
            let env_options: ICoreWebView2EnvironmentOptions = options.into();
            let user_data_wide = to_wide(&profile_dir.to_string_lossy());

            let environment = {
                let (tx, rx) = std::sync::mpsc::channel();
                let user_data_ptr = user_data_wide.as_ptr();
                CreateCoreWebView2EnvironmentCompletedHandler::wait_for_async_operation(
                    Box::new(move |handler| unsafe {
                        CreateCoreWebView2EnvironmentWithOptions(
                            PCWSTR::null(),
                            PCWSTR::from_raw(user_data_ptr),
                            &env_options,
                            &handler,
                        )
                        .map_err(webview2_com::Error::WindowsError)
                    }),
                    Box::new(move |hr, env| {
                        hr?;
                        tx.send(env.ok_or_else(|| windows::core::Error::from(E_POINTER)))
                            .map_err(|_| windows::core::Error::from(E_POINTER))?;
                        Ok(())
                    }),
                )
                .map_err(|e| anyhow!("WebView2 environment error: {e}"))?;
                rx.recv()
                    .map_err(|_| anyhow!("WebView2 environment channel closed"))?
                    .map_err(|e| anyhow!("WebView2 environment init failed: {e}"))?
            };

            let controller = {
                let env_for_ctrl = environment.clone();
                let (tx, rx) = std::sync::mpsc::channel();
                CreateCoreWebView2ControllerCompletedHandler::wait_for_async_operation(
                    Box::new(move |handler| unsafe {
                        env_for_ctrl
                            .CreateCoreWebView2Controller(hwnd, &handler)
                            .map_err(webview2_com::Error::WindowsError)
                    }),
                    Box::new(move |hr, ctrl| {
                        hr?;
                        tx.send(ctrl.ok_or_else(|| windows::core::Error::from(E_POINTER)))
                            .map_err(|_| windows::core::Error::from(E_POINTER))?;
                        Ok(())
                    }),
                )
                .map_err(|e| anyhow!("WebView2 controller error: {e}"))?;
                rx.recv()
                    .map_err(|_| anyhow!("WebView2 controller channel closed"))?
                    .map_err(|e| anyhow!("WebView2 controller init failed: {e}"))?
            };

            let webview = unsafe { controller.CoreWebView2()? };
            let webview2: ICoreWebView2_2 = webview.cast()?;
            let cookie_manager = unsafe { webview2.CookieManager()? };

            if let Ok(settings) = unsafe { webview.Settings() } {
                unsafe {
                    let _ = settings.SetIsStatusBarEnabled(false);
                    let _ = settings.SetIsWebMessageEnabled(true);
                    let _ = settings.SetAreDefaultContextMenusEnabled(visible);
                    let _ = settings.SetIsZoomControlEnabled(visible);
                }
            }

            let pending_for_msg = pending_async.clone();
            let control_for_msg = control.clone();
            let msg_handler = WebMessageReceivedEventHandler::create(Box::new(move |_, args_opt| {
                let Some(args) = args_opt else {
                    return Ok(());
                };
                let mut raw_ptr = PWSTR::null();
                if unsafe { args.TryGetWebMessageAsString(&mut raw_ptr) }.is_err() {
                    return Ok(());
                }
                let text = pwstr_to_string_free(raw_ptr);
                if let Ok(val) = serde_json::from_str::<serde_json::Value>(&text) {
                    if let Some(req_id) = val.get("__nimbusReqId").and_then(|v| v.as_u64())
                        && let Some(tx) = pending_for_msg.borrow_mut().remove(&req_id)
                    {
                        let payload = val
                            .get("payload")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        let _ = tx.send(Ok(payload));
                    } else if let Some(raw_cookie) =
                        val.get("__nimbusChallengeCookie").and_then(|v| v.as_str())
                        && let Some(dd_val) = parse_datadome_cookie_value(raw_cookie)
                    {
                        let mut slot = control_for_msg
                            .latest_challenge_cookie
                            .lock()
                            .unwrap_or_else(|e| e.into_inner());
                        *slot = Some(dd_val);
                    }
                }
                Ok(())
            }));
            let mut web_msg_token: i64 = 0;
            unsafe {
                let _ = webview.add_WebMessageReceived(&msg_handler, &mut web_msg_token);
            }

            if visible {
                // When a DataDome challenge URL is opened top-level (without a SoundCloud parent
                // frame), its completion handler calls `window.parent.postMessage({ cookie })`.
                // Forward only verified `captcha-delivery.com` completion messages to the host so
                // it can persist the fresh cookie onto `.soundcloud.com` and run the real probe.
                const MSG_BRIDGE_JS: &str = r#"(() => {
                    if (window.__nimbusDdBridgeInstalled) return;
                    window.__nimbusDdBridgeInstalled = true;
                    window.addEventListener('message', (event) => {
                        try {
                            const origin = String(event.origin || '');
                            const u = new URL(origin);
                            const h = u.hostname.toLowerCase();
                            if (u.protocol !== 'https:' || (h !== 'captcha-delivery.com' && !h.endsWith('.captcha-delivery.com'))) {
                                return;
                            }
                            const data = typeof event.data === 'string' ? JSON.parse(event.data) : event.data;
                            if (data && typeof data.cookie === 'string' && data.cookie.toLowerCase().includes('datadome=')) {
                                window.chrome.webview.postMessage(JSON.stringify({ __nimbusChallengeCookie: data.cookie }));
                            }
                        } catch (_) {}
                    }, false);
                })();"#;
                let bridge_wide = to_wide(MSG_BRIDGE_JS);
                let bridge_handler =
                    AddScriptToExecuteOnDocumentCreatedCompletedHandler::create(Box::new(|_, _| {
                        Ok(())
                    }));
                unsafe {
                    let _ = webview.AddScriptToExecuteOnDocumentCreated(
                        PCWSTR::from_raw(bridge_wide.as_ptr()),
                        &bridge_handler,
                    );
                }
            }

            state.controller = Some(controller);
            state.webview = Some(webview.clone());
            state.cookie_manager = Some(cookie_manager);
            state.web_msg_token = web_msg_token;

            state.resize_webview();
            if let Some(ref ctrl) = state.controller {
                unsafe {
                    let _ = ctrl.SetIsVisible(visible);
                }
            }

            let url_wide = to_wide(&initial_url);
            unsafe {
                webview.Navigate(PCWSTR::from_raw(url_wide.as_ptr()))?;
            }

            if let Some(tx) = ready_tx.take() {
                let _ = tx.send(Ok(()));
            }

            let mut msg = MSG::default();
            loop {
                let ret = unsafe { GetMessageW(&mut msg, None, 0, 0).0 };
                if ret <= 0 {
                    break;
                }
                unsafe {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }

            state.close_webview();
            drop(state);
            drop(webview2);
            drop(webview);
            drop(environment);
            Ok(())
        })();

        control.alive.store(false, Ordering::Release);
        control.hwnd_raw.store(0, Ordering::Release);
        if let Some(tx) = ready_tx.take()
            && let Err(err) = init_result
        {
            let _ = tx.send(Err(err));
        }
    }
}

/// Persistent hidden Microsoft Edge WebView2 session sharing one `user_data_folder` and local
/// DPI-bypass bridge so `like`/`unlike` requests execute with a genuine browser TLS/JS fingerprint
/// without spawning external browser processes or remote debugging ports.
pub struct PersistentBrowserSession {
    #[cfg(target_os = "windows")]
    wv2: wv2_session::WebView2Session,
    #[cfg(target_os = "windows")]
    last_token: Option<String>,
}

impl PersistentBrowserSession {
    pub async fn launch_headless(net: Arc<NetClient>, profile_dir: PathBuf) -> Result<Self> {
        #[cfg(not(target_os = "windows"))]
        {
            let _ = (net, profile_dir);
            anyhow::bail!("Встроенная сессия WebView2 поддерживается только на Windows");
        }

        #[cfg(target_os = "windows")]
        {
            std::fs::create_dir_all(&profile_dir)
                .context("Не удалось создать постоянный профиль WebView2")?;

            let bridge = rc_net::start_local_bridge(net.clone(), 0)
                .await
                .context("Не удалось запустить локальный обход для WebView2")?;
            let pac_url = bridge.pac_url();

            let net_warm = net.clone();
            let _ = tokio::time::timeout(Duration::from_secs(3), async move {
                tokio::join!(
                    net_warm.ensure_strategy_for_host("soundcloud.com", 443),
                    net_warm.ensure_strategy_for_host("api-v2.soundcloud.com", 443),
                    net_warm.ensure_strategy_for_host("api.soundcloud.com", 443),
                );
            })
            .await;

            let wv2 = wv2_session::WebView2Session::launch(
                profile_dir,
                pac_url,
                SOUNDCLOUD_HOME_URL.to_string(),
                false,
                bridge,
            )
            .await?;

            Ok(Self {
                wv2,
                last_token: None,
            })
        }
    }

    pub fn is_alive(&mut self) -> bool {
        #[cfg(target_os = "windows")]
        {
            self.wv2.is_alive()
        }
        #[cfg(not(target_os = "windows"))]
        {
            false
        }
    }

    pub async fn execute_fetch(
        &mut self,
        req: &BrowserFetchRequest,
    ) -> Result<(BrowserFetchOutcome, HashMap<String, String>)> {
        #[cfg(not(target_os = "windows"))]
        {
            let _ = req;
            anyhow::bail!("Встроенная сессия WebView2 поддерживается только на Windows");
        }

        #[cfg(target_os = "windows")]
        {
            if self.last_token != req.oauth_token {
                if let Some(ref tok) = req.oauth_token {
                    let _ = self
                        .wv2
                        .set_cookie("oauth_token", tok, ".soundcloud.com", true)
                        .await;
                }
                self.last_token = req.oauth_token.clone();
            }

            // Ensure page is settled on soundcloud.com origin before sending CORS fetch().
            let mut state = self.wv2.inspect_page_state().await.unwrap_or_default();
            if !state.is_soundcloud_origin() {
                let _ = self.wv2.navigate(SOUNDCLOUD_HOME_URL).await;
                let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
                while tokio::time::Instant::now() < deadline {
                    tokio::time::sleep(Duration::from_millis(350)).await;
                    if let Ok(s) = self.wv2.inspect_page_state().await {
                        state = s;
                        if state.is_soundcloud_origin()
                            && (state.ready_state == "complete" || state.is_challenge_or_block())
                        {
                            break;
                        }
                    }
                }
            } else if state.ready_state != "complete" && !state.is_challenge_or_block() {
                let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
                while tokio::time::Instant::now() < deadline {
                    tokio::time::sleep(Duration::from_millis(300)).await;
                    if let Ok(s) = self.wv2.inspect_page_state().await {
                        state = s;
                        if state.ready_state == "complete" || state.is_challenge_or_block() {
                            break;
                        }
                    }
                }
            }

            let cookies = self.wv2.get_challenge_cookies().await.unwrap_or_default();
            if state.is_challenge_or_block() {
                return Ok((
                    BrowserFetchOutcome::Challenge {
                        challenge_url: is_valid_challenge_url(&state.href)
                            .then_some(state.href.clone()),
                    },
                    cookies,
                ));
            }

            let outcome = self.wv2.execute_fetch(req).await?;
            let final_cookies = self.wv2.get_challenge_cookies().await.unwrap_or(cookies);
            Ok((outcome, final_cookies))
        }
    }
}

/// Opens a compact visible native WebView2 window sharing `profile_dir` so the user can complete
/// DataDome verification themselves.
///
/// Never closes on a timer or merely because a `datadome` cookie appeared — waits until the page
/// leaves the challenge/block screen AND a real API probe succeeds, or until the user closes the window.
pub async fn open_challenge_window_persistent(
    net: Arc<NetClient>,
    profile_dir: PathBuf,
    challenge_url: Option<&str>,
    previous_datadome: Option<&str>,
    probe: Option<&BrowserFetchRequest>,
) -> Result<(HashMap<String, String>, Option<BrowserFetchOutcome>)> {
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (net, profile_dir, challenge_url, previous_datadome, probe);
        anyhow::bail!(
            "Окно проверки безопасности поддерживается только на Windows. Пройди проверку на soundcloud.com."
        );
    }

    #[cfg(target_os = "windows")]
    {
        let target_url = challenge_url
            .filter(|u| is_valid_challenge_url(u))
            .unwrap_or(SOUNDCLOUD_HOME_URL);

        std::fs::create_dir_all(&profile_dir)
            .context("Не удалось создать постоянный профиль окна проверки")?;

        let bridge = rc_net::start_local_bridge(net.clone(), 0)
            .await
            .context("Не удалось запустить локальный обход для окна проверки безопасности")?;
        let pac_url = bridge.pac_url();

        let net_warm = net.clone();
        let _ = tokio::time::timeout(Duration::from_secs(3), async move {
            tokio::join!(
                net_warm.ensure_strategy_for_host("soundcloud.com", 443),
                net_warm.ensure_strategy_for_host("api-v2.soundcloud.com", 443),
                net_warm.ensure_strategy_for_host("api.soundcloud.com", 443),
                net_warm.ensure_strategy_for_host("geo.captcha-delivery.com", 443),
            );
        })
        .await;

        let wv2 = wv2_session::WebView2Session::launch(
            profile_dir,
            pac_url,
            target_url.to_string(),
            true,
            bridge,
        )
        .await?;

        let mut seeded_token = false;
        let mut last_probe_at: Option<tokio::time::Instant> = None;
        let mut last_probed_dd: Option<String> = None;
        let mut clean_since: Option<tokio::time::Instant> = None;
        let mut active_challenge_cid: Option<String> = challenge_url.and_then(extract_challenge_cid);
        let mut last_applied_fresh_dd: Option<String> = None;
        let mut last_navigated_challenge: Option<String> =
            challenge_url.filter(|u| is_valid_challenge_url(u)).map(str::to_string);

        // Snapshot whatever stale cookie exists before the user completes verification so we only
        // trigger a post-challenge navigation when a genuinely NEW `datadome` cookie appears.
        let mut baseline_dd: Option<String> = previous_datadome.map(str::to_string);
        if let Ok((sc_dd, _)) = wv2.get_datadome_cookies().await
            && baseline_dd.is_none()
        {
            baseline_dd = sc_dd;
        }

        loop {
            if !wv2.is_alive() {
                anyhow::bail!("Окно проверки безопасности закрыто до завершения проверки");
            }

            if !seeded_token
                && let Some(tok) = probe.and_then(|p| p.oauth_token.as_deref())
            {
                let _ = wv2
                    .set_cookie("oauth_token", tok, ".soundcloud.com", true)
                    .await;
                seeded_token = true;
            }

            // Capture any fresh `datadome` cookie emitted by DataDome's `postMessage` completion
            // handler while opened standalone, and apply it onto `.soundcloud.com` before verifying.
            let msg_dd = wv2.take_challenge_cookie();
            if let Some(fresh_dd) = msg_dd
                && is_fresh_datadome_cookie(
                    &fresh_dd,
                    baseline_dd.as_deref(),
                    active_challenge_cid.as_deref(),
                )
                && last_applied_fresh_dd.as_deref() != Some(fresh_dd.as_str())
            {
                last_applied_fresh_dd = Some(fresh_dd.clone());
                let _ = wv2
                    .set_cookie("datadome", &fresh_dd, ".soundcloud.com", false)
                    .await;
                let _ = wv2.navigate(SOUNDCLOUD_HOME_URL).await;
                clean_since = None;
                last_probe_at = None;
                tokio::time::sleep(Duration::from_millis(600)).await;
                continue;
            }

            if let Ok(state) = wv2.inspect_page_state().await {
                if state.is_challenge_or_block() {
                    clean_since = None;
                    // Even while still displaying the standalone `captcha-delivery.com` green checkmark,
                    // poll cookies directly and prefer a genuinely fresh cookie over a stale `.soundcloud.com` one.
                    if let Ok((sc_dd, cap_dd)) = wv2.get_datadome_cookies().await {
                        let fresh_candidate = cap_dd
                            .into_iter()
                            .chain(sc_dd)
                            .find(|c| {
                                is_fresh_datadome_cookie(
                                    c,
                                    baseline_dd.as_deref(),
                                    active_challenge_cid.as_deref(),
                                ) && last_applied_fresh_dd.as_deref() != Some(c.as_str())
                            });
                        if let Some(fresh_dd) = fresh_candidate {
                            last_applied_fresh_dd = Some(fresh_dd.clone());
                            let _ = wv2
                                .set_cookie("datadome", &fresh_dd, ".soundcloud.com", false)
                                .await;
                            let _ = wv2.navigate(SOUNDCLOUD_HOME_URL).await;
                            last_probe_at = None;
                            tokio::time::sleep(Duration::from_millis(600)).await;
                            continue;
                        }
                    }
                } else if state.is_soundcloud_origin() && state.ready_state == "complete" {
                    let first_clean = clean_since.get_or_insert_with(tokio::time::Instant::now);
                    let cookies = wv2.get_challenge_cookies().await.unwrap_or_default();
                    let current_dd = cookies.get("datadome").cloned();
                    let cookie_changed = current_dd != last_probed_dd;
                    let cooldown_elapsed =
                        last_probe_at.is_none_or(|t| t.elapsed() >= Duration::from_secs(3));

                    if first_clean.elapsed() >= Duration::from_millis(800)
                        && (cookie_changed || cooldown_elapsed)
                    {
                        last_probe_at = Some(tokio::time::Instant::now());
                        last_probed_dd = current_dd.clone();
                        if let Some(req) = probe {
                            match wv2.execute_fetch(req).await {
                                Ok(outcome @ BrowserFetchOutcome::Success { .. })
                                | Ok(outcome @ BrowserFetchOutcome::HttpError { .. }) => {
                                    let final_cookies =
                                        wv2.get_challenge_cookies().await.unwrap_or(cookies);
                                    let _ = tokio::task::spawn_blocking(move || drop(wv2)).await;
                                    return Ok((final_cookies, Some(outcome)));
                                }
                                Ok(BrowserFetchOutcome::Challenge { challenge_url: next_url }) => {
                                    clean_since = None;
                                    // Update baseline so the next completion is recognized as fresh,
                                    // and actually display the new challenge URL to the user.
                                    if current_dd.is_some() {
                                        baseline_dd = current_dd;
                                    }
                                    if let Some(next) = next_url.filter(|u| is_valid_challenge_url(u))
                                        && last_navigated_challenge.as_deref() != Some(next.as_str())
                                    {
                                        active_challenge_cid = extract_challenge_cid(&next);
                                        last_navigated_challenge = Some(next.clone());
                                        let _ = wv2.navigate(&next).await;
                                    }
                                }
                                Ok(BrowserFetchOutcome::NetworkError(_)) | Err(_) => {}
                            }
                        } else if let Ok(true) = wv2.probe_soundcloud_access().await {
                            let final_cookies =
                                wv2.get_challenge_cookies().await.unwrap_or(cookies);
                            let _ = tokio::task::spawn_blocking(move || drop(wv2)).await;
                            return Ok((final_cookies, None));
                        }
                    }
                } else if !state.is_soundcloud_origin()
                    && state.ready_state == "complete"
                    && !state.href.starts_with("about:")
                {
                    let first_clean = clean_since.get_or_insert_with(tokio::time::Instant::now);
                    if first_clean.elapsed() >= Duration::from_secs(2) {
                        let _ = wv2.navigate(SOUNDCLOUD_HOME_URL).await;
                        clean_since = None;
                    }
                }
            }

            tokio::time::sleep(Duration::from_millis(450)).await;
        }
    }
}

/// Opens a compact visible native WebView2 window pointing to the DataDome challenge URL so the
/// user can complete verification.
pub async fn open_challenge_window_for_user(
    net: Arc<NetClient>,
    challenge_url: Option<&str>,
    previous_datadome: Option<&str>,
) -> Result<HashMap<String, String>> {
    let profile_dir = default_persistent_browser_dir();
    let (cookies, _) =
        open_challenge_window_persistent(net, profile_dir, challenge_url, previous_datadome, None)
            .await?;
    Ok(cookies)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_serializes_session_cookies_excluding_oauth_token() {
        let mut headers = HeaderMap::new();
        headers.append(
            http::header::SET_COOKIE,
            "datadome=abc_123.XYZ~ok; Path=/; Secure; SameSite=Lax"
                .parse()
                .unwrap(),
        );
        headers.append(
            http::header::SET_COOKIE,
            "sc_anonymous_id=12-34-56; Path=/; Domain=.soundcloud.com"
                .parse()
                .unwrap(),
        );
        headers.append(
            http::header::SET_COOKIE,
            "oauth_token=must-not-be-stored-here; Path=/".parse().unwrap(),
        );
        headers.append(
            http::header::SET_COOKIE,
            "datadome=expired_val; Max-Age=0; Path=/".parse().unwrap(),
        );

        let parsed = parse_set_cookies(&headers);
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed.get("datadome").map(String::as_str), Some("abc_123.XYZ~ok"));
        assert_eq!(parsed.get("sc_anonymous_id").map(String::as_str), Some("12-34-56"));
        assert!(!parsed.contains_key("oauth_token"));

        let header = build_cookie_header(&parsed).unwrap();
        assert_eq!(header, "datadome=abc_123.XYZ~ok; sc_anonymous_id=12-34-56");
    }

    #[test]
    fn detects_datadome_response_and_extracts_validated_challenge_url() {
        let mut headers = HeaderMap::new();
        headers.insert("x-dd-b", "1".parse().unwrap());
        let json_body = br#"{"url":"https://geo.captcha-delivery.com/captcha/?initialCid=init1&cid=old_cid&referer=https%3A%2F%2Fsoundcloud.com"}"#;
        assert!(is_datadome_challenge_response(
            StatusCode::FORBIDDEN,
            &headers,
            json_body
        ));
        let url = extract_datadome_challenge_url(&headers, json_body).unwrap();
        assert!(url.starts_with("https://geo.captcha-delivery.com/captcha/"));
        assert!(!is_valid_challenge_url("https://evil.example/captcha"));
        assert!(!is_valid_challenge_url("http://geo.captcha-delivery.com/captcha"));

        assert!(!is_fresh_datadome_cookie("old_cid", Some("old_cid"), None));
        assert!(!is_fresh_datadome_cookie("old_cid", None, Some("old_cid")));
        assert!(is_fresh_datadome_cookie("new_fresh_dd", Some("old_cid"), Some("old_cid")));
    }

    #[test]
    fn extracts_challenge_cookies_preferring_soundcloud_domain() {
        let cookies = collect_challenge_cookies([
            ("datadome", ".evil.example", "bad_dd"),
            ("datadome", ".captcha-delivery.com", "cap_dd"),
            ("datadome", ".soundcloud.com", "sc_dd"),
            ("sc_anonymous_id", ".soundcloud.com", "anon_1"),
            ("sc_anonymous_id", ".captcha-delivery.com", "bad_anon"),
        ]);
        assert_eq!(cookies.get("datadome").map(String::as_str), Some("sc_dd"));
        assert_eq!(
            cookies.get("sc_anonymous_id").map(String::as_str),
            Some("anon_1")
        );
    }

    #[test]
    fn detects_block_and_challenge_pages_in_english_and_russian() {
        assert!(is_challenge_or_block_page(
            "https://geo.captcha-delivery.com/captcha/?initialCid=abc",
            "",
            "",
            false
        ));
        assert!(is_challenge_or_block_page(
            "https://soundcloud.com/",
            "soundcloud.com",
            "Доступ временно ограничен. Вы видите эту страницу...",
            false
        ));
        assert!(is_challenge_or_block_page(
            "https://soundcloud.com/",
            "Access is temporarily restricted",
            "Slide right to complete the puzzle",
            false
        ));
        assert!(is_challenge_or_block_page(
            "https://soundcloud.com/",
            "SoundCloud",
            "Normal looking text",
            true
        ));
        assert!(is_challenge_or_block_page(
            "https://soundcloud.com/",
            "SoundCloud",
            "Подтвердите, что вы не робот",
            false
        ));
        assert!(!is_challenge_or_block_page(
            "https://soundcloud.com/",
            "Stream and listen to music online for free with SoundCloud",
            "Discover tracks and playlists on SoundCloud",
            false
        ));
    }

    #[test]
    fn parses_browser_fetch_outcomes_accurately() {
        assert_eq!(
            parse_browser_fetch_outcome(
                r#"{"ok":true,"status":200,"hasChallenge":false,"challengeUrl":null,"bodyHead":"{}"}"#
            ),
            BrowserFetchOutcome::Success {
                status: 200,
                body: "{}".to_string()
            }
        );
        assert_eq!(
            parse_browser_fetch_outcome(
                r#"{"ok":true,"status":200,"hasChallenge":false,"challengeUrl":null,"bodyHead":"<!DOCTYPE html><html>blocked</html>"}"#
            ),
            BrowserFetchOutcome::Challenge {
                challenge_url: None
            }
        );
        assert_eq!(
            parse_browser_fetch_outcome(
                r#"{"ok":false,"status":403,"hasChallenge":true,"challengeUrl":"https://geo.captcha-delivery.com/captcha/?cid=1","bodyHead":"{\"url\":\"https://geo.captcha-delivery.com/captcha/?cid=1\"}"}"#
            ),
            BrowserFetchOutcome::Challenge {
                challenge_url: Some("https://geo.captcha-delivery.com/captcha/?cid=1".to_string())
            }
        );
        assert_eq!(
            parse_browser_fetch_outcome(
                r#"{"ok":false,"status":401,"hasChallenge":false,"challengeUrl":null,"bodyHead":"unauthorized"}"#
            ),
            BrowserFetchOutcome::HttpError {
                status: 401,
                body: "unauthorized".to_string()
            }
        );
    }

    #[test]
    fn extracts_challenge_cid_and_datadome_cookie_value() {
        assert_eq!(
            extract_challenge_cid(
                "https://geo.captcha-delivery.com/captcha/?initialCid=init_1&cid=active_cid&referer=https%3A%2F%2Fsoundcloud.com"
            )
            .as_deref(),
            Some("active_cid")
        );
        assert_eq!(
            extract_challenge_cid("https://geo.captcha-delivery.com/captcha/?initialCid=only_init")
                .as_deref(),
            Some("only_init")
        );
        assert_eq!(
            parse_datadome_cookie_value("datadome=fresh_Val_123~ok; Path=/; Secure; SameSite=Lax")
                .as_deref(),
            Some("fresh_Val_123~ok")
        );
        assert_eq!(parse_datadome_cookie_value("other=123; Path=/"), None);
    }

    #[test]
    fn detects_russian_block_page_in_http_response() {
        let headers = HeaderMap::new();
        let body = "<html><body>Доступ временно ограничен</body></html>".as_bytes();
        assert!(is_datadome_challenge_response(
            StatusCode::FORBIDDEN,
            &headers,
            body
        ));
    }
}
