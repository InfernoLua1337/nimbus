use crate::auth;
use crate::models::{
    ArtistPage, FeedItem, HomeShelf, Paged, Playlist, ResolvedEntity, SearchResults,
    SocialOverview, Track, TrackComment, UserProfile, is_ad_or_promoted, resample_waveform,
};
use crate::storage::{SocialKind, Storage};
use anyhow::{Context, Result, anyhow};
use bytes::Bytes;
use http::Method;
use parking_lot::RwLock;
use rc_net::NetClient;
use serde::Deserialize;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::Mutex;
use url::{Url, form_urlencoded};

pub(crate) const DEFAULT_APP_VERSION: &str = "1770000000";

#[derive(Debug)]
pub struct SecurityChallenge {
    pub operation: MutationOp,
    pub challenge_url: Option<String>,
}

impl fmt::Display for SecurityChallenge {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "SoundCloud запросил проверку безопасности (CAPTCHA) при операции «{}»", self.operation.label_ru())
    }
}

impl std::error::Error for SecurityChallenge {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MutationErrorKind {
    Captcha,
    Unauthorized,
    Forbidden,
    RateLimited,
    Network,
    Other,
}

#[derive(Debug, Clone)]
pub struct MutationError {
    pub kind: MutationErrorKind,
    pub status: Option<u16>,
    pub challenge_url: Option<String>,
    pub message: String,
}

impl MutationError {
    pub fn display_ru(&self, action: &str) -> String {
        match self.kind {
            MutationErrorKind::Captcha => {
                format!("SoundCloud запросил проверку безопасности (CAPTCHA) при: {action}")
            }
            MutationErrorKind::Unauthorized => {
                format!("Сессия истекла (HTTP 401) при: {action}. Войди в аккаунт заново.")
            }
            MutationErrorKind::Forbidden => {
                format!("SoundCloud отклонил запрос (HTTP 403 Forbidden, без CAPTCHA) при: {action}")
            }
            MutationErrorKind::RateLimited => {
                format!("Слишком много запросов (HTTP 429) при: {action}. Подожди немного и повтори.")
            }
            MutationErrorKind::Network => {
                format!("Сетевой сбой при: {action}. Проверь подключение к сети.")
            }
            MutationErrorKind::Other => match self.status {
                Some(code) => format!("Ошибка SoundCloud API (HTTP {code}) при: {action}"),
                None => format!("Не удалось выполнить ({action}): {}", self.message),
            },
        }
    }

    pub fn display_en(&self, action: &str) -> String {
        match self.kind {
            MutationErrorKind::Captcha => {
                format!("SoundCloud requested a security check (CAPTCHA) for: {action}")
            }
            MutationErrorKind::Unauthorized => {
                format!("Session expired (HTTP 401) during: {action}. Please sign in again.")
            }
            MutationErrorKind::Forbidden => {
                format!("SoundCloud rejected the request (HTTP 403 Forbidden, no CAPTCHA) for: {action}")
            }
            MutationErrorKind::RateLimited => {
                format!("Too many requests (HTTP 429) during: {action}. Wait a moment and retry.")
            }
            MutationErrorKind::Network => {
                format!("Network error during: {action}. Check your connection.")
            }
            MutationErrorKind::Other => match self.status {
                Some(code) => format!("SoundCloud API error (HTTP {code}) during: {action}"),
                None => format!("Failed ({action}): {}", self.message),
            },
        }
    }

    pub fn display(&self, action: &str) -> String {
        if rc_net::is_russian() {
            self.display_ru(action)
        } else {
            self.display_en(action)
        }
    }
}

pub fn classify_mutation_error(err: &anyhow::Error) -> MutationError {
    let message = err.to_string();
    if let Some(challenge) = err.downcast_ref::<SecurityChallenge>() {
        return MutationError {
            kind: MutationErrorKind::Captcha,
            status: Some(403),
            challenge_url: challenge.challenge_url.clone(),
            message,
        };
    }
    if let Some(api_status) = err.downcast_ref::<ApiStatus>() {
        let code = api_status.0.as_u16();
        let kind = match code {
            401 => MutationErrorKind::Unauthorized,
            403 => MutationErrorKind::Forbidden,
            429 => MutationErrorKind::RateLimited,
            _ => MutationErrorKind::Other,
        };
        return MutationError {
            kind,
            status: Some(code),
            challenge_url: None,
            message,
        };
    }
    let lower = message.to_lowercase();
    if lower.contains("http 401") || lower.contains("сессия истекла") {
        return MutationError {
            kind: MutationErrorKind::Unauthorized,
            status: Some(401),
            challenge_url: None,
            message,
        };
    }
    if lower.contains("http 429") || lower.contains("слишком много запросов") {
        return MutationError {
            kind: MutationErrorKind::RateLimited,
            status: Some(429),
            challenge_url: None,
            message,
        };
    }
    if (lower.contains("captcha") || lower.contains("проверку безопасности"))
        && !lower.contains("без подтверждённой captcha")
        && !lower.contains("без captcha")
    {
        return MutationError {
            kind: MutationErrorKind::Captcha,
            status: Some(403),
            challenge_url: None,
            message,
        };
    }
    if lower.contains("http 403") {
        return MutationError {
            kind: MutationErrorKind::Forbidden,
            status: Some(403),
            challenge_url: None,
            message,
        };
    }
    if lower.contains("сетевой сбой")
        || lower.contains("обрыва сети")
        || lower.contains("соединение прервалось")
        || lower.contains("timeout")
        || lower.contains("таймаут")
    {
        return MutationError {
            kind: MutationErrorKind::Network,
            status: None,
            challenge_url: None,
            message,
        };
    }
    MutationError {
        kind: MutationErrorKind::Other,
        status: None,
        challenge_url: None,
        message,
    }
}

#[derive(Debug)]
struct ApiStatus(http::StatusCode);

struct RecentClientIdRefresh {
    at: Instant,
    rejected: Option<String>,
    succeeded: bool,
}

impl fmt::Display for ApiStatus {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "SoundCloud API HTTP {}", self.0)
    }
}

impl std::error::Error for ApiStatus {}

pub(crate) const OFFICIAL_API_BASE: &str = "https://api-v2.soundcloud.com";
pub(crate) const PUBLIC_OAUTH_API_BASE: &str = "https://api.soundcloud.com";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MutationOp {
    LikeTrack,
    UnlikeTrack,
    CreatePlaylist,
    EditPlaylist,
    DeletePlaylist,
    FollowUser,
    UnfollowUser,
    RepostTrack,
    UnrepostTrack,
    PostComment,
}

impl MutationOp {
    fn label_ru(self) -> &'static str {
        match self {
            Self::LikeTrack => "лайк трека",
            Self::UnlikeTrack => "снятие лайка",
            Self::CreatePlaylist => "создание плейлиста",
            Self::EditPlaylist => "изменение плейлиста",
            Self::DeletePlaylist => "удаление плейлиста",
            Self::FollowUser => "подписка на артиста",
            Self::UnfollowUser => "отписка от артиста",
            Self::RepostTrack => "репост трека",
            Self::UnrepostTrack => "снятие репоста",
            Self::PostComment => "публикация комментария",
        }
    }

    fn expects_json(self) -> bool {
        matches!(
            self,
            Self::CreatePlaylist | Self::EditPlaylist | Self::PostComment
        )
    }
}

fn looks_like_html(content_type: &str, body: &[u8]) -> bool {
    let ct = content_type.to_ascii_lowercase();
    if ct.contains("text/html") || ct.contains("application/xhtml") {
        return true;
    }
    let trimmed = body
        .iter()
        .copied()
        .skip_while(|b| b.is_ascii_whitespace())
        .take(32)
        .collect::<Vec<_>>();
    let head = String::from_utf8_lossy(&trimmed).to_ascii_lowercase();
    head.starts_with("<!doctype html") || head.starts_with("<html")
}

fn parse_mutation_response(op: MutationOp, resp: &rc_net::HttpResponse) -> Result<Value> {
    let label = op.label_ru();
    let content_type = resp
        .headers
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if crate::captcha::is_datadome_challenge_response(resp.status, &resp.headers, &resp.body) {
        let challenge_url = crate::captcha::extract_datadome_challenge_url(&resp.headers, &resp.body);
        return Err(SecurityChallenge {
            operation: op,
            challenge_url,
        }
        .into());
    }
    if !resp.status.is_success() {
        match resp.status.as_u16() {
            401 => {
                return Err(anyhow!(
                    "Сессия истекла (HTTP 401) при операции «{label}». Войди заново."
                ));
            }
            403 => {
                return Err(anyhow!(
                    "SoundCloud отклонил операцию «{label}» (HTTP 403 Forbidden - нет прав доступа или ограничение API, без подтверждённой CAPTCHA)."
                ));
            }
            429 => {
                return Err(anyhow!(
                    "Слишком много запросов (HTTP 429) при операции «{label}». Подожди немного и повтори."
                ));
            }
            _ => return Err(ApiStatus(resp.status).into()),
        }
    }

    if resp.body.is_empty() || resp.status == http::StatusCode::NO_CONTENT {
        if op.expects_json() {
            return Err(anyhow!(
                "SoundCloud вернул пустой ответ вместо JSON при операции «{label}»"
            ));
        }
        return Ok(Value::Null);
    }

    if looks_like_html(content_type, &resp.body) {
        return Err(anyhow!(
            "SoundCloud вернул HTML-страницу вместо JSON при операции «{label}» (возможна проверка безопасности или сбой API)"
        ));
    }

    // Some SoundCloud endpoints legitimately return plain text `"OK"` or `true` on PUT/DELETE;
    // reject arbitrary broken JSON so false-positive success never slips through.
    match resp.json::<Value>() {
        Ok(val) => Ok(val),
        Err(_) if !op.expects_json() => {
            let trimmed = String::from_utf8_lossy(&resp.body).trim().to_string();
            if trimmed.eq_ignore_ascii_case("ok") {
                Ok(Value::Null)
            } else {
                Err(anyhow!(
                    "SoundCloud вернул некорректный ответ вместо JSON при операции «{label}»"
                ))
            }
        }
        Err(_) => Err(anyhow!(
            "SoundCloud вернул некорректный JSON при операции «{label}»"
        )),
    }
}

fn official_api_url_with_base(base: &str, endpoint: &str) -> Result<Url> {
    let url = if endpoint.starts_with('/') && !endpoint.starts_with("//") {
        Url::parse(&format!("{base}{endpoint}"))
    } else {
        Url::parse(endpoint)
    }
    .map_err(|_| anyhow!("Некорректный адрес SoundCloud API"))?;
    if !trusted_api_url(&url) {
        return Err(anyhow!("Недоверенный адрес SoundCloud API"));
    }
    Ok(url)
}

fn trusted_api_url(url: &Url) -> bool {
    url.scheme() == "https"
        && url.port_or_known_default() == Some(443)
        && url.username().is_empty()
        && url.password().is_none()
        && matches!(
            url.host_str(),
            Some("api-v2.soundcloud.com" | "api.soundcloud.com")
        )
}

fn official_api_url(endpoint: &str) -> Result<Url> {
    let url = if endpoint.starts_with('/') && !endpoint.starts_with("//") {
        Url::parse(&format!("{OFFICIAL_API_BASE}{endpoint}"))
    } else {
        Url::parse(endpoint)
    }
    .map_err(|_| anyhow!("Некорректный адрес SoundCloud API"))?;
    if !trusted_api_url(&url) {
        return Err(anyhow!("Недоверенный адрес SoundCloud API"));
    }
    Ok(url)
}

/// Причина неуспешной проверки сохранённой сессии.
#[derive(Debug, Clone)]
pub enum SessionVerifyError {
    /// Локальный OAuth-токен отсутствует.
    MissingToken,
    /// SoundCloud явно отклонил токен (HTTP 401 даже после обновления client_id).
    Unauthorized(String),
    /// Временная ошибка сети, TLS, DNS, таймаут или 5xx/429 — токен остаётся валидным.
    Transient(String),
}

impl fmt::Display for SessionVerifyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingToken => write!(f, "Сессия отсутствует"),
            Self::Unauthorized(msg) => write!(f, "{msg}"),
            Self::Transient(msg) => write!(f, "{msg}"),
        }
    }
}

impl std::error::Error for SessionVerifyError {}

fn classify_oauth_error(error: anyhow::Error) -> SessionVerifyError {
    let message = error.to_string();
    if matches!(
        message.as_str(),
        "OAuth: invalid_grant" | "OAuth: профиль HTTP 401"
    ) {
        SessionVerifyError::Unauthorized("SoundCloud требует повторного входа".into())
    } else {
        SessionVerifyError::Transient(message)
    }
}

struct StreamCacheEntry {
    fetched_at: Instant,
    session_gen: u64,
    candidates: Vec<(String, bool, String)>,
}

const STREAM_CACHE_TTL: std::time::Duration = std::time::Duration::from_secs(10 * 60);
const STREAM_CACHE_MAX_ENTRIES: usize = 256;
/// Idle lifetime for the hidden WebView2 DataDome helper before releasing its ~100-250 MiB Chromium tree.
const BROWSER_SESSION_IDLE_TTL: std::time::Duration = std::time::Duration::from_secs(180);

fn drop_browser_session_async(session: Option<crate::captcha::PersistentBrowserSession>) {
    if let Some(s) = session {
        // `PersistentBrowserSession::drop` joins the Win32 STA thread; offload so Tokio workers never block.
        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            rt.spawn_blocking(move || drop(s));
        } else {
            let _ = std::thread::Builder::new()
                .name("nimbus-wv2-drop".into())
                .spawn(move || drop(s));
        }
    }
}

/// Высокоуровневый клиент SoundCloud API v2 поверх анти-блок ядра `rc-net`
/// со встроенной вырезкой рекламы, промо-постов и локальным дисковым кэшированием.
pub struct SoundCloudApi {
    net: Arc<NetClient>,
    storage: Arc<Storage>,
    client_id: RwLock<String>,
    client_id_refresh: Mutex<Option<RecentClientIdRefresh>>,
    app_version: RwLock<String>,
    session_cookies: RwLock<HashMap<String, String>>,
    captcha_gate: Mutex<()>,
    browser_session: Arc<Mutex<Option<crate::captcha::PersistentBrowserSession>>>,
    browser_session_gen: Arc<std::sync::atomic::AtomicU64>,
    playlist_edits: [Mutex<()>; 32],
    session_epoch: parking_lot::Mutex<u64>,
    oauth_token: RwLock<Option<String>>,
    profile: RwLock<Option<UserProfile>>,
    refresh_session: RwLock<Option<crate::oauth::RefreshSession>>,
    refresh_gate: Mutex<()>,
    stream_url_cache: parking_lot::RwLock<HashMap<(u64, bool), StreamCacheEntry>>,
}

impl SoundCloudApi {
    pub fn new(net: Arc<NetClient>, storage: Arc<Storage>) -> Arc<Self> {
        let cached_cid = storage.load_client_id().unwrap_or_default();
        let cached_token = storage.load_oauth_token();
        let cached_profile = cached_token
            .as_ref()
            .and_then(|_| storage.get_json::<UserProfile>("cached_profile"));
        let cached_app_version = storage
            .load_app_version()
            .unwrap_or_else(|| DEFAULT_APP_VERSION.to_string());
        let cached_cookies = storage.load_session_cookies();

        let refresh_session = cached_token
            .as_ref()
            .and_then(|_| storage.load_refresh_session());
        Arc::new(Self {
            net,
            storage,
            client_id: RwLock::new(cached_cid),
            client_id_refresh: Mutex::new(None),
            app_version: RwLock::new(cached_app_version),
            session_cookies: RwLock::new(cached_cookies),
            captcha_gate: Mutex::new(()),
            browser_session: Arc::new(Mutex::new(None)),
            browser_session_gen: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            playlist_edits: std::array::from_fn(|_| Mutex::new(())),
            session_epoch: parking_lot::Mutex::new(0),
            oauth_token: RwLock::new(cached_token),
            profile: RwLock::new(cached_profile),
            refresh_session: RwLock::new(refresh_session),
            refresh_gate: Mutex::new(()),
            stream_url_cache: parking_lot::RwLock::new(HashMap::new()),
        })
    }

    fn schedule_browser_idle_reaper(&self) {
        let epoch = self
            .browser_session_gen
            .fetch_add(1, std::sync::atomic::Ordering::AcqRel)
            + 1;
        let gen_ref = Arc::clone(&self.browser_session_gen);
        let session_ref = Arc::clone(&self.browser_session);
        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            rt.spawn(async move {
                tokio::time::sleep(BROWSER_SESSION_IDLE_TTL).await;
                if gen_ref.load(std::sync::atomic::Ordering::Acquire) != epoch {
                    return;
                }
                let old = {
                    let mut guard = session_ref.lock().await;
                    if gen_ref.load(std::sync::atomic::Ordering::Acquire) == epoch {
                        guard.take()
                    } else {
                        None
                    }
                };
                if old.is_some() {
                    tracing::info!("Closing idle headless WebView2 session to reclaim RAM");
                    drop_browser_session_async(old);
                }
            });
        }
    }

    pub fn session_cookies(&self) -> HashMap<String, String> {
        self.session_cookies.read().clone()
    }

    pub fn app_version(&self) -> String {
        self.app_version.read().clone()
    }

    fn capture_response_cookies(&self, headers: &http::HeaderMap) {
        let incoming = crate::captcha::parse_set_cookies(headers);
        if incoming.is_empty() {
            return;
        }
        let snapshot = {
            let mut guard = self.session_cookies.write();
            if crate::captcha::merge_cookies(&mut guard, &incoming) {
                Some(guard.clone())
            } else {
                None
            }
        };
        if let Some(updated) = snapshot
            && let Err(err) = self.storage.save_session_cookies(&updated)
        {
            tracing::warn!("Failed to persist SoundCloud session cookies: {err:#}");
        }
    }

    fn build_oauth_api_headers(&self, auth: Option<&str>, has_json_body: bool) -> Vec<(String, String)> {
        let mut headers = Vec::with_capacity(4);
        headers.push(("User-Agent".to_string(), auth::APP_USER_AGENT.to_string()));
        headers.push(("Accept".to_string(), "application/json".to_string()));
        if let Some(a) = auth {
            headers.push(("Authorization".to_string(), a.to_string()));
        }
        if has_json_body {
            headers.push(("Content-Type".to_string(), "application/json".to_string()));
        }
        headers
    }

    fn build_api_headers(&self, auth: Option<&str>, has_json_body: bool) -> Vec<(String, String)> {
        let mut headers = Vec::with_capacity(10);
        headers.push(("User-Agent".to_string(), auth::BROWSER_USER_AGENT.to_string()));
        headers.push((
            "Accept".to_string(),
            "application/json, text/javascript, */*; q=0.01".to_string(),
        ));
        headers.push(("Origin".to_string(), "https://soundcloud.com".to_string()));
        headers.push(("Referer".to_string(), "https://soundcloud.com/".to_string()));
        headers.push(("Sec-Fetch-Site".to_string(), "same-site".to_string()));
        headers.push(("Sec-Fetch-Mode".to_string(), "cors".to_string()));
        headers.push(("Sec-Fetch-Dest".to_string(), "empty".to_string()));
        if let Some(a) = auth {
            headers.push(("Authorization".to_string(), a.to_string()));
        }
        if let Some(cookie_hdr) = crate::captcha::build_cookie_header(&self.session_cookies.read()) {
            headers.push(("Cookie".to_string(), cookie_hdr));
        }
        if has_json_body {
            headers.push(("Content-Type".to_string(), "application/json".to_string()));
        }
        headers
    }

    /// Non-blocking `app_version` lookup: returns the cached value immediately without stalling
    /// API requests on `soundcloud.com` HTML. Refreshes opportunistically via `refresh_app_version`.
    async fn ensure_app_version(&self) -> String {
        self.app_version.read().clone()
    }

    fn persist_captured_cookies(&self, new_cookies: &HashMap<String, String>) {
        if new_cookies.is_empty() {
            return;
        }
        let snapshot = {
            let mut guard = self.session_cookies.write();
            if crate::captcha::merge_cookies(&mut guard, new_cookies) {
                Some(guard.clone())
            } else {
                None
            }
        };
        if let Some(updated) = snapshot
            && let Err(err) = self.storage.save_session_cookies(&updated)
        {
            tracing::warn!("Failed to persist SoundCloud session cookies: {err:#}");
        }
    }

    fn browser_profile_dir(&self) -> std::path::PathBuf {
        self.storage.paths().root.join("browser_session")
    }

    /// Single-flight visible Edge/Chromium challenge window using the persistent browser profile.
    /// Never closes prematurely on a timer or on the block-page `datadome` cookie — waits until
    /// the user clears the challenge and a real probe succeeds (or closes the window).
    pub async fn solve_security_challenge(&self, challenge_url: Option<&str>) -> Result<()> {
        let _gate = self.captcha_gate.lock().await;
        // Release the persistent profile dir lock if a headless session is currently holding it.
        let had_headless = self.browser_session.lock().await.take().is_some();
        if had_headless {
            tokio::time::sleep(Duration::from_millis(350)).await;
        }
        let current_dd = self.session_cookies.read().get("datadome").cloned();
        let (new_cookies, _) = crate::captcha::open_challenge_window_persistent(
            self.net.clone(),
            self.browser_profile_dir(),
            challenge_url,
            current_dd.as_deref(),
            None,
        )
        .await?;
        self.persist_captured_cookies(&new_cookies);
        Ok(())
    }

    /// Executes a `like` / `unlike` mutation inside a persistent Edge/Chromium session with real
    /// Chromium TLS/JS fingerprint. Starts headless; opens a visible window on the SAME persistent
    /// profile only if Chromium itself encounters an interactive DataDome captcha/challenge.
    async fn execute_track_like_via_browser(
        &self,
        user_id: u64,
        track_id: u64,
        like: bool,
        op: MutationOp,
        initial_challenge_url: Option<&str>,
    ) -> Result<()> {
        let _gate = self.captcha_gate.lock().await;
        self.require_account(user_id)?;
        let oauth_token = self
            .oauth_token
            .read()
            .clone()
            .ok_or_else(|| anyhow!("Требуется вход в аккаунт"))?;

        let (method, url_str) = if self.has_refresh_session() {
            let method = if like { "POST" } else { "DELETE" };
            let url = official_api_url_with_base(
                PUBLIC_OAUTH_API_BASE,
                &format!("/likes/tracks/soundcloud:tracks:{track_id}"),
            )?;
            (method.to_string(), url.to_string())
        } else {
            let method = if like { "PUT" } else { "DELETE" };
            let cid = self.cached_or_configured_client_id();
            let app_ver = self.ensure_app_version().await;
            let full = official_api_url_with_base(
                OFFICIAL_API_BASE,
                &format!("/users/{user_id}/track_likes/{track_id}"),
            )?;
            let url = with_optional_client_id_and_version(full, cid.as_deref(), &app_ver);
            (method.to_string(), url.to_string())
        };

        let req = crate::captcha::BrowserFetchRequest {
            method,
            url: url_str,
            oauth_token: Some(oauth_token.clone()),
        };

        let profile_dir = self.browser_profile_dir();
        let mut headless_challenge_url = initial_challenge_url.map(str::to_string);
        let mut browser_outcome: Option<crate::captcha::BrowserFetchOutcome> = None;

        // 1. Try persistent headless Chromium first (fast, silent, genuine Chromium fingerprint).
        {
            let mut session_guard = self.browser_session.lock().await;
            if let Some(ref mut s) = *session_guard
                && !s.is_alive()
            {
                drop_browser_session_async(session_guard.take());
            }
            if session_guard.is_none() {
                match crate::captcha::PersistentBrowserSession::launch_headless(
                    self.net.clone(),
                    profile_dir.clone(),
                )
                .await
                {
                    Ok(session) => *session_guard = Some(session),
                    Err(err) => {
                        tracing::debug!("Headless Chromium unavailable for like fallback: {err:#}");
                    }
                }
            }
            if let Some(ref mut session) = *session_guard {
                match session.execute_fetch(&req).await {
                    Ok((outcome, cookies)) => {
                        self.persist_captured_cookies(&cookies);
                        match outcome {
                            crate::captcha::BrowserFetchOutcome::Challenge { challenge_url } => {
                                if challenge_url.is_some() {
                                    headless_challenge_url = challenge_url;
                                }
                                // Drop headless so the visible window can reuse the exact same profile dir.
                                drop_browser_session_async(session_guard.take());
                            }
                            other => {
                                browser_outcome = Some(other);
                                self.schedule_browser_idle_reaper();
                            }
                        }
                    }
                    Err(err) => {
                        tracing::debug!("Headless Chromium like execution failed: {err:#}");
                        drop_browser_session_async(session_guard.take());
                    }
                }
            }
        }

        // 2. If headless hit a real interactive challenge (or wasn't available), show the visible
        //    window sharing the persistent profile and wait patiently until the actual fetch succeeds
        //    or the user closes the window.
        let outcome = match browser_outcome {
            Some(o) => o,
            None => {
                tokio::time::sleep(Duration::from_millis(350)).await;
                let current_dd = self.session_cookies.read().get("datadome").cloned();
                let (cookies, maybe_outcome) = crate::captcha::open_challenge_window_persistent(
                    self.net.clone(),
                    profile_dir,
                    headless_challenge_url.as_deref(),
                    current_dd.as_deref(),
                    Some(&req),
                )
                .await?;
                self.persist_captured_cookies(&cookies);
                maybe_outcome.ok_or_else(|| {
                    anyhow!(
                        "Не удалось подтвердить операцию «{}» в окне проверки",
                        op.label_ru()
                    )
                })?
            }
        };

        self.require_account(user_id)?;
        match outcome {
            crate::captcha::BrowserFetchOutcome::Success { .. } => Ok(()),
            crate::captcha::BrowserFetchOutcome::HttpError { status: 404 | 405, .. }
                if !self.has_refresh_session() =>
            {
                // Retry `/me/track_likes/{track_id}` inside the browser session if `/users/{id}/...` returned 404/405.
                let cid = self.cached_or_configured_client_id();
                let app_ver = self.ensure_app_version().await;
                let fallback_url = with_optional_client_id_and_version(
                    official_api_url_with_base(
                        OFFICIAL_API_BASE,
                        &format!("/me/track_likes/{track_id}"),
                    )?,
                    cid.as_deref(),
                    &app_ver,
                );
                let fallback_req = crate::captcha::BrowserFetchRequest {
                    method: req.method,
                    url: fallback_url.to_string(),
                    oauth_token: Some(oauth_token),
                };
                let mut session_guard = self.browser_session.lock().await;
                if session_guard.is_none()
                    && let Ok(s) = crate::captcha::PersistentBrowserSession::launch_headless(
                        self.net.clone(),
                        self.browser_profile_dir(),
                    )
                    .await
                {
                    *session_guard = Some(s);
                }
                if let Some(ref mut s) = *session_guard
                    && let Ok((res, cookies)) = s.execute_fetch(&fallback_req).await
                {
                    self.persist_captured_cookies(&cookies);
                    self.schedule_browser_idle_reaper();
                    if matches!(res, crate::captcha::BrowserFetchOutcome::Success { .. }) {
                        return Ok(());
                    }
                    if let crate::captcha::BrowserFetchOutcome::HttpError { status, .. } = res {
                        let code = http::StatusCode::from_u16(status)
                            .unwrap_or(http::StatusCode::BAD_GATEWAY);
                        return Err(ApiStatus(code).into());
                    }
                }
                Err(ApiStatus(http::StatusCode::NOT_FOUND).into())
            }
            crate::captcha::BrowserFetchOutcome::HttpError { status: 401, .. } => Err(anyhow!(
                "Сессия истекла (HTTP 401) при операции «{}». Войди заново.",
                op.label_ru()
            )),
            crate::captcha::BrowserFetchOutcome::HttpError { status: 429, .. } => Err(anyhow!(
                "Слишком много запросов (HTTP 429) при операции «{}». Подожди немного и повтори.",
                op.label_ru()
            )),
            crate::captcha::BrowserFetchOutcome::HttpError { status, .. } => {
                let code =
                    http::StatusCode::from_u16(status).unwrap_or(http::StatusCode::BAD_GATEWAY);
                Err(ApiStatus(code).into())
            }
            crate::captcha::BrowserFetchOutcome::Challenge { challenge_url } => {
                Err(SecurityChallenge {
                    operation: op,
                    challenge_url,
                }
                .into())
            }
            crate::captcha::BrowserFetchOutcome::NetworkError(msg) => Err(anyhow!(
                "Сетевой сбой в браузерной сессии при операции «{}»: {msg}",
                op.label_ru()
            )),
        }
    }

    pub fn net(&self) -> Arc<NetClient> {
        self.net.clone()
    }

    pub fn storage(&self) -> Arc<Storage> {
        self.storage.clone()
    }

    pub fn has_token(&self) -> bool {
        self.oauth_token.read().is_some()
    }

    pub fn oauth_token_cloned(&self) -> Option<String> {
        self.oauth_token.read().clone()
    }

    pub fn session_generation(&self) -> u64 {
        *self.session_epoch.lock()
    }

    pub fn current_profile(&self) -> Option<UserProfile> {
        self.profile.read().clone()
    }

    pub fn logout(&self) -> Result<()> {
        let mut epoch = self.session_epoch.lock();
        *epoch = epoch.wrapping_add(1);
        *self.oauth_token.write() = None;
        *self.profile.write() = None;
        *self.refresh_session.write() = None;
        self.stream_url_cache.write().clear();
        self.browser_session_gen
            .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        if let Ok(mut browser) = self.browser_session.try_lock() {
            drop_browser_session_async(browser.take());
        } else if let Ok(rt) = tokio::runtime::Handle::try_current() {
            let session_ref = Arc::clone(&self.browser_session);
            rt.spawn(async move {
                let old = session_ref.lock().await.take();
                drop_browser_session_async(old);
            });
        }
        self.storage.clear_oauth_token()
    }

    pub fn cancel_login(&self) {
        let mut epoch = self.session_epoch.lock();
        *epoch = epoch.wrapping_add(1);
    }

    pub fn has_refresh_session(&self) -> bool {
        self.refresh_session.read().is_some()
    }

    pub async fn login_official(&self) -> Result<UserProfile> {
        let generation = self.session_generation();
        let (token, refresh) = crate::oauth::sign_in(&self.net).await?;
        let profile = crate::oauth::profile(&self.net, &token).await?;
        let mut epoch = self.session_epoch.lock();
        anyhow::ensure!(*epoch == generation, "Вход отменён");
        self.storage
            .save_session_with_refresh(&token, &profile, Some(&refresh))?;
        *self.oauth_token.write() = Some(token);
        *self.refresh_session.write() = Some(refresh);
        *self.profile.write() = Some(profile.clone());
        *epoch = epoch.wrapping_add(1);
        Ok(profile)
    }

    async fn refresh_if_needed(&self, rejected: Option<&str>) -> Result<()> {
        if !self.has_refresh_session() {
            return Ok(());
        }
        let _gate = self.refresh_gate.lock().await;
        let (generation, refresh, profile) = {
            let epoch = self.session_epoch.lock();
            let Some(refresh) = self.refresh_session.read().clone() else {
                return Ok(());
            };
            if let Some(rejected) = rejected {
                if self.oauth_token.read().as_deref() != Some(rejected) {
                    return Ok(());
                }
            } else if refresh.expires_at > chrono::Utc::now().timestamp() + 120 {
                return Ok(());
            }
            (
                *epoch,
                refresh,
                self.current_profile()
                    .ok_or_else(|| anyhow!("OAuth: нет сохранённого профиля"))?,
            )
        };
        let (token, next) = crate::oauth::refresh(&self.net, &refresh).await?;
        let epoch = self.session_epoch.lock();
        anyhow::ensure!(*epoch == generation, "Аккаунт изменился");
        // Refresh tokens are single-use: commit access and replacement refresh token together.
        self.storage
            .save_session_with_refresh(&token, &profile, Some(&next))?;
        *self.oauth_token.write() = Some(token);
        *self.refresh_session.write() = Some(next);
        Ok(())
    }

    async fn verify_official_session(
        &self,
    ) -> std::result::Result<UserProfile, SessionVerifyError> {
        let generation = self.session_generation();
        self.refresh_if_needed(None)
            .await
            .map_err(classify_oauth_error)?;
        let token = self
            .oauth_token
            .read()
            .clone()
            .ok_or(SessionVerifyError::MissingToken)?;
        let profile = match crate::oauth::profile(&self.net, &token).await {
            Ok(profile) => profile,
            Err(e) if e.to_string() == "OAuth: профиль HTTP 401" => {
                self.refresh_if_needed(Some(&token))
                    .await
                    .map_err(classify_oauth_error)?;
                let current = self
                    .oauth_token
                    .read()
                    .clone()
                    .ok_or(SessionVerifyError::MissingToken)?;
                crate::oauth::profile(&self.net, &current)
                    .await
                    .map_err(classify_oauth_error)?
            }
            Err(e) => return Err(classify_oauth_error(e)),
        };
        let epoch = self.session_epoch.lock();
        if *epoch != generation {
            return Err(SessionVerifyError::Transient("Аккаунт изменился".into()));
        }
        let _ = self.storage.set_json("cached_profile", &profile);
        *self.profile.write() = Some(profile.clone());
        Ok(profile)
    }

    pub fn account_social_ids(&self, kind: SocialKind) -> HashSet<u64> {
        self.current_profile()
            .and_then(|p| self.storage.social_ids(p.id, kind).ok())
            .unwrap_or_default()
    }

    fn require_account(&self, user: u64) -> Result<()> {
        anyhow::ensure!(
            self.current_profile().is_some_and(|p| p.id == user),
            "Аккаунт изменился"
        );
        Ok(())
    }

    fn public_api_base(&self) -> Option<String> {
        let raw = self.net.config().api_relay_base?;
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        #[cfg(test)]
        if let Ok(parsed) = Url::parse(trimmed)
            && parsed.scheme() == "http"
            && parsed.host_str() == Some("127.0.0.1")
            && parsed.username().is_empty()
            && parsed.password().is_none()
            && parsed.query().is_none()
            && parsed.fragment().is_none()
        {
            return Some(trimmed.trim_end_matches('/').to_string());
        }
        rc_net::validate_api_relay_url(trimmed).ok()
    }

    fn cached_or_configured_client_id(&self) -> Option<String> {
        let cid = self.client_id.read();
        if cid.len() >= 20 {
            return Some(cid.clone());
        }
        drop(cid);
        crate::oauth::configured_client_id().filter(|c| !c.is_empty())
    }

    /// Гарантирует наличие актуального `client_id` (авто-извлечение с soundcloud.com).
    pub async fn ensure_client_id(&self) -> Result<String> {
        {
            let cid = self.client_id.read();
            if cid.len() >= 20 {
                return Ok(cid.clone());
            }
        }
        self.refresh_client_id(None).await
    }

    async fn refresh_client_id(&self, rejected: Option<&str>) -> Result<String> {
        self.refresh_client_id_with(rejected, || auth::fetch_fresh_client_id(&self.net))
            .await
    }

    async fn refresh_client_id_with<F, Fut>(
        &self,
        rejected: Option<&str>,
        fetch: F,
    ) -> Result<String>
    where
        F: FnOnce() -> Fut,
        Fut: std::future::Future<Output = Result<String>>,
    {
        let mut refresh = self.client_id_refresh.lock().await;
        {
            let current = self.client_id.read();
            if current.len() >= 20 && rejected != Some(current.as_str()) {
                return Ok(current.clone());
            }
            if let Some(recent) = refresh.as_ref()
                && recent.rejected.as_deref() == rejected
                && recent.at.elapsed() < Duration::from_secs(45)
            {
                if recent.succeeded && current.len() >= 20 {
                    return Ok(current.clone());
                }
                return Err(anyhow!("SoundCloud client_id временно недоступен"));
            }
        }
        let fresh = fetch().await;
        *refresh = Some(RecentClientIdRefresh {
            at: Instant::now(),
            rejected: rejected.map(str::to_owned),
            succeeded: fresh.is_ok(),
        });
        let fresh = fresh?;
        let _ = self.storage.save_client_id(&fresh);
        *self.client_id.write() = fresh.clone();
        Ok(fresh)
    }

    fn auth_header_value(&self) -> Option<String> {
        self.oauth_token
            .read()
            .as_ref()
            .map(|t| format!("OAuth {t}"))
    }

    async fn get_api_value(&self, path_and_query: &str) -> Result<Value> {
        self.refresh_if_needed(None).await?;
        let url = official_api_url(path_and_query)?;
        let (generation, auth) = {
            let generation = self.session_epoch.lock();
            (*generation, self.auth_header_value())
        };
        self.fetch_api_value(url, auth, generation).await
    }

    async fn get_oauth_value(&self, path_and_query: &str) -> Result<Value> {
        let generation = self.session_generation();
        self.refresh_if_needed(None).await?;
        let url = official_api_url_with_base(PUBLIC_OAUTH_API_BASE, path_and_query)?;
        for attempt in 0..2 {
            let token = {
                let epoch = self.session_epoch.lock();
                anyhow::ensure!(*epoch == generation, "Аккаунт изменился");
                self.oauth_token.read().clone().context("Требуется вход в аккаунт")?
            };
            let authorization = format!("OAuth {token}");
            let header_pairs = self.build_oauth_api_headers(Some(authorization.as_str()), false);
            let header_refs: Vec<(&str, &str)> = header_pairs
                .iter()
                .map(|(k, v)| (k.as_str(), v.as_str()))
                .collect();
            let response = self.net.get_bytes(url.as_str(), &header_refs).await?;
            self.capture_response_cookies(&response.headers);
            anyhow::ensure!(self.session_generation() == generation, "Аккаунт изменился");
            if attempt == 0 && response.status == http::StatusCode::UNAUTHORIZED {
                self.refresh_if_needed(Some(&token)).await?;
            } else {
                anyhow::ensure!(response.status.is_success(), "SoundCloud API ошибка HTTP {}", response.status);
                return response.json();
            }
        }
        unreachable!("The second response always completes the GET")
    }

    async fn get_public_api_value(&self, path_and_query: &str) -> Result<Value> {
        let Some(base) = self.public_api_base() else {
            return self.get_api_value(path_and_query).await;
        };
        anyhow::ensure!(
            path_and_query.starts_with('/') && !path_and_query.starts_with("//"),
            "Публичный API-релей принимает только относительные GET-пути"
        );
        let full = Url::parse(&format!("{base}{path_and_query}"))
            .map_err(|_| anyhow!("Некорректный адрес публичного API"))?;
        let generation = self.session_generation();

        // Never send Authorization, Cookie, or write requests through a public relay.
        // Do NOT block on soundcloud.com bootstrap if client_id cache is empty:
        // use cached/configured client_id if present, otherwise let the relay inject its own.
        let initial_cid = self.cached_or_configured_client_id();
        let req_url = match initial_cid.as_deref() {
            Some(cid) => with_client_id(full.clone(), cid),
            None => full.clone(),
        };
        let headers = [("Accept", "application/json, text/javascript, */*; q=0.01")];
        let resp = self
            .net
            .get_bytes(req_url.as_str(), &headers)
            .await
            .map_err(|e| anyhow!("Публичный API-релей недоступен: {e:#}"))?;
        anyhow::ensure!(self.session_generation() == generation, "Аккаунт изменился");

        if resp.status.as_u16() == 401 || resp.status.as_u16() == 403 {
            // Relay explicitly asked for a client_id — try refreshing once.
            match self.refresh_client_id(initial_cid.as_deref()).await {
                Ok(new_cid) => {
                    anyhow::ensure!(self.session_generation() == generation, "Аккаунт изменился");
                    let retry_url = with_client_id(full, &new_cid);
                    let retry = self.net.get_bytes(retry_url.as_str(), &headers).await?;
                    anyhow::ensure!(self.session_generation() == generation, "Аккаунт изменился");
                    if retry.status.is_success() {
                        return retry.json();
                    }
                    return Err(anyhow!(
                        "Публичный API-релей ответил HTTP {}",
                        retry.status
                    ));
                }
                Err(boot_err) => {
                    return Err(anyhow!(
                        "Публичный API-релей вернул HTTP {} и не удалось получить client_id ({boot_err:#})",
                        resp.status
                    ));
                }
            }
        }
        if !resp.status.is_success() {
            return Err(anyhow!("Публичный API-релей ошибка HTTP {}", resp.status));
        }
        resp.json()
    }

    async fn fetch_api_value(
        &self,
        full: Url,
        auth: Option<String>,
        generation: u64,
    ) -> Result<Value> {
        // Prefer cached/configured client_id instantly. When authenticated via OAuth and
        // client_id isn't cached yet (e.g. soundcloud.com HTML is blocked by ISP), hit
        // api-v2.soundcloud.com directly with `Authorization: OAuth ...` instead of stalling
        // every Home / Wave / Library request on soundcloud.com!
        let cid = match self.cached_or_configured_client_id() {
            Some(c) => Some(c),
            None if auth.is_some() => None,
            None => Some(self.ensure_client_id().await?),
        };
        let app_ver = self.ensure_app_version().await;
        anyhow::ensure!(self.session_generation() == generation, "Аккаунт изменился");
        let url = with_optional_client_id_and_version(full.clone(), cid.as_deref(), &app_ver);
        let header_pairs = self.build_api_headers(auth.as_deref(), false);
        let headers: Vec<(&str, &str)> = header_pairs
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();

        let resp = self.net.get_bytes(url.as_str(), &headers).await?;
        self.capture_response_cookies(&resp.headers);
        anyhow::ensure!(self.session_generation() == generation, "Аккаунт изменился");
        if resp.status.as_u16() == 401 || resp.status.as_u16() == 403 {
            // Пробуем обновить client_id 1 раз
            if let Ok(new_cid) = self.refresh_client_id(cid.as_deref()).await {
                anyhow::ensure!(self.session_generation() == generation, "Аккаунт изменился");
                let retry_url = with_client_id_and_version(full, &new_cid, &app_ver);
                let retry_pairs = self.build_api_headers(auth.as_deref(), false);
                let retry_headers: Vec<(&str, &str)> = retry_pairs
                    .iter()
                    .map(|(k, v)| (k.as_str(), v.as_str()))
                    .collect();
                let retry = self.net.get_bytes(retry_url.as_str(), &retry_headers).await?;
                self.capture_response_cookies(&retry.headers);
                anyhow::ensure!(self.session_generation() == generation, "Аккаунт изменился");
                if retry.status.is_success() {
                    return retry.json();
                }
                return Err(anyhow!(
                    "SoundCloud API ответил HTTP {} (возможно, истекла сессия)",
                    retry.status
                ));
            }
        }

        if !resp.status.is_success() {
            if resp.status.as_u16() == 401 && cid.is_none() {
                return Err(anyhow!(
                    "Нужен client_id SoundCloud, но soundcloud.com заблокирован провайдером (API и аудио доступны). Укажи прокси/API-релей в Настройках → Импорт и сеть."
                ));
            }
            return Err(anyhow!("SoundCloud API ошибка HTTP {}", resp.status));
        }
        resp.json()
    }

    async fn mutate_api_json(
        &self,
        op: MutationOp,
        method: Method,
        path_and_query: &str,
        json_body: Option<Value>,
        use_official_oauth_host: bool,
    ) -> Result<Value> {
        self.refresh_if_needed(None).await?;
        let (epoch, auth) = {
            let epoch = self.session_epoch.lock();
            let auth = self
                .auth_header_value()
                .ok_or_else(|| anyhow!("Требуется вход в аккаунт"))?;
            (*epoch, auth)
        };
        let base = if use_official_oauth_host {
            PUBLIC_OAUTH_API_BASE
        } else {
            OFFICIAL_API_BASE
        };
        let full = official_api_url_with_base(base, path_and_query)?;
        let url = if use_official_oauth_host {
            full
        } else {
            let cid = self.cached_or_configured_client_id();
            let app_ver = self.ensure_app_version().await;
            anyhow::ensure!(*self.session_epoch.lock() == epoch, "Аккаунт изменился");
            with_optional_client_id_and_version(full, cid.as_deref(), &app_ver)
        };
        let body_bytes = match json_body {
            Some(v) => Some(Bytes::from(serde_json::to_vec(&v)?)),
            None => None,
        };
        let header_pairs = if use_official_oauth_host {
            self.build_oauth_api_headers(Some(auth.as_str()), body_bytes.is_some())
        } else {
            self.build_api_headers(Some(auth.as_str()), body_bytes.is_some())
        };
        let headers: Vec<(&str, &str)> = header_pairs
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();

        // Never blindly retry POST/PUT/DELETE on network disconnect (unknown server outcome).
        let resp = self
            .net
            .request(method, url.as_str(), &headers, body_bytes)
            .await
            .map_err(|e| {
                let cat = rc_net::classify_network_error(&format!("{e:#}"));
                anyhow!("Сетевой сбой ({cat}) при операции «{}»: {e:#}", op.label_ru())
            })?;
        self.capture_response_cookies(&resp.headers);
        anyhow::ensure!(
            *self.session_epoch.lock() == epoch,
            "Аккаунт изменился во время операции «{}»",
            op.label_ru()
        );
        parse_mutation_response(op, &resp)
    }

    /// Проверяет сохранённую сессию через `GET /me`, различая реальный HTTP 401 и временные сетевые/TLS-сбои.
    pub async fn verify_saved_session_status(
        &self,
    ) -> std::result::Result<UserProfile, SessionVerifyError> {
        if self.has_refresh_session() {
            return self.verify_official_session().await;
        }
        let (generation, auth) = {
            let generation = self.session_epoch.lock();
            let auth = self
                .auth_header_value()
                .ok_or(SessionVerifyError::MissingToken)?;
            (*generation, auth)
        };
        let cid = self.cached_or_configured_client_id();
        let full =
            official_api_url("/me").map_err(|e| SessionVerifyError::Transient(e.to_string()))?;
        let app_ver = self.ensure_app_version().await;
        let url = with_optional_client_id_and_version(full.clone(), cid.as_deref(), &app_ver);
        let header_pairs = self.build_api_headers(Some(auth.as_str()), false);
        let headers: Vec<(&str, &str)> = header_pairs
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();

        let resp = self
            .net
            .get_bytes(url.as_str(), &headers)
            .await
            .map_err(|e| SessionVerifyError::Transient(e.to_string()))?;
        self.capture_response_cookies(&resp.headers);

        let final_resp = if resp.status.as_u16() == 401 {
            match self.refresh_client_id(cid.as_deref()).await {
                Ok(new_cid) => {
                    let retry_url = with_client_id_and_version(full, &new_cid, &app_ver);
                    let retry = self
                        .net
                        .get_bytes(retry_url.as_str(), &headers)
                        .await
                        .map_err(|e| SessionVerifyError::Transient(e.to_string()))?;
                    self.capture_response_cookies(&retry.headers);
                    if retry.status.as_u16() == 401 {
                        return Err(SessionVerifyError::Unauthorized("HTTP 401".to_string()));
                    }
                    retry
                }
                Err(e) => return Err(SessionVerifyError::Transient(e.to_string())),
            }
        } else {
            resp
        };

        if !final_resp.status.is_success() {
            return Err(SessionVerifyError::Transient(format!(
                "SoundCloud API HTTP {}",
                final_resp.status
            )));
        }

        let profile: UserProfile = final_resp
            .json()
            .map_err(|e| SessionVerifyError::Transient(e.to_string()))?;
        if profile.id == 0 {
            return Err(SessionVerifyError::Transient(
                "Недействительный профиль SoundCloud".to_string(),
            ));
        }
        let generation_lock = self.session_epoch.lock();
        if *generation_lock != generation {
            return Err(SessionVerifyError::Transient(
                "Аккаунт изменился".to_string(),
            ));
        }
        let _ = self.storage.set_json("cached_profile", &profile);
        *self.profile.write() = Some(profile.clone());
        Ok(profile)
    }

    /// Проверяет сохранённую сессию через `GET /me`.
    pub async fn verify_saved_session(&self) -> Result<UserProfile> {
        self.verify_saved_session_status()
            .await
            .map_err(|e| anyhow!("{e}"))
    }

    /// Автоматический вход через изолированное окно браузера со встроенным обходом (PAC-мост, без VPN).
    pub async fn login_via_browser(&self) -> Result<UserProfile> {
        self.login_via_browser_with_stage(|_| {}).await
    }

    pub async fn login_via_browser_with_stage<S>(&self, on_stage: S) -> Result<UserProfile>
    where
        S: FnMut(auth::BrowserLoginStage),
    {
        let generation = *self.session_epoch.lock();
        auth::browser_auto_login_with_bridge(self.net.clone(), on_stage, |token| async move {
            anyhow::ensure!(*self.session_epoch.lock() == generation, "Вход отменён");
            self.login_with_token(&token).await
        })
        .await
    }

    /// Вход по введённому токену с локальной проверкой формата, проверкой на сервере и сохранением в Windows DPAPI.
    pub async fn login_with_token(&self, raw_input: &str) -> Result<UserProfile> {
        // Validate token format locally BEFORE hitting soundcloud.com for client_id.
        let parsed_token = auth::parse_oauth_token_input(raw_input).ok_or_else(|| {
            anyhow!("Введённая строка не похожа на токен SoundCloud (проверь формат токена)")
        })?;
        let generation = *self.session_epoch.lock();
        // Do not hard-fail sign-in if soundcloud.com HTML is blocked by ISP: try verifying
        // the OAuth token against api-v2.soundcloud.com/me directly when client_id isn't available.
        let cid = self.ensure_client_id().await.ok();
        let (token, profile) = auth::verify_token(
            &self.net,
            &parsed_token,
            cid.as_deref(),
            self.refresh_client_id(cid.as_deref()),
        )
        .await?;
        let mut current = self.session_epoch.lock();
        anyhow::ensure!(*current == generation, "Вход отменён");
        self.storage.save_soundcloud_session(&token, &profile)?;
        *self.refresh_session.write() = None;
        *self.oauth_token.write() = Some(token);
        *self.profile.write() = Some(profile.clone());
        *current = current.wrapping_add(1);
        Ok(profile)
    }

    /// Персональные подборки и тренды для главной страницы (без рекламы и промо-блоков).
    pub async fn get_home_shelves(&self) -> Result<Vec<HomeShelf>> {
        let mut shelves = Vec::new();
        let mut first_err: Option<anyhow::Error> = None;

        // Fetch personalized mixes and trending charts in parallel (2x faster Home load).
        let (mixed_res, charts_res) = tokio::join!(
            self.get_api_value("/mixed-selections?variant_ids=&limit=12"),
            self.get_public_api_value(
                "/charts?kind=trending&genre=soundcloud%3Agenres%3Aall-music&limit=25",
            ),
        );

        match mixed_res {
            Ok(val) => {
                if let Some(collection) = val.get("collection").and_then(|c| c.as_array()) {
                    for shelf_val in collection {
                        if is_ad_or_promoted(shelf_val) {
                            continue;
                        }
                        let title = shelf_val
                            .get("title")
                            .and_then(|t| t.as_str())
                            .unwrap_or("Подборка")
                            .to_string();
                        let subtitle = shelf_val
                            .get("description")
                            .and_then(|d| d.as_str())
                            .map(|s| s.to_string());
                        let mut playlists = Vec::new();
                        let mut tracks = Vec::new();
                        if let Some(items) = shelf_val
                            .get("items")
                            .and_then(|i| i.get("collection"))
                            .and_then(|c| c.as_array())
                        {
                            for item in items {
                                if is_ad_or_promoted(item) {
                                    continue;
                                }
                                let kind = item.get("kind").and_then(|k| k.as_str()).unwrap_or("");
                                if kind == "playlist" || kind == "system-playlist" {
                                    let mut item_val = item.clone();
                                    if item_val.get("urn").is_none()
                                        && let Some(raw_id) =
                                            item_val.get("id").and_then(|v| v.as_str()).map(str::to_owned)
                                        && let Some(obj) = item_val.as_object_mut()
                                    {
                                        obj.insert("urn".to_string(), Value::String(raw_id));
                                    }
                                    if let Ok(mut pl) = serde_json::from_value::<Playlist>(item_val)
                                        && !pl.title.is_empty()
                                    {
                                        if pl.kind.is_none() {
                                            pl.kind = Some(kind.to_string());
                                        }
                                        playlists.push(pl);
                                    }
                                } else if kind == "track"
                                    && let Ok(tr) = serde_json::from_value::<Track>(item.clone())
                                    && tr.id != 0
                                    && !tr.title.is_empty()
                                {
                                    tracks.push(tr);
                                }
                            }
                        }
                        if !playlists.is_empty() || !tracks.is_empty() {
                            shelves.push(HomeShelf {
                                title,
                                subtitle,
                                playlists,
                                tracks,
                            });
                        }
                    }
                }
            }
            Err(e) => {
                first_err = Some(e);
            }
        }

        // Добавляем полку актуальных трендов / чартов
        match charts_res {
            Ok(charts) => {
                let mut chart_tracks = Vec::new();
                if let Some(coll) = charts.get("collection").and_then(|c| c.as_array()) {
                    for entry in coll {
                        if is_ad_or_promoted(entry) {
                            continue;
                        }
                        let tr_val = entry.get("track").unwrap_or(entry);
                        if !is_ad_or_promoted(tr_val)
                            && let Ok(t) = serde_json::from_value::<Track>(tr_val.clone())
                            && t.id != 0
                            && !t.title.is_empty()
                        {
                            chart_tracks.push(t);
                        }
                    }
                }
                if !chart_tracks.is_empty() {
                    shelves.insert(
                        0,
                        HomeShelf {
                            title: "Тренды SoundCloud".to_string(),
                            subtitle: Some("Актуальные хиты без рекламы".to_string()),
                            playlists: Vec::new(),
                            tracks: chart_tracks,
                        },
                    );
                }
            }
            Err(e) => {
                if first_err.is_none() {
                    first_err = Some(e);
                }
            }
        }

        // Персональные подборки под стиль любимой музыки (из истории прослушиваний и лайков)
        let mut seed_ids: Vec<(u64, String)> = Vec::new();
        let history_rows = self.storage.list_play_history_recent(25);
        let mut seen_seed = HashSet::new();
        for row in history_rows.iter().take(25) {
            if row.track_id != 0
                && (row.track_id & 0x8000_0000_0000_0000) == 0
                && seen_seed.insert(row.track_id)
            {
                seed_ids.push((row.track_id, format!("{} - {}", row.artist, row.title)));
                if seed_ids.len() >= 3 {
                    break;
                }
            }
        }
        if seed_ids.is_empty() {
            for id in self
                .account_social_ids(SocialKind::Like)
                .into_iter()
                .take(3)
            {
                if id != 0 && (id & 0x8000_0000_0000_0000) == 0 && seen_seed.insert(id) {
                    seed_ids.push((id, String::new()));
                }
            }
        }

        if !seed_ids.is_empty() {
            let mut taste_mix = Vec::new();
            let mut taste_seen = HashSet::new();
            let related_batches = futures_util::future::join_all(
                seed_ids.iter().map(|(sid, _)| self.get_related_tracks(*sid, 14)),
            )
            .await;
            for (idx, ((_, label), rel_res)) in
                seed_ids.iter().zip(related_batches).enumerate()
            {
                if let Ok(rel) = rel_res {
                    if idx == 0 && !rel.is_empty() && !label.is_empty() {
                        shelves.insert(
                            0,
                            HomeShelf {
                                title: format!(
                                    "Похоже на {}",
                                    label.chars().take(34).collect::<String>()
                                ),
                                subtitle: Some("Персональный подбор по твоему вкусу".to_string()),
                                playlists: Vec::new(),
                                tracks: rel.iter().take(12).cloned().collect(),
                            },
                        );
                    }
                    for t in rel {
                        if taste_seen.insert(t.id) {
                            taste_mix.push(t);
                        }
                    }
                }
            }
            if !taste_mix.is_empty() {
                shelves.insert(
                    0,
                    HomeShelf {
                        title: "Для тебя · В твоём стиле".to_string(),
                        subtitle: Some(
                            "Собрано на основе твоих лайков и прослушиваний".to_string(),
                        ),
                        playlists: Vec::new(),
                        tracks: taste_mix.into_iter().take(18).collect(),
                    },
                );
            }
        }

        if shelves.is_empty()
            && let Some(err) = first_err
        {
            return Err(err);
        }
        Ok(shelves)
    }

    /// Лента подписок (`/stream`) с курсорной пагинацией `next_href` и вырезкой рекламы.
    pub async fn personal_reposts(&self, user: u64) -> Result<(Vec<Track>,Vec<Playlist>)> {
        self.require_account(user)?;
        let mut next = Some(format!("/stream/users/{user}/reposts?limit=100&linked_partitioning=1"));
        let mut seen = std::collections::HashSet::new();
        let mut ids = std::collections::HashSet::new();
        let mut tracks = Vec::new();
        let mut playlists = Vec::new();
        let mut sets = std::collections::HashSet::new();
        let mut page_count = 0usize;
        const MAX_REPOST_PAGES: usize = 50;
        while let Some(url) = next {
            if page_count >= MAX_REPOST_PAGES || tracks.len() >= 5_000 {
                break;
            }
            page_count += 1;
            self.require_account(user)?;
            anyhow::ensure!(seen.insert(url.clone()),"Повтор страницы репостов");
            let page = self.get_api_value(&url).await?;
            let rows = page["collection"].as_array().context("Нет списка репостов")?;
            for row in rows {
                if let Some(value) = row.get("playlist")
                    && let Ok(pl) = serde_json::from_value::<Playlist>(value.clone())
                    && pl.id != 0 && sets.insert(pl.id) {
                    playlists.push(pl);
                }
                if let Some(value) = row.get("track")
                    && let Ok(track) = serde_json::from_value::<Track>(value.clone())
                    && track.id != 0 && ids.insert(track.id) {
                    tracks.push(track);
                }
            }
            next = page["next_href"].as_str().filter(|v| !v.is_empty()).map(str::to_owned);
        }
        Ok((tracks,playlists))
    }

    pub async fn get_stream_feed_page(
        &self,
        limit: usize,
        next_href: Option<&str>,
    ) -> Result<Paged<FeedItem>> {
        let ep = match next_href {
            Some(u) if !u.trim().is_empty() => u.to_string(),
            _ => format!("/stream?limit={limit}&linked_partitioning=1"),
        };
        let val = self.get_api_value(&ep).await?;
        let next = val
            .get("next_href")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string());
        let blocklist = self.storage.load_blocklist();
        let mut items = Vec::new();
        if let Some(coll) = val.get("collection").and_then(|c| c.as_array()) {
            for entry in coll {
                if is_ad_or_promoted(entry) {
                    continue;
                }
                let ty = entry.get("type").and_then(|v| v.as_str()).unwrap_or("");
                let is_repost = ty.contains("repost");
                let created_at = entry
                    .get("created_at")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let actor_name = entry
                    .get("user")
                    .and_then(|u| u.get("username"))
                    .and_then(|s| s.as_str())
                    .unwrap_or("")
                    .to_string();

                if let Some(track_val) = entry.get("track") {
                    if is_ad_or_promoted(track_val) {
                        continue;
                    }
                    if let Ok(track) = serde_json::from_value::<Track>(track_val.clone())
                        && track.id != 0
                        && !track.title.is_empty()
                        && !blocklist.is_track_blocked(&track)
                    {
                        let actor = if actor_name.is_empty() {
                            track.user.display_name().to_string()
                        } else {
                            actor_name
                        };
                        items.push(FeedItem {
                            track,
                            is_repost,
                            actor_name: actor,
                            created_at,
                        });
                    }
                }
            }
        }
        Ok(Paged {
            items,
            next_href: next,
        })
    }

    pub async fn get_stream_feed(&self, limit: usize) -> Result<Vec<FeedItem>> {
        Ok(self.get_stream_feed_page(limit, None).await?.items)
    }

    /// Лайкнутые треки пользователя (`/users/{id}/track_likes`) с курсорной пагинацией `next_href` (не затирает старые ID!).
    pub async fn get_user_likes_page(
        &self,
        user_id: u64,
        limit: usize,
        next_href: Option<&str>,
    ) -> Result<Paged<Track>> {
        let ep = match next_href {
            Some(u) if !u.trim().is_empty() => u.to_string(),
            _ => format!("/users/{user_id}/track_likes?limit={limit}&linked_partitioning=1"),
        };
        let val = self.get_api_value(&ep).await?;
        let next = val
            .get("next_href")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string());
        let mut tracks = Vec::new();
        if let Some(coll) = val.get("collection").and_then(|c| c.as_array()) {
            for entry in coll {
                if is_ad_or_promoted(entry) {
                    continue;
                }
                let tr_val = entry.get("track").unwrap_or(entry);
                if let Ok(t) = serde_json::from_value::<Track>(tr_val.clone())
                    && t.id != 0
                    && !t.title.is_empty()
                {
                    tracks.push(t);
                }
            }
        }
        let ids: Vec<u64> = tracks.iter().map(|t| t.id).collect();
        if self.require_account(user_id).is_ok() {
            let _ = self
                .storage
                .merge_social_ids(user_id, SocialKind::Like, &ids);
        }
        Ok(Paged {
            items: tracks,
            next_href: next,
        })
    }

    pub async fn get_user_likes(&self, user_id: u64, limit: usize) -> Result<Vec<Track>> {
        Ok(self.get_user_likes_page(user_id, limit, None).await?.items)
    }

    /// История прослушиваний с реальным `played_at` и сохранением повторов (`/me/play-history/tracks`).
    /// Проходит до 5 страниц `next_href` (максимум ~500 недавних прослушиваний) для мёржа в статистику.
    pub async fn get_play_history_events(
        &self,
        max_items: usize,
    ) -> Result<Vec<crate::stats::RemotePlayEvent>> {
        let cap = max_items.clamp(1, 500);
        let mut next: Option<String> =
            Some("/me/play-history/tracks?limit=100&linked_partitioning=1".to_string());
        let mut out = Vec::new();
        for _ in 0..5 {
            if out.len() >= cap {
                break;
            }
            let Some(ep) = next.take() else {
                break;
            };
            let val = self.get_api_value(&ep).await?;
            if let Some(coll) = val.get("collection").and_then(|c| c.as_array()) {
                for entry in coll {
                    let tr_val = entry.get("track").unwrap_or(entry);
                    let Ok(track) = serde_json::from_value::<Track>(tr_val.clone()) else {
                        continue;
                    };
                    if track.id == 0 || track.title.trim().is_empty() {
                        continue;
                    }
                    let played_ms = entry
                        .get("played_at")
                        .and_then(|v| v.as_i64())
                        .unwrap_or(0);
                    if played_ms <= 0 {
                        continue;
                    }
                    let played_at = if played_ms > 10_000_000_000 {
                        played_ms / 1_000
                    } else {
                        played_ms
                    };
                    out.push(crate::stats::RemotePlayEvent { track, played_at });
                    if out.len() >= cap {
                        break;
                    }
                }
            }
            next = val
                .get("next_href")
                .and_then(|v| v.as_str())
                .filter(|s| !s.trim().is_empty())
                .map(str::to_owned);
        }
        Ok(out)
    }

    /// История прослушиваний (`/me/play-history/tracks`).
    pub async fn get_play_history(&self, limit: usize) -> Result<Vec<Track>> {
        let val = self
            .get_api_value(&format!("/me/play-history/tracks?limit={limit}"))
            .await?;
        let mut tracks = Vec::new();
        let mut seen = HashSet::new();
        if let Some(coll) = val.get("collection").and_then(|c| c.as_array()) {
            for entry in coll {
                let tr_val = entry.get("track").unwrap_or(entry);
                if let Ok(t) = serde_json::from_value::<Track>(tr_val.clone())
                    && t.id != 0
                    && !t.title.is_empty()
                    && seen.insert(t.id)
                {
                    tracks.push(t);
                }
            }
        }
        Ok(tracks)
    }

    /// Плейлисты и альбомы из библиотеки пользователя.
    pub async fn get_my_playlists(&self, limit: usize) -> Result<Vec<Playlist>> {
        if self.has_refresh_session() {
            let generation = self.session_generation();
            let owned = format!("/me/playlists?show_tracks=false&linked_partitioning=true&limit={limit}");
            let liked = format!("/me/likes/playlists?linked_partitioning=true&limit={limit}");
            let (owned, liked) = tokio::join!(self.get_oauth_value(&owned), self.get_oauth_value(&liked));
            anyhow::ensure!(self.session_generation() == generation, "Аккаунт изменился");
            let mut ids = HashSet::new();
            let pages = match (owned, liked) {
                (Ok(a), Ok(b)) => vec![a,b],
                (Ok(page), Err(_)) | (Err(_), Ok(page)) => vec![page],
                (Err(err), Err(_)) => return Err(err),
            };
            return Ok(pages.into_iter()
                .flat_map(|mut value| {
                    value.as_array_mut().map(std::mem::take).or_else(|| {
                        value.get_mut("collection")?.as_array_mut().map(std::mem::take)
                    }).unwrap_or_default()
                })
                .filter_map(|value| parse_oauth_playlist(value).ok())
                .filter(|playlist| ids.insert(playlist.id))
                .take(limit)
                .collect());
        }
        let val = self
            .get_api_value(&format!("/me/library/all?limit={limit}"))
            .await?;
        let mut playlists = Vec::new();
        if let Some(coll) = val.get("collection").and_then(|c| c.as_array()) {
            for entry in coll {
                if is_ad_or_promoted(entry) {
                    continue;
                }
                if let Some(pl_val) = entry.get("playlist")
                    && let Ok(pl) = serde_json::from_value::<Playlist>(pl_val.clone())
                    && pl.id != 0
                    && !pl.title.is_empty()
                {
                    playlists.push(pl);
                }
            }
        }
        Ok(playlists)
    }

    /// Загружает полный плейлист вместе со всеми метаданными его треков (SoundCloud API v2
    /// возвращает часть треков только по `id`, поэтому догружаем их батчами через `/tracks?ids=...`).
    /// Fetches full metadata for a single track ID (used to hydrate stub tracks in player bar).
    pub async fn get_track_by_id(&self, track_id: u64) -> Result<Option<Track>> {
        if track_id == 0 {
            return Ok(None);
        }
        let arr_val = self.get_api_value(&format!("/tracks?ids={track_id}")).await?;
        let mut list: Vec<Track> = serde_json::from_value(arr_val).unwrap_or_default();
        Ok(list.pop())
    }

    pub async fn get_playlist_full(&self, playlist_id: u64) -> Result<Playlist> {
        self.get_playlist_full_ref(playlist_id, None).await
    }

    pub async fn get_playlist_full_ref(&self, playlist_id: u64, urn: Option<&str>) -> Result<Playlist> {
        let is_system_urn = urn.is_some_and(|u| u.contains("system-playlists"));
        if self.has_refresh_session() && !is_system_urn {
            return parse_oauth_playlist(self.get_oauth_value(&format!(
                "/playlists/soundcloud:playlists:{playlist_id}?show_tracks=true"
            )).await?);
        }
        let val = if let Some(u) = urn.filter(|u| !u.is_empty() && u.contains("system-playlists")) {
            let encoded: String = form_urlencoded::byte_serialize(u.as_bytes()).collect();
            self.get_api_value(&format!("/playlists/{encoded}?representation=full"))
                .await
                .ok()
        } else {
            None
        };
        let val = match val {
            Some(v) => v,
            None if is_system_urn => {
                let u = urn.unwrap_or_default();
                let encoded: String = form_urlencoded::byte_serialize(u.as_bytes()).collect();
                match self
                    .get_api_value(&format!("/system-playlists/{encoded}?representation=full"))
                    .await
                {
                    Ok(v) => v,
                    Err(_) => {
                        self.get_api_value(&format!("/playlists/{playlist_id}?representation=full"))
                            .await?
                    }
                }
            }
            None => {
                self.get_api_value(&format!("/playlists/{playlist_id}?representation=full"))
                    .await?
            }
        };
        let mut pl: Playlist = serde_json::from_value(val)?;
        if pl.urn.is_none() {
            pl.urn = urn.map(str::to_owned);
        }

        let stub_ids: Vec<u64> = pl
            .tracks
            .iter()
            .filter(|t| t.title.is_empty() && t.id != 0)
            .map(|t| t.id)
            .collect();

        if !stub_ids.is_empty() {
            let mut hydrated = std::collections::HashMap::<u64, Track>::new();
            for chunk in stub_ids.chunks(40) {
                let ids_param = chunk
                    .iter()
                    .map(|id| id.to_string())
                    .collect::<Vec<_>>()
                    .join(",");
                if let Ok(arr_val) = self
                    .get_api_value(&format!("/tracks?ids={ids_param}"))
                    .await
                    && let Ok(list) = serde_json::from_value::<Vec<Track>>(arr_val)
                {
                    for tr in list {
                        hydrated.insert(tr.id, tr);
                    }
                }
            }
            for tr in &mut pl.tracks {
                if tr.title.is_empty()
                    && let Some(full) = hydrated.remove(&tr.id)
                {
                    *tr = full;
                }
            }
            pl.tracks.retain(|t| !t.title.is_empty());
        }
        Ok(pl)
    }

    /// Batch-hydrates tracks by ID via SoundCloud `/tracks?ids=...` in chunks of 40.
    pub async fn fetch_tracks_by_ids(&self, ids: &[u64]) -> Vec<Track> {
        let mut out = Vec::new();
        for chunk in ids.chunks(40) {
            let ids_param = chunk
                .iter()
                .map(|id| id.to_string())
                .collect::<Vec<_>>()
                .join(",");
            if let Ok(arr_val) = self
                .get_api_value(&format!("/tracks?ids={ids_param}"))
                .await
                && let Ok(list) = serde_json::from_value::<Vec<Track>>(arr_val)
            {
                out.extend(list);
            }
        }
        out
    }

    /// Track lookup for matching and other background jobs. Does not change search history.
    pub async fn search_tracks(&self, query: &str, limit: usize) -> Result<Vec<Track>> {
        let encoded: String = form_urlencoded::byte_serialize(query.trim().as_bytes()).collect();
        let value = self
            .get_public_api_value(&format!("/search/tracks?q={encoded}&limit={limit}"))
            .await?;
        Ok(value
            .get("collection")
            .and_then(|value| value.as_array())
            .into_iter()
            .flatten()
            .filter(|item| !is_ad_or_promoted(item))
            .filter_map(|item| serde_json::from_value::<Track>(item.clone()).ok())
            .filter(|track| track.id != 0 && !track.title.is_empty())
            .collect())
    }

    /// Time-filtered SoundCloud track search (`filter.created_at`: `last_week`, `last_month`, `last_year`).
    /// Falls back cleanly to standard search if the filter yields nothing or errors.
    pub async fn search_tracks_recent(
        &self,
        query: &str,
        created_at_filter: &str,
        limit: usize,
    ) -> Result<Vec<Track>> {
        let q = query.trim();
        if q.is_empty() {
            return Ok(Vec::new());
        }
        let encoded: String = form_urlencoded::byte_serialize(q.as_bytes()).collect();
        let ep = format!(
            "/search/tracks?q={encoded}&filter.created_at={created_at_filter}&limit={limit}"
        );
        let res = self.get_public_api_value(&ep).await;
        if let Ok(value) = res {
            let tracks: Vec<Track> = value
                .get("collection")
                .and_then(|v| v.as_array())
                .into_iter()
                .flatten()
                .filter(|item| !is_ad_or_promoted(item))
                .filter_map(|item| serde_json::from_value::<Track>(item.clone()).ok())
                .filter(|track| track.id != 0 && !track.title.is_empty())
                .collect();
            if !tracks.is_empty() {
                return Ok(tracks);
            }
        }
        self.search_tracks(q, limit).await
    }

    /// Lightweight user profile fetch used to hydrate partial `Track.user` stubs in Freshmen mode.
    async fn fetch_user_profile_light(&self, user_id: u64) -> Option<UserProfile> {
        if user_id == 0 {
            return None;
        }
        let val = self
            .get_public_api_value(&format!("/users/{user_id}"))
            .await
            .ok()?;
        let prof = serde_json::from_value::<UserProfile>(val).ok()?;
        (prof.id != 0).then_some(prof)
    }

    /// Полнотекстовый поиск по трекам, плейлистам и артистам SoundCloud (с вырезкой рекламы).
    pub async fn search(&self, query: &str, limit: usize) -> Result<SearchResults> {
        let q_trim = query.trim();
        if q_trim.is_empty() {
            return Ok(SearchResults::default());
        }
        let encoded: String = form_urlencoded::byte_serialize(q_trim.as_bytes()).collect();

        let q_tracks = format!("/search/tracks?q={encoded}&limit={limit}");
        let q_playlists = format!("/search/playlists?q={encoded}&limit=12");
        let q_users = format!("/search/users?q={encoded}&limit=12");
        let (tr_res, pl_res, us_res) = tokio::join!(
            self.get_public_api_value(&q_tracks),
            self.get_public_api_value(&q_playlists),
            self.get_public_api_value(&q_users),
        );

        if let (Err(tracks), Err(_), Err(_)) = (&tr_res, &pl_res, &us_res) {
            anyhow::bail!("SoundCloud недоступен: {tracks}");
        }
        let mut results = SearchResults {
            query: q_trim.to_string(),
            ..Default::default()
        };

        if let Ok(v) = tr_res
            && let Some(coll) = v.get("collection").and_then(|c| c.as_array())
        {
            for item in coll {
                if is_ad_or_promoted(item) {
                    continue;
                }
                if let Ok(t) = serde_json::from_value::<Track>(item.clone())
                    && t.id != 0
                    && !t.title.is_empty()
                {
                    results.tracks.push(t);
                }
            }
        }
        if let Ok(v) = pl_res
            && let Some(coll) = v.get("collection").and_then(|c| c.as_array())
        {
            for item in coll {
                if is_ad_or_promoted(item) {
                    continue;
                }
                if let Ok(p) = serde_json::from_value::<Playlist>(item.clone())
                    && p.id != 0
                    && !p.title.is_empty()
                {
                    results.playlists.push(p);
                }
            }
        }
        if let Ok(v) = us_res
            && let Some(coll) = v.get("collection").and_then(|c| c.as_array())
        {
            for item in coll {
                if is_ad_or_promoted(item) {
                    continue;
                }
                if let Ok(u) = serde_json::from_value::<UserProfile>(item.clone())
                    && u.id != 0
                    && !u.username.is_empty()
                {
                    results.artists.push(u);
                }
            }
        }

        Ok(results)
    }

    /// Полная страница артиста (профиль, популярные треки, релизы, плейлисты).
    pub async fn get_artist_page(&self, user_id: u64) -> Result<ArtistPage> {
        let u_prof = format!("/users/{user_id}");
        let u_top = format!("/users/{user_id}/toptracks?limit=15");
        let u_tracks = format!("/users/{user_id}/tracks?limit=25");
        let u_pl = format!("/users/{user_id}/playlists?limit=12");
        let (prof_v, top_v, tracks_v, pl_v) = tokio::join!(
            self.get_api_value(&u_prof),
            self.get_api_value(&u_top),
            self.get_api_value(&u_tracks),
            self.get_api_value(&u_pl),
        );

        let profile: UserProfile = serde_json::from_value(prof_v?)?;
        let parse_tracks = |val: Result<Value>| -> Vec<Track> {
            val.ok()
                .and_then(|v| v.get("collection").and_then(|c| c.as_array()).cloned())
                .map(|arr| {
                    arr.into_iter()
                        .filter(|x| !is_ad_or_promoted(x))
                        .filter_map(|x| serde_json::from_value::<Track>(x).ok())
                        .filter(|t| t.id != 0 && !t.title.is_empty())
                        .collect()
                })
                .unwrap_or_default()
        };
        let playlists = pl_v
            .ok()
            .and_then(|v| v.get("collection").and_then(|c| c.as_array()).cloned())
            .map(|arr| {
                arr.into_iter()
                    .filter_map(|x| serde_json::from_value::<Playlist>(x).ok())
                    .filter(|p| p.id != 0 && !p.title.is_empty())
                    .collect()
            })
            .unwrap_or_default();

        Ok(ArtistPage {
            profile,
            top_tracks: parse_tracks(top_v),
            recent_tracks: parse_tracks(tracks_v),
            playlists,
        })
    }

    /// Поставить или снять лайк с трека в реальном аккаунте SoundCloud (официальный API для OAuth / совместимый api-v2 для web-сессии).
    pub async fn set_track_like(&self, user_id: u64, track_id: u64, like: bool) -> Result<()> {
        self.require_account(user_id)?;
        let op = if like {
            MutationOp::LikeTrack
        } else {
            MutationOp::UnlikeTrack
        };
        let mut mutation_result = self.send_track_like_once(user_id, track_id, like, op).await;

        // If DataDome / security CAPTCHA blocked the direct HTTP like/unlike, execute it
        // directly inside our persistent Edge/Chromium session (real Chromium TLS/JS fingerprint).
        // Headless runs first; a visible window opens only if Chromium itself hits an interactive
        // captcha, waiting patiently until the API call succeeds or the user closes the window.
        if let Err(ref err) = mutation_result
            && let Some(challenge) = err.downcast_ref::<SecurityChallenge>()
        {
            let challenge_url = challenge.challenge_url.clone();
            mutation_result = self
                .execute_track_like_via_browser(
                    user_id,
                    track_id,
                    like,
                    op,
                    challenge_url.as_deref(),
                )
                .await;
        }

        if let Err(err) = mutation_result {
            let ambiguous_network = err.downcast_ref::<SecurityChallenge>().is_none()
                && err.downcast_ref::<ApiStatus>().is_none();
            if ambiguous_network
                && let Ok(items) = self.get_user_likes(user_id, 30).await
            {
                let ids: Vec<u64> = items.iter().map(|t| t.id).collect();
                if can_confirm_like_from_first_page(&ids, 30, track_id, like) == Some(true) {
                    self.require_account(user_id)?;
                    let _ = self.storage.set_social_id(user_id, SocialKind::Like, track_id, like);
                    return Ok(());
                }
            }
            if ambiguous_network {
                return Err(anyhow!(
                    "Результат изменения лайка не подтверждён из-за обрыва сети (повтори позже): {err}"
                ));
            }
            return Err(err);
        }
        self.require_account(user_id)?;
        if let Err(err) = self
            .storage
            .set_social_id(user_id, SocialKind::Like, track_id, like)
        {
            tracing::warn!("Failed to persist local like state in SQLite: {err:#}");
        }
        Ok(())
    }

    async fn send_track_like_once(
        &self,
        user_id: u64,
        track_id: u64,
        like: bool,
        op: MutationOp,
    ) -> Result<()> {
        if self.has_refresh_session() {
            let method = if like { Method::POST } else { Method::DELETE };
            self.mutate_api_json(
                op,
                method,
                &format!("/likes/tracks/soundcloud:tracks:{track_id}"),
                None,
                true,
            )
            .await
            .map(|_| ())
        } else {
            let method = if like { Method::PUT } else { Method::DELETE };
            let primary_ep = format!("/users/{user_id}/track_likes/{track_id}");
            let response = self
                .mutate_api_json(op, method.clone(), &primary_ep, None, false)
                .await;
            if response.as_ref().is_err_and(|e| {
                e.downcast_ref::<ApiStatus>().is_some_and(|status| {
                    matches!(
                        status.0,
                        http::StatusCode::NOT_FOUND | http::StatusCode::METHOD_NOT_ALLOWED
                    )
                })
            }) {
                self.require_account(user_id)?;
                self.mutate_api_json(
                    op,
                    method,
                    &format!("/me/track_likes/{track_id}"),
                    None,
                    false,
                )
                .await
                .map(|_| ())
            } else {
                response.map(|_| ())
            }
        }
    }

    /// Возвращает упорядоченный список доступных CDN-потоков `(url, is_hls, ext_hint)` для перебора при сбое старта.
    pub async fn resolve_stream_candidates(
        &self,
        track: &Track,
        use_data_saver: bool,
    ) -> Result<Vec<(String, bool, String)>> {
        match self.resolve_stream_candidates_inner(track, use_data_saver, false).await {
            Ok(candidates) => Ok(candidates),
            Err(error) if track.id != 0 && !track.is_geo_blocked()
                && !track.ordered_transcodings_for_mode(use_data_saver).is_empty() =>
            {
                self.resolve_stream_candidates_inner(track, use_data_saver, true)
                    .await
                    .map_err(|fresh| fresh.context(format!("Первоначальная попытка: {error:#}")))
            }
            Err(error) => Err(error),
        }
    }

    pub async fn resolve_fresh_stream_candidates(
        &self,
        track: &Track,
        use_data_saver: bool,
    ) -> Result<Vec<(String, bool, String)>> {
        if track.id != 0 {
            self.stream_url_cache
                .write()
                .remove(&(track.id, use_data_saver));
        }
        self.resolve_stream_candidates_inner(track, use_data_saver, true)
            .await
    }

    /// Quietly warms the in-memory stream URL cache for an upcoming queued track so switching
    /// skips OAuth/API resolution latency.
    pub async fn prefetch_stream_candidates(&self, track: &Track, use_data_saver: bool) {
        if track.id == 0 || track.is_local() || track.is_geo_blocked() {
            return;
        }
        let _ = self
            .resolve_stream_candidates_inner(track, use_data_saver, false)
            .await;
    }

    fn cache_stream_candidates(
        &self,
        track_id: u64,
        use_data_saver: bool,
        session_gen: u64,
        candidates: &[(String, bool, String)],
    ) {
        if track_id == 0 || candidates.is_empty() {
            return;
        }
        let mut cache = self.stream_url_cache.write();
        if cache.len() >= STREAM_CACHE_MAX_ENTRIES {
            cache.retain(|_, v| {
                v.session_gen == session_gen && v.fetched_at.elapsed() < STREAM_CACHE_TTL
            });
            if cache.len() >= STREAM_CACHE_MAX_ENTRIES {
                cache.clear();
            }
        }
        cache.insert(
            (track_id, use_data_saver),
            StreamCacheEntry {
                fetched_at: Instant::now(),
                session_gen,
                candidates: candidates.to_vec(),
            },
        );
    }

    async fn resolve_stream_candidates_inner(
        &self,
        track: &Track,
        use_data_saver: bool,
        force_refresh: bool,
    ) -> Result<Vec<(String, bool, String)>> {
        let cur_epoch = *self.session_epoch.lock();
        if !force_refresh && track.id != 0 {
            let cached = self
                .stream_url_cache
                .read()
                .get(&(track.id, use_data_saver))
                .filter(|entry| {
                    entry.session_gen == cur_epoch
                        && entry.fetched_at.elapsed() < STREAM_CACHE_TTL
                        && !entry.candidates.is_empty()
                })
                .map(|entry| entry.candidates.clone());
            if let Some(hit) = cached {
                return Ok(hit);
            }
        }
        self.refresh_if_needed(None).await?;
        let (generation, auth) = {
            let generation = self.session_epoch.lock();
            (*generation, self.auth_header_value())
        };
        if self.has_refresh_session() && track.id != 0 && !track.is_geo_blocked()
            && let Ok(streams_val) = tokio::time::timeout(
                std::time::Duration::from_secs(5),
                self.get_oauth_value(&format!("/tracks/soundcloud:tracks:{}/streams", track.id)),
            )
            .await
            .unwrap_or_else(|_| Err(anyhow!("OAuth streams timeout")))
        {
            let mut official_streams: Vec<(String, bool, String)> = Vec::new();
            let order: &[(&str, bool, &str)] = if use_data_saver {
                &[
                    ("hls_opus_64_url", true, "ogg"),
                    ("hls_mp3_128_url", true, "mp3"),
                    ("http_mp3_128_url", false, "mp3"),
                    ("hls_aac_160_url", true, "m4a"),
                ]
            } else {
                &[
                    ("hls_aac_160_url", true, "m4a"),
                    ("http_mp3_128_url", false, "mp3"),
                    ("hls_mp3_128_url", true, "mp3"),
                    ("hls_opus_64_url", true, "ogg"),
                ]
            };
            for &(field, is_hls, ext) in order {
                if let Some(u) = streams_val.get(field).and_then(|v| v.as_str())
                    && Url::parse(u).is_ok_and(|url| {
                        url.scheme() == "https"
                            && url.host_str().is_some()
                            && url.username().is_empty()
                            && url.password().is_none()
                    })
                {
                    official_streams.push((u.to_string(), is_hls, ext.to_string()));
                }
            }
            if !official_streams.is_empty() {
                self.cache_stream_candidates(
                    track.id,
                    use_data_saver,
                    generation,
                    &official_streams,
                );
                return Ok(official_streams);
            }
        }
        let hydrated_track = if (force_refresh || track.ordered_transcodings_for_mode(use_data_saver).is_empty())
            && track.id != 0 && !track.is_geo_blocked()
        {
            let metadata = self.get_api_value(&format!("/tracks/{}", track.id)).await
                .context("Не удалось загрузить данные аудиопотока")?;
            Some(serde_json::from_value::<Track>(metadata).context("Некорректные данные трека SoundCloud")?)
        } else {
            None
        };
        let active_track = hydrated_track.as_ref().unwrap_or(track);
        let candidates = active_track.ordered_transcodings_for_mode(use_data_saver);

        if candidates.is_empty() {
            return Err(if active_track.is_geo_blocked() {
                anyhow!("Трек недоступен для воспроизведения в твоём регионе")
            } else {
                anyhow!("Для этого трека не найден доступный аудиопоток")
            });
        }

        let cid = match self.cached_or_configured_client_id() {
            Some(c) => Some(c),
            None if auth.is_some() => None,
            None => Some(self.ensure_client_id().await?),
        };
        anyhow::ensure!(self.session_generation() == generation, "Аккаунт изменился");
        let mut headers: Vec<(&str, &str)> = vec![
            ("Origin", "https://soundcloud.com"),
            ("Referer", "https://soundcloud.com/"),
        ];
        if let Some(ref a) = auth {
            headers.push(("Authorization", a));
        }

        #[derive(Deserialize)]
        struct StreamUrlResp {
            url: String,
        }

        use futures_util::StreamExt;
        let prepared: Vec<_> = candidates
            .into_iter()
            .enumerate()
            .map(|(idx, transcoding)| {
                let is_hls = transcoding.format.protocol == "hls";
                let ext_hint = if transcoding.format.mime_type.contains("mp4")
                    || transcoding.format.mime_type.contains("aac")
                    || transcoding.preset.starts_with("aac")
                {
                    "m4a".to_string()
                } else if transcoding.format.mime_type.contains("ogg")
                    || transcoding.preset.starts_with("opus")
                {
                    "ogg".to_string()
                } else {
                    "mp3".to_string()
                };
                let req_url = official_api_url(&transcoding.url).map(|mut req_url| {
                    if let Some(ref c) = cid {
                        req_url = with_client_id(req_url, c);
                    }
                    if let Some(ref ta) = active_track.track_authorization
                        && !ta.is_empty()
                    {
                        req_url
                            .query_pairs_mut()
                            .append_pair("track_authorization", ta);
                    }
                    req_url
                });
                (idx, is_hls, ext_hint, req_url)
            })
            .collect();

        let headers_ref = &headers;
        type StreamCandidateResult = (usize, Result<(String, bool, String)>);
        let mut results: Vec<StreamCandidateResult> =
            futures_util::stream::iter(prepared)
                .map(|(idx, is_hls, ext_hint, req_url)| async move {
                    let req_url = match req_url {
                        Ok(u) => u,
                        Err(_) => {
                            return (
                                idx,
                                Err(anyhow!("Недоверенный адрес транскодирования SoundCloud")),
                            );
                        }
                    };
                    let fetched = tokio::time::timeout(
                        std::time::Duration::from_secs(12),
                        self.net.get_json::<StreamUrlResp>(req_url.as_str(), headers_ref),
                    )
                    .await;
                    let res = match fetched {
                        Ok(Ok(resolved)) => {
                            if Url::parse(&resolved.url).is_ok_and(|url| {
                                url.scheme() == "https"
                                    && url.host_str().is_some()
                                    && url.username().is_empty()
                                    && url.password().is_none()
                            }) {
                                Ok((resolved.url, is_hls, ext_hint))
                            } else {
                                Err(anyhow!("Недоверенный или пустой URL потока"))
                            }
                        }
                        Ok(Err(e)) => Err(e),
                        Err(_) => Err(anyhow!("Таймаут получения URL аудиопотока")),
                    };
                    (idx, res)
                })
                .buffer_unordered(4)
                .collect()
                .await;
        anyhow::ensure!(self.session_generation() == generation, "Аккаунт изменился");
        results.sort_by_key(|(idx, _)| *idx);

        let mut resolved_list = Vec::new();
        let mut last_err = None;
        for (_, item) in results {
            match item {
                Ok(entry) => resolved_list.push(entry),
                Err(e) => last_err = Some(e),
            }
        }

        if resolved_list.is_empty() {
            return Err(last_err
                .unwrap_or_else(|| anyhow!("Не удалось получить ссылку на аудиопоток CDN"))
                .context("Не удалось получить ссылку на аудиопоток CDN"));
        }
        self.cache_stream_candidates(track.id, use_data_saver, generation, &resolved_list);
        Ok(resolved_list)
    }

    /// Возвращает чистый конечный URL аудиопотока (`m3u8` или прямой `mp3`), формат (`is_hls`, `ext_hint`) без рекламы.
    pub async fn resolve_stream_url(&self, track: &Track) -> Result<(String, bool, String)> {
        let data_saver = self.net.config().data_saver_mode;
        self.resolve_stream_candidates(track, data_saver)
            .await?
            .into_iter()
            .next()
            .ok_or_else(|| anyhow!("Не удалось получить ссылку на аудиопоток CDN"))
    }

    /// Загружает пики звуковой волны (`wis.sndcdn.com`) с локальным дисковым кэшем.
    pub async fn fetch_waveform(
        &self,
        track_id: u64,
        waveform_url: &str,
        bars: usize,
    ) -> Result<Vec<f32>> {
        let cache_file = self
            .storage
            .paths()
            .waveform_cache
            .join(format!("{track_id}_{bars}.json"));

        let cache_file_read = cache_file.clone();
        let cached = tokio::task::spawn_blocking(move || -> Option<Vec<f32>> {
            let bytes = std::fs::read(&cache_file_read).ok()?;
            let peaks = serde_json::from_slice::<Vec<f32>>(&bytes).ok()?;
            if peaks.len() != bars {
                return None;
            }
            if let Ok(file) = std::fs::OpenOptions::new().write(true).open(&cache_file_read) {
                let _ = file.set_modified(std::time::SystemTime::now());
            }
            Some(peaks)
        })
        .await
        .ok()
        .flatten();
        if let Some(peaks) = cached {
            return Ok(peaks);
        }

        anyhow::ensure!(
            is_public_https_media_url(waveform_url),
            "Недопустимый URL звуковой волны"
        );
        #[derive(Deserialize)]
        struct RawWave {
            samples: Vec<f32>,
        }
        let raw: RawWave = self.net.get_json(waveform_url, &[]).await?;
        let peaks = resample_waveform(&raw.samples, bars);
        if let Ok(bytes) = serde_json::to_vec(&peaks) {
            let _ = tokio::fs::write(&cache_file, bytes).await;
        }
        Ok(peaks)
    }

    /// Загружает тайм-комментарии на звуковой волне трека (кэш 24ч, фильтр спама, дедуп, сортировка по мс).
    pub async fn fetch_track_comments(
        &self,
        track_id: u64,
        limit: usize,
    ) -> Result<Vec<TrackComment>> {
        if let Some(cached_json) = self.storage.get_comments_cache(track_id, 86_400)
            && let Ok(mut cached) = serde_json::from_str::<Vec<TrackComment>>(&cached_json)
        {
            cached.retain(|c| !is_spam_or_junk_comment(&c.body));
            return Ok(cached);
        }

        let val = self
            .get_api_value(&format!(
                "/tracks/{track_id}/comments?threaded=0&filter_replies=1&limit={limit}"
            ))
            .await?;
        let mut comments = Vec::new();
        let mut seen_pairs: HashSet<(String, String)> = HashSet::new();
        if let Some(coll) = val.get("collection").and_then(|c| c.as_array()) {
            for item in coll {
                let id = item.get("id").and_then(|v| v.as_u64()).unwrap_or(0);
                let body = item
                    .get("body")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim()
                    .to_string();
                if is_spam_or_junk_comment(&body) {
                    continue;
                }
                let timestamp_ms = item.get("timestamp").and_then(|v| v.as_u64()).unwrap_or(0);
                let user_name = item
                    .get("user")
                    .and_then(|u| u.get("username"))
                    .and_then(|s| s.as_str())
                    .unwrap_or("Listener")
                    .to_string();
                let user_avatar = item
                    .get("user")
                    .and_then(|u| u.get("avatar_url"))
                    .and_then(|s| s.as_str())
                    .map(|s| s.to_string());
                let created_at = item
                    .get("created_at")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let dedup_key = (user_name.to_lowercase(), body.to_lowercase());
                if !seen_pairs.insert(dedup_key) {
                    continue;
                }
                comments.push(TrackComment {
                    id,
                    body,
                    timestamp_ms,
                    user_name,
                    user_avatar,
                    created_at,
                });
            }
        }
        comments.sort_by_key(|c| c.timestamp_ms);
        if let Ok(json) = serde_json::to_string(&comments) {
            let _ = self.storage.set_comments_cache(track_id, &json);
        }
        Ok(comments)
    }

    /// Загружает обложку/аватар с дисковым кэшем.
    pub async fn fetch_image_bytes(&self, url: &str) -> Result<Bytes> {
        let hash = fnv1a_64(url.as_bytes());
        let cache_file = self
            .storage
            .paths()
            .artwork_cache
            .join(format!("{hash:016x}.img"));

        let cache_file_read = cache_file.clone();
        let cached = tokio::task::spawn_blocking(move || -> Option<Vec<u8>> {
            let bytes = std::fs::read(&cache_file_read).ok()?;
            if bytes.is_empty() {
                return None;
            }
            // Quota eviction uses mtime as a portable access marker, as for thumbnails.
            if let Ok(file) = std::fs::OpenOptions::new().write(true).open(&cache_file_read) {
                let _ = file.set_modified(std::time::SystemTime::now());
            }
            Some(bytes)
        })
        .await
        .ok()
        .flatten();
        if let Some(bytes) = cached {
            return Ok(Bytes::from(bytes));
        }

        anyhow::ensure!(
            is_public_https_media_url(url),
            "Недопустимый URL изображения"
        );
        let resp = self.net.get_bytes(url, &[]).await?;
        if !resp.status.is_success() {
            return Err(anyhow!("Ошибка загрузки картинки HTTP {}", resp.status));
        }
        let _ = tokio::fs::write(&cache_file, &resp.body).await;
        Ok(resp.body)
    }

    /// Fetches related tracks for endless Auto-Radio and the "Similar" panel (ad/promo filtered).
    /// Includes unauthenticated retry and artist/search fallbacks when `/tracks/{id}/related`
    /// returns empty or fails (which happens for some popular or restricted tracks).
    pub async fn get_related_tracks(&self, track_id: u64, limit: usize) -> Result<Vec<Track>> {
        if track_id == 0 {
            return Ok(Vec::new());
        }
        let target_limit = limit.clamp(5, 30);
        let mut tracks = Vec::new();
        let mut seen = HashSet::new();
        let mut first_err: Option<anyhow::Error> = None;

        // 1. Primary endpoint (authenticated when logged in, with offset=0 & linked_partitioning=1).
        let primary_ep = format!(
            "/tracks/{track_id}/related?limit={target_limit}&offset=0&linked_partitioning=1"
        );
        match self.get_api_value(&primary_ep).await {
            Ok(val) => {
                for tr in parse_related_tracks_value(&val, track_id) {
                    if seen.insert(tr.id) {
                        tracks.push(tr);
                    }
                }
            }
            Err(err) => {
                tracing::debug!("Primary /tracks/{track_id}/related failed: {err:#}");
                first_err = Some(err);
            }
        }

        // 2. Fallback retry without auth / without linked_partitioning (some tracks return empty
        //    or 403/404 with user OAuth header or linked_partitioning=1).
        if tracks.is_empty() {
            let alt_ep = format!("/tracks/{track_id}/related?limit={target_limit}&offset=0");
            let alt_res = if self.public_api_base().is_some() {
                self.get_public_api_value(&alt_ep).await
            } else if let Ok(url) = official_api_url(&alt_ep) {
                let generation = self.session_generation();
                self.fetch_api_value(url, None, generation).await
            } else {
                Err(anyhow!("Некорректный адрес SoundCloud API"))
            };
            match alt_res {
                Ok(val) => {
                    for tr in parse_related_tracks_value(&val, track_id) {
                        if seen.insert(tr.id) {
                            tracks.push(tr);
                        }
                    }
                }
                Err(err) => {
                    tracing::debug!("Fallback /tracks/{track_id}/related failed: {err:#}");
                    if first_err.is_none() {
                        first_err = Some(err);
                    }
                }
            }
        }

        // 3. Reliable fallback: fetch seed track metadata, then pull same-artist tracks
        //    and/or search by cleaned artist/genre/tags.
        if tracks.is_empty() {
            let seed_track = match self.get_track_by_id(track_id).await {
                Ok(Some(t)) => Some(t),
                _ => self
                    .get_api_value(&format!("/tracks/{track_id}"))
                    .await
                    .ok()
                    .and_then(|v| serde_json::from_value::<Track>(v).ok()),
            };

            if let Some(seed) = seed_track {
                if seed.user.id != 0 {
                    for ep in [
                        format!("/users/{}/toptracks?limit={target_limit}", seed.user.id),
                        format!("/users/{}/tracks?limit={target_limit}", seed.user.id),
                    ] {
                        if tracks.len() >= target_limit {
                            break;
                        }
                        if let Ok(val) = self.get_api_value(&ep).await {
                            for tr in parse_related_tracks_value(&val, track_id) {
                                if seen.insert(tr.id) {
                                    tracks.push(tr);
                                    if tracks.len() >= target_limit {
                                        break;
                                    }
                                }
                            }
                        }
                    }
                }

                if tracks.len() < target_limit
                    && let Some(query) = build_related_search_query(&seed)
                    && let Ok(found) = self.search_tracks(&query, target_limit).await
                {
                    for tr in found {
                        if tr.id != 0
                            && tr.id != track_id
                            && !tr.title.trim().is_empty()
                            && seen.insert(tr.id)
                        {
                            tracks.push(tr);
                            if tracks.len() >= target_limit {
                                break;
                            }
                        }
                    }
                }
            }
        }

        if tracks.is_empty()
            && let Some(err) = first_err
        {
            return Err(err);
        }
        let blocklist = self.storage.load_blocklist();
        if !blocklist.is_empty() {
            tracks.retain(|t| !blocklist.is_track_blocked(t));
        }
        tracks.truncate(target_limit);
        Ok(tracks)
    }

    /// Resolves any SoundCloud URL (`soundcloud.com/...`, `m.soundcloud.com/...`, `on.soundcloud.com/...`)
    /// directly into a Track, Playlist, or Artist profile!
    pub async fn resolve_url(&self, raw_url: &str) -> Result<ResolvedEntity> {
        let mut target = raw_url.trim().to_string();
        if !target.starts_with("http://") && !target.starts_with("https://") {
            target = format!("https://{target}");
        }
        // Unshorten `on.soundcloud.com` mobile share links strictly by parsed host (never substring match).
        if Url::parse(&target).is_ok_and(|u| {
            u.scheme() == "https"
                && u.username().is_empty()
                && u.password().is_none()
                && u.host_str() == Some("on.soundcloud.com")
        }) && let Ok(resp) = self.net.get_bytes(&target, &[]).await
        {
            if let Some(loc) = resp.headers.get("location").and_then(|v| v.to_str().ok()) {
                target = loc.to_string();
            } else if let Ok(txt) = resp.text()
                && let Some(pos) = txt.find("https://soundcloud.com/")
            {
                let tail = &txt[pos..];
                let end = tail
                    .find(|c: char| c.is_whitespace() || c == '"' || c == '\'' || c == '<')
                    .unwrap_or(tail.len());
                target = tail[..end].to_string();
            }
        }
        let encoded: String = form_urlencoded::byte_serialize(target.as_bytes()).collect();
        let val = self
            .get_api_value(&format!("/resolve?url={encoded}"))
            .await?;
        let kind = val.get("kind").and_then(|k| k.as_str()).unwrap_or("");
        match kind {
            "track" => Ok(ResolvedEntity::Track(serde_json::from_value(val)?)),
            "playlist" | "system-playlist" => {
                let pl: Playlist = serde_json::from_value(val)?;
                if pl.id != 0 {
                    Ok(ResolvedEntity::Playlist(
                        self.get_playlist_full(pl.id).await.unwrap_or(pl),
                    ))
                } else {
                    Ok(ResolvedEntity::Playlist(pl))
                }
            }
            "user" => Ok(ResolvedEntity::User(serde_json::from_value(val)?)),
            _ => Err(anyhow!("Не удалось распознать объект по ссылке SoundCloud")),
        }
    }

    /// Создаёт новый плейлист в аккаунте SoundCloud.
    pub async fn create_playlist(
        &self,
        title: &str,
        track_ids: &[u64],
        public: bool,
    ) -> Result<Playlist> {
        let official = self.has_refresh_session();
        let tracks_field = if official {
            serde_json::json!(
                track_ids
                    .iter()
                    .map(|id| serde_json::json!({"id": id}))
                    .collect::<Vec<_>>()
            )
        } else {
            serde_json::json!(track_ids)
        };
        let clean_title = title.trim();
        let body = serde_json::json!({
            "playlist": {
                "title": clean_title,
                "sharing": if public { "public" } else { "private" },
                "tracks": tracks_field,
            }
        });
        let val = match self
            .mutate_api_json(
                MutationOp::CreatePlaylist,
                Method::POST,
                "/playlists",
                Some(body),
                official,
            )
            .await
        {
            Ok(v) => v,
            Err(err) => {
                // Never guess that an existing playlist with the same title or track count is newly created:
                // return an explicit unconfirmed status so the user can inspect playlists before retrying.
                let ambiguous_network = err.downcast_ref::<SecurityChallenge>().is_none()
                    && err.downcast_ref::<ApiStatus>().is_none();
                if ambiguous_network {
                    return Err(anyhow!(
                        "Соединение прервалось до ответа SoundCloud. Обнови список плейлистов перед повтором, чтобы избежать дубля ({err})"
                    ));
                }
                return Err(err);
            }
        };
        if official {
            parse_oauth_playlist(val)
        } else {
            serde_json::from_value(val).context("SoundCloud вернул некорректный объект плейлиста")
        }
    }

    /// Изменяет состав плейлиста на основе полного списка идентификаторов с сервера.
    pub async fn edit_playlist_track(
        &self,
        playlist_id: u64,
        track_id: u64,
        add: bool,
    ) -> Result<Playlist> {
        anyhow::ensure!(playlist_id != 0 && track_id != 0, "Некорректный ID");
        let _edit = self.playlist_edits[playlist_id as usize % self.playlist_edits.len()]
            .lock()
            .await;
        let epoch = self.session_generation();
        let official = self.has_refresh_session();
        let (endpoint, current) = if official {
            let endpoint = format!("/playlists/soundcloud:playlists:{playlist_id}");
            let mut current = self.get_oauth_value(&format!("{endpoint}?show_tracks=true")).await?;
            normalize_oauth_playlist(&mut current);
            (endpoint, current)
        } else {
            let endpoint = format!("/playlists/{playlist_id}");
            let current = self.get_api_value(&format!("{endpoint}?representation=full")).await?;
            (endpoint, current)
        };
        anyhow::ensure!(self.session_generation() == epoch, "Аккаунт изменился");
        let mut track_ids = complete_playlist_track_ids(&current, playlist_id)?;
        if add {
            if track_ids.contains(&track_id) {
                return Ok(serde_json::from_value(current)?);
            }
            track_ids.push(track_id);
        } else {
            if !track_ids.contains(&track_id) {
                return Ok(serde_json::from_value(current)?);
            }
            track_ids.retain(|&id| id != track_id);
        }
        let tracks_field = if official {
            serde_json::json!(
                track_ids
                    .iter()
                    .map(|id| serde_json::json!({"id": id}))
                    .collect::<Vec<_>>()
            )
        } else {
            serde_json::json!(track_ids)
        };
        let body = serde_json::json!({
            "playlist": {
                "tracks": tracks_field,
            }
        });
        let val = self
            .mutate_api_json(
                MutationOp::EditPlaylist,
                Method::PUT,
                &endpoint,
                Some(body),
                official,
            )
            .await?;
        if official {
            parse_oauth_playlist(val)
        } else {
            serde_json::from_value(val).context("SoundCloud вернул некорректный плейлист после изменения")
        }
    }

    /// Удаляет плейлист пользователя.
    pub async fn delete_playlist(&self, playlist_id: u64) -> Result<()> {
        anyhow::ensure!(playlist_id != 0, "Некорректный ID плейлиста");
        let official = self.has_refresh_session();
        let endpoint = if official {
            format!("/playlists/soundcloud:playlists:{playlist_id}")
        } else {
            format!("/playlists/{playlist_id}")
        };
        let _ = self
            .mutate_api_json(
                MutationOp::DeletePlaylist,
                Method::DELETE,
                &endpoint,
                None,
                official,
            )
            .await?;
        Ok(())
    }

    /// Подписаться / отписаться от артиста или друга в SoundCloud.
    pub async fn set_follow_user(
        &self,
        account: u64,
        target_user_id: u64,
        follow: bool,
    ) -> Result<()> {
        self.require_account(account)?;
        let op = if follow {
            MutationOp::FollowUser
        } else {
            MutationOp::UnfollowUser
        };
        let method = if follow { Method::PUT } else { Method::DELETE };
        let official = self.has_refresh_session();
        let endpoint = if official {
            format!("/me/followings/soundcloud:users:{target_user_id}")
        } else {
            format!("/me/followings/{target_user_id}")
        };
        let _ = self
            .mutate_api_json(op, method, &endpoint, None, official)
            .await?;
        self.require_account(account)?;
        if let Err(err) = self
            .storage
            .set_social_id(account, SocialKind::Follow, target_user_id, follow)
        {
            tracing::warn!("Failed to persist follow state in SQLite: {err:#}");
        }
        Ok(())
    }

    /// Сделать / снять репост трека.
    pub async fn set_track_repost(&self, account: u64, track_id: u64, repost: bool) -> Result<()> {
        self.require_account(account)?;
        let op = if repost {
            MutationOp::RepostTrack
        } else {
            MutationOp::UnrepostTrack
        };
        let official = self.has_refresh_session();
        if official {
            let method = if repost { Method::POST } else { Method::DELETE };
            let _ = self
                .mutate_api_json(
                    op,
                    method,
                    &format!("/reposts/tracks/{track_id}"),
                    None,
                    true,
                )
                .await?;
        } else {
            let method = if repost { Method::PUT } else { Method::DELETE };
            let _ = self
                .mutate_api_json(
                    op,
                    method,
                    &format!("/me/track_reposts/{track_id}"),
                    None,
                    false,
                )
                .await?;
        }
        self.require_account(account)?;
        if let Err(err) = self
            .storage
            .set_social_id(account, SocialKind::Repost, track_id, repost)
        {
            tracing::warn!("Failed to persist repost state in SQLite: {err:#}");
        }
        Ok(())
    }

    /// Опубликовать комментарий на звуковую волну трека (с таймкодом).
    pub async fn post_track_comment(
        &self,
        track_id: u64,
        body_text: &str,
        timestamp_ms: u64,
    ) -> Result<TrackComment> {
        let payload = serde_json::json!({
            "comment": {
                "body": body_text.trim(),
                "timestamp": timestamp_ms,
            }
        });
        let official = self.has_refresh_session();
        let val = self
            .mutate_api_json(
                MutationOp::PostComment,
                Method::POST,
                &format!("/tracks/{track_id}/comments"),
                Some(payload),
                official,
            )
            .await?;
        let _ = self.storage.invalidate_comments_cache(track_id);
        let id = val.get("id").and_then(|v| v.as_u64()).unwrap_or(0);
        let me = self.current_profile();
        Ok(TrackComment {
            id,
            body: body_text.trim().to_string(),
            timestamp_ms,
            user_name: me
                .as_ref()
                .map(|p| p.display_name().to_string())
                .unwrap_or_else(|| "You".to_string()),
            user_avatar: me.and_then(|p| p.avatar_url),
            created_at: chrono::Utc::now().to_rfc3339(),
        })
    }

    /// Загружает социальный граф пользователя: подписки, подписчики и взаимные друзья.
    pub async fn get_social_overview(&self, user_id: u64) -> Result<SocialOverview> {
        let u_ing = format!("/users/{user_id}/followings?limit=100");
        let u_ers = format!("/users/{user_id}/followers?limit=100");
        let (f_ing, f_ers) = tokio::join!(self.get_api_value(&u_ing), self.get_api_value(&u_ers));
        let parse_users = |res: Result<Value>| -> Vec<UserProfile> {
            res.ok()
                .and_then(|v| v.get("collection").and_then(|c| c.as_array()).cloned())
                .map(|arr| {
                    arr.into_iter()
                        .filter_map(|x| serde_json::from_value::<UserProfile>(x).ok())
                        .filter(|u| u.id != 0 && !u.username.is_empty())
                        .collect()
                })
                .unwrap_or_default()
        };
        let followings = parse_users(f_ing);
        let followers = parse_users(f_ers);
        let following_ids: Vec<u64> = followings.iter().map(|u| u.id).collect();
        if self.require_account(user_id).is_ok() {
            let _ = self
                .storage
                .merge_social_ids(user_id, SocialKind::Follow, &following_ids);
        }

        let follower_set: HashSet<u64> = followers.iter().map(|u| u.id).collect();
        let mutual_friends: Vec<UserProfile> = followings
            .iter()
            .filter(|u| follower_set.contains(&u.id))
            .cloned()
            .collect();

        Ok(SocialOverview {
            mutual_friends,
            followings,
            followers,
        })
    }

    /// Загружает недавние лайки, репосты и треки друга (активность друзей из SoundCloud)
    /// с типом события и датой `created_at`, отсортировано от новых к старым.
    pub async fn get_friend_activity_feed(
        &self,
        friend_id: u64,
    ) -> Result<Vec<crate::FriendActivityItem>> {
        let u_likes = format!("/users/{friend_id}/track_likes?limit=15");
        let u_stream = format!("/stream/users/{friend_id}?limit=15");
        let u_tracks = format!("/users/{friend_id}/tracks?limit=10");
        let (likes_v, stream_v, tracks_v) = tokio::join!(
            self.get_api_value(&u_likes),
            self.get_api_value(&u_stream),
            self.get_api_value(&u_tracks)
        );
        let mut out = Vec::new();
        let mut seen = HashSet::new();

        let mut push_entries = |res: Result<serde_json::Value>, default_kind: crate::FriendActivityKind| {
            let Ok(v) = res else { return };
            let Some(arr) = v.get("collection").and_then(|c| c.as_array()) else {
                return;
            };
            for entry in arr {
                let entry_type = entry
                    .get("type")
                    .and_then(|s| s.as_str())
                    .unwrap_or_default();
                let kind = if entry_type.contains("repost") {
                    crate::FriendActivityKind::Repost
                } else if entry_type == "track" {
                    crate::FriendActivityKind::Upload
                } else {
                    default_kind
                };
                let tr_val = entry.get("track").unwrap_or(entry);
                if let Ok(t) = serde_json::from_value::<Track>(tr_val.clone())
                    && t.id != 0
                    && !t.title.is_empty()
                    && seen.insert(t.id)
                {
                    let created_at = entry
                        .get("created_at")
                        .and_then(|s| s.as_str())
                        .map(str::to_string)
                        .or_else(|| t.created_at.clone());
                    out.push(crate::FriendActivityItem {
                        kind,
                        track: t,
                        created_at,
                    });
                }
            }
        };

        push_entries(stream_v, crate::FriendActivityKind::Repost);
        push_entries(likes_v, crate::FriendActivityKind::Like);
        push_entries(tracks_v, crate::FriendActivityKind::Upload);

        out.sort_by(|a, b| {
            let ta = a
                .created_at
                .as_deref()
                .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
                .map(|dt| dt.timestamp())
                .unwrap_or(0);
            let tb = b
                .created_at
                .as_deref()
                .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
                .map(|dt| dt.timestamp())
                .unwrap_or(0);
            tb.cmp(&ta)
        });
        Ok(out)
    }

    /// Загружает недавние лайки и треки друга (активность друзей).
    pub async fn get_friend_activity(&self, friend_id: u64) -> Result<Vec<Track>> {
        let items = self.get_friend_activity_feed(friend_id).await?;
        Ok(items.into_iter().map(|it| it.track).collect())
    }

    /// Seed the station with liked tracks and recent listening, then keep the mix fresh.
    pub async fn get_personal_wave(
        &self,
        seed: Option<u64>,
        seen: &HashSet<u64>,
    ) -> Result<Vec<Track>> {
        self.get_personal_wave_with_filter(seed, seen, crate::WaveFilter::default(), &HashMap::new())
            .await
    }

    /// Extracts ready-to-play tracks from SoundCloud's own personalized `/mixed-selections`
    /// (`Your Mix`, `Daily Drops`, `Liked By`, etc.) in a single lightweight request.
    async fn fetch_personal_mix_tracks(&self, max_tracks: usize) -> Vec<Track> {
        let Ok(val) = self
            .get_api_value("/mixed-selections?variant_ids=&limit=6")
            .await
        else {
            return Vec::new();
        };
        let Some(collection) = val.get("collection").and_then(|c| c.as_array()) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        for shelf_val in collection {
            if is_ad_or_promoted(shelf_val) {
                continue;
            }
            let Some(items) = shelf_val
                .get("items")
                .and_then(|i| i.get("collection"))
                .and_then(|c| c.as_array())
            else {
                continue;
            };
            for item in items {
                if is_ad_or_promoted(item) {
                    continue;
                }
                let kind = item.get("kind").and_then(|k| k.as_str()).unwrap_or("");
                if kind == "track" {
                    if let Ok(tr) = serde_json::from_value::<Track>(item.clone())
                        && tr.id != 0
                        && !tr.title.is_empty()
                        && seen.insert(tr.id)
                    {
                        out.push(tr);
                    }
                } else if (kind == "playlist" || kind == "system-playlist")
                    && let Some(tracks_arr) = item.get("tracks").and_then(|t| t.as_array())
                {
                    for tv in tracks_arr {
                        if let Ok(tr) = serde_json::from_value::<Track>(tv.clone())
                            && tr.id != 0
                            && !tr.title.is_empty()
                            && seen.insert(tr.id)
                        {
                            out.push(tr);
                        }
                    }
                }
                if out.len() >= max_tracks {
                    return out;
                }
            }
        }
        out
    }

    /// Smart "Моя волна" v2 recommendation engine:
    /// - Builds a real user `WaveTasteProfile` (artist affinity from play-completion vs early skips,
    ///   tag/genre affinity from likes/playlists, dynamic RU/CIS artist cluster graph)
    /// - Dedicated "From track" (`seed: Some`) mode stays faithful via 1st + 2nd hop graph around the seed
    /// - General wave selects mood/language-aligned seeds, mixes SoundCloud personalized mixes, and
    ///   injects library favorites in `Favorite` / `Balanced` modes
    /// - Global MMR ranking with co-occurrence boosting, quality/anti-junk filtering, phonetic artist
    ///   clustering, and skip penalties across both uploader IDs and artist clusters.
    ///
    /// Generates an infinite personal radio stream ("My Wave") from seed/likes/playlists.
    /// producer (`prod.`) overlap, tag/genre similarity, language match, cached LUFS proximity,
    /// strict anti-junk filtering, reupload deduplication, and artist diversity caps.
    pub async fn get_smart_similar_tracks(
        &self,
        seed: &Track,
        limit: usize,
    ) -> Result<Vec<Track>> {
        if seed.id == 0 {
            return Ok(Vec::new());
        }
        let target = limit.clamp(1, 20);
        let blocklist = self.storage.load_blocklist();
        let hidden: HashSet<u64> = self
            .storage
            .get_json("wave_hidden_tracks")
            .unwrap_or_default();

        let hop1_raw = self.get_related_tracks(seed.id, 24).await?;
        let hop1: Vec<Track> = hop1_raw
            .into_iter()
            .filter(|t| {
                t.id != 0
                    && t.id != seed.id
                    && !t.is_geo_blocked()
                    && !t.is_snip()
                    && !hidden.contains(&t.id)
                    && !blocklist.is_track_blocked(t)
                    && !is_wave_junk_track(t, false)
            })
            .collect();

        let mut extra_buckets: Vec<Vec<Track>> = Vec::new();
        // Pull 2nd-hop from the top 2 distinct non-same-artist neighbors for co-occurrence signal.
        let seed_artist = canonical_primary_artist(seed);
        let mut hop2_seeds = Vec::new();
        let mut seen_art = HashSet::new();
        for t in &hop1 {
            let art = canonical_primary_artist(t);
            if art != seed_artist && (art.is_empty() || seen_art.insert(art)) {
                hop2_seeds.push(t.id);
                if hop2_seeds.len() >= 2 {
                    break;
                }
            }
        }
        if !hop2_seeds.is_empty() {
            let batches = futures_util::future::join_all(
                hop2_seeds.iter().map(|&sid| self.get_related_tracks(sid, 15)),
            )
            .await;
            for b in batches.into_iter().flatten() {
                let clean: Vec<Track> = b
                    .into_iter()
                    .filter(|t| {
                        t.id != 0
                            && t.id != seed.id
                            && !t.is_geo_blocked()
                            && !t.is_snip()
                            && !hidden.contains(&t.id)
                            && !blocklist.is_track_blocked(t)
                            && !is_wave_junk_track(t, false)
                    })
                    .collect();
                if !clean.is_empty() {
                    extra_buckets.push(clean);
                }
            }
        }

        let seed_lufs = self
            .storage
            .get_track_loudness(seed.id)
            .map(|l| l.integrated_lufs);
        let loudness = |tid: u64| {
            self.storage
                .get_track_loudness(tid)
                .map(|l| l.integrated_lufs)
        };

        Ok(rank_similar_candidates(
            seed,
            &hop1,
            &extra_buckets,
            seed_lufs,
            &loudness,
            target,
        ))
    }

    /// Recommends tracks tailored to a playlist's collective vibe, mood, and the user's taste.
    ///
    /// Combines:
    /// - Multi-seed SoundCloud `/related` graph + 2nd-hop co-occurrence
    /// - CLAP+E5 playlist vibe centroids (`playlist_modes`) and 5-axis mood alignment
    /// - User's personal taste centroids from liked tracks (`user_taste_modes`)
    /// - Producer (`prod.`), genre/style tag, language consistency, duration, and LUFS proximity
    /// - Strict deduplication against existing playlist tracks, `exclude_ids`, and artist diversity caps.
    pub async fn get_playlist_recommendations(
        &self,
        playlist_tracks: &[Track],
        exclude_ids: &HashSet<u64>,
        limit: usize,
    ) -> Result<Vec<Track>> {
        let target = limit.clamp(1, 20);
        let blocklist = self.storage.load_blocklist();
        let hidden: HashSet<u64> = self
            .storage
            .get_json("wave_hidden_tracks")
            .unwrap_or_default();

        // If the playlist is empty, fall back to the user's recent history / likes as soft seeds.
        let fallback_seeds: Vec<Track>;
        let effective_playlist: &[Track] = if playlist_tracks.is_empty() {
            let mut seed_ids: Vec<u64> = self
                .storage
                .list_play_history_recent(20)
                .into_iter()
                .map(|r| r.track_id)
                .filter(|&id| id != 0)
                .collect();
            for id in self.account_social_ids(SocialKind::Like).into_iter().take(12) {
                if id != 0 && !seed_ids.contains(&id) {
                    seed_ids.push(id);
                }
                if seed_ids.len() >= 12 {
                    break;
                }
            }
            seed_ids.truncate(12);
            if seed_ids.is_empty() {
                return Ok(Vec::new());
            }
            fallback_seeds = self
                .fetch_tracks_by_ids(&seed_ids)
                .await
                .into_iter()
                .filter(|t| t.id != 0 && !blocklist.is_track_blocked(t))
                .collect();
            if fallback_seeds.is_empty() {
                return Ok(Vec::new());
            }
            &fallback_seeds
        } else {
            playlist_tracks
        };

        let mut banned_ids: HashSet<u64> = exclude_ids.clone();
        for t in playlist_tracks {
            if t.id != 0 {
                banned_ids.insert(t.id);
            }
        }
        banned_ids.extend(hidden.iter().copied());

        let seeds = pick_playlist_rec_seeds(effective_playlist, 6);
        if seeds.is_empty() {
            return Ok(Vec::new());
        }

        let clean_track = |t: &Track| -> bool {
            t.id != 0
                && !banned_ids.contains(&t.id)
                && !t.is_geo_blocked()
                && !t.is_snip()
                && !blocklist.is_track_blocked(t)
                && !is_wave_junk_track(t, false)
        };

        // Hop-1: fetch related tracks for up to 6 diverse playlist seeds in parallel.
        let hop1_raw = futures_util::future::join_all(
            seeds.iter().map(|s| self.get_related_tracks(s.id, 20)),
        )
        .await;

        let mut hop1_buckets: Vec<Vec<Track>> = Vec::with_capacity(hop1_raw.len());
        let mut hop1_flat: Vec<Track> = Vec::new();
        let mut hop1_hits: HashMap<u64, usize> = HashMap::new();
        let mut seen_hop1: HashSet<u64> = HashSet::new();
        for list in hop1_raw.into_iter().flatten() {
            let clean: Vec<Track> = list.into_iter().filter(|t| clean_track(t)).collect();
            let mut seen_b: HashSet<u64> = HashSet::new();
            for t in &clean {
                if seen_b.insert(t.id) {
                    *hop1_hits.entry(t.id).or_insert(0) += 1;
                }
                if seen_hop1.insert(t.id) {
                    hop1_flat.push(t.clone());
                }
            }
            if !clean.is_empty() {
                hop1_buckets.push(clean);
            }
        }

        if hop1_buckets.is_empty() {
            return Ok(Vec::new());
        }

        // Precompute lightweight playlist genre/tag/language signals so hop-2 seeds and
        // crowd-intel lookups prioritize vibe-aligned, cross-seed candidates over raw API order.
        let mut seed_genres: HashMap<String, usize> = HashMap::new();
        let mut seed_tags: HashSet<String> = HashSet::new();
        let mut seed_ru = 0usize;
        for t in effective_playlist {
            let g = t.genre.as_deref().unwrap_or("").trim().to_lowercase();
            if !g.is_empty() {
                *seed_genres.entry(g).or_insert(0) += 1;
            }
            seed_tags.extend(extract_track_style_tokens(t));
            if has_direct_ru_signal(t) {
                seed_ru += 1;
            }
        }
        let seed_dom_genre = seed_genres
            .into_iter()
            .max_by_key(|(_, c)| *c)
            .map(|(g, _)| g)
            .unwrap_or_default();
        let seed_ru_share = seed_ru as f32 / effective_playlist.len().max(1) as f32;
        let prelim_score = |t: &Track| -> i32 {
            let mut ps = (hop1_hits.get(&t.id).copied().unwrap_or(0) as i32) * 14;
            let tg = t.genre.as_deref().unwrap_or("").trim().to_lowercase();
            if !seed_dom_genre.is_empty() && tg == seed_dom_genre {
                ps += 8;
            }
            let shared_tags = extract_track_style_tokens(t)
                .into_iter()
                .filter(|tok| seed_tags.contains(tok))
                .count() as i32;
            ps += (shared_tags * 3).min(12);
            let t_ru = has_direct_ru_signal(t);
            if seed_ru_share >= 0.65 {
                ps += if t_ru { 8 } else { -10 };
            } else if seed_ru_share <= 0.20 {
                ps += if !t_ru { 6 } else { -8 };
            }
            ps
        };

        // Hop-2: pull co-occurrence neighbors from top 2 vibe-aligned distinct non-playlist-artist candidates.
        let pl_artists: HashSet<String> = effective_playlist
            .iter()
            .map(canonical_primary_artist)
            .filter(|a| !a.is_empty())
            .collect();
        let mut hop1_ranked_idx: Vec<(i32, usize)> = hop1_flat
            .iter()
            .enumerate()
            .map(|(idx, t)| (prelim_score(t), idx))
            .collect();
        hop1_ranked_idx.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        let mut hop2_seeds: Vec<u64> = Vec::new();
        let mut seen_h2_art: HashSet<String> = HashSet::new();
        for (_, idx) in &hop1_ranked_idx {
            let t = &hop1_flat[*idx];
            let art = canonical_primary_artist(t);
            if !pl_artists.contains(&art) && (art.is_empty() || seen_h2_art.insert(art)) {
                hop2_seeds.push(t.id);
                if hop2_seeds.len() >= 2 {
                    break;
                }
            }
        }
        let mut hop2_buckets: Vec<Vec<Track>> = Vec::new();
        if !hop2_seeds.is_empty() {
            let batches = futures_util::future::join_all(
                hop2_seeds.iter().map(|&sid| self.get_related_tracks(sid, 15)),
            )
            .await;
            for b in batches.into_iter().flatten() {
                let clean: Vec<Track> = b.into_iter().filter(|t| clean_track(t)).collect();
                if !clean.is_empty() {
                    hop2_buckets.push(clean);
                }
            }
        }

        // Gather unique playlist (sampled evenly across whole playlist) + top candidate IDs
        // up to the batch-lookup server cap (100) for CLAP+E5 vibe/mood scoring.
        let mut all_ids: Vec<u64> = Vec::with_capacity(100);
        let mut seen_ids: HashSet<u64> = HashSet::new();
        let pl_sample_cap = 28usize.min(effective_playlist.len());
        if pl_sample_cap > 0 {
            let stride = (effective_playlist.len() as f32 / pl_sample_cap as f32).max(1.0);
            for i in 0..pl_sample_cap {
                let idx = ((i as f32) * stride).floor() as usize;
                let t = &effective_playlist[idx.min(effective_playlist.len() - 1)];
                if t.id != 0 && seen_ids.insert(t.id) {
                    all_ids.push(t.id);
                }
            }
        }
        for (_, idx) in &hop1_ranked_idx {
            if all_ids.len() >= 100 {
                break;
            }
            let tid = hop1_flat[*idx].id;
            if tid != 0 && seen_ids.insert(tid) {
                all_ids.push(tid);
            }
        }
        for t in hop2_buckets.iter().flatten() {
            if all_ids.len() >= 100 {
                break;
            }
            if t.id != 0 && seen_ids.insert(t.id) {
                all_ids.push(t.id);
            }
        }

        let mut local_embs = self.storage.get_track_embeddings_batch(&all_ids);
        local_embs.retain(|_, emb| emb.qvec.len() >= 256);

        // Optional fast crowd intel fetch (bounded 2.5s so playlist view never stalls).
        if let Some(base_url) = crate::api_base_url_from_ws_url(&crate::default_jam_ws_url()) {
            let client = crate::CloudSyncClient::new(self.net.clone());
            if let Ok(Ok(fetched)) = tokio::time::timeout(
                std::time::Duration::from_millis(2500),
                client.batch_fetch_track_intel_opts(&base_url, &all_ids, true),
            )
            .await
            {
                for (&tid, intel) in &fetched {
                    if let (Some(ms), Some(qvec)) = (intel.mood_scores, intel.decode_embedding_i8())
                        && qvec.len() >= 256
                    {
                        let model = intel
                            .emb_model
                            .as_deref()
                            .unwrap_or("Xenova/clap-htsat-unfused");
                        let _ = self.storage.upsert_track_embedding(tid, model, ms, &qvec);
                        local_embs.insert(
                            tid,
                            crate::CachedTrackEmbedding {
                                model: model.to_string(),
                                mood_scores: ms,
                                qvec,
                                updated_at: chrono::Utc::now().timestamp(),
                            },
                        );
                    }
                }
            }
        }

        // Build playlist vibe centroids + average mood profile from high-dim CLAP+E5 embeddings.
        let pl_embs: Vec<&crate::CachedTrackEmbedding> = effective_playlist
            .iter()
            .filter_map(|t| local_embs.get(&t.id))
            .filter(|e| e.qvec.len() >= 256)
            .collect();
        let pl_vecs: Vec<&[i8]> = pl_embs.iter().map(|e| e.qvec.as_slice()).collect();
        let playlist_modes = build_taste_modes(&pl_vecs, 3);
        let pl_mood_list: Vec<crate::MoodScores> = pl_embs.iter().map(|e| e.mood_scores).collect();
        let playlist_mood = average_mood_scores(&pl_mood_list);

        // User's personal taste centroids from local SQLite liked tracks (zero network load).
        let liked_ids: Vec<u64> = self
            .account_social_ids(SocialKind::Like)
            .into_iter()
            .take(120)
            .collect();
        let liked_embs = if liked_ids.is_empty() {
            HashMap::new()
        } else {
            self.storage.get_track_embeddings_batch(&liked_ids)
        };
        let liked_vecs: Vec<&[i8]> = liked_embs
            .values()
            .filter(|e| e.qvec.len() >= 256)
            .map(|e| e.qvec.as_slice())
            .collect();
        let user_taste_modes = build_taste_modes(&liked_vecs, 4);

        let pl_lufs_vals: Vec<f32> = effective_playlist
            .iter()
            .filter_map(|t| self.storage.get_track_loudness(t.id).map(|l| l.integrated_lufs))
            .collect();
        let playlist_lufs = if pl_lufs_vals.is_empty() {
            None
        } else {
            Some(pl_lufs_vals.iter().sum::<f32>() / pl_lufs_vals.len() as f32)
        };
        let loudness = |tid: u64| {
            self.storage
                .get_track_loudness(tid)
                .map(|l| l.integrated_lufs)
        };

        Ok(rank_playlist_recommendations(
            effective_playlist,
            playlist_tracks,
            &hop1_buckets,
            &hop2_buckets,
            &banned_ids,
            &local_embs,
            &playlist_modes,
            playlist_mood,
            &user_taste_modes,
            playlist_lufs,
            &loudness,
            target,
        ))
    }

    pub async fn get_personal_wave_with_filter(
        &self,
        seed: Option<u64>,
        seen: &HashSet<u64>,
        filter: crate::WaveFilter,
        skip_penalties: &HashMap<u64, u32>,
    ) -> Result<Vec<Track>> {
        const TARGET_LEN: usize = 28;
        let explicit_seed = seed.filter(|&id| id != 0 && (id & 0x8000_0000_0000_0000) == 0);
        let mut excluded = seen.clone();
        let hidden: HashSet<u64> = self
            .storage
            .get_json("wave_hidden_tracks")
            .unwrap_or_default();
        excluded.extend(hidden.iter().copied());
        let skipped_clusters: HashMap<String, u32> = self
            .storage
            .get_json("wave_skipped_artist_clusters")
            .unwrap_or_default();

        let history = self.storage.list_play_history_recent(200);
        let likes = self.account_social_ids(SocialKind::Like);
        if matches!(
            filter.character,
            crate::WaveCharacter::Discovery | crate::WaveCharacter::Freshmen
        ) {
            excluded.extend(likes.iter().copied());
        }

        let blocklist = self.storage.load_blocklist();
        let my_id = self.current_profile().map(|p| p.id).unwrap_or(0);
        let session_salt = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as usize)
            .unwrap_or_else(|_| chrono::Utc::now().timestamp().unsigned_abs() as usize)
            .wrapping_mul(2_654_435_761);
        let recent_seeds: Vec<u64> = self
            .storage
            .get_json("wave_recent_seeds")
            .unwrap_or_default();
        let recent_seed_set: HashSet<u64> = recent_seeds.iter().copied().collect();
        let mut recent_sigs: Vec<String> = self
            .storage
            .get_json("wave_recent_sigs")
            .unwrap_or_default();
        let recent_sig_set: HashSet<String> = recent_sigs.iter().cloned().collect();
        let track_sig = wave_track_sig;

        // Build user taste profile from local play history first (free & instant).
        let mut profile = WaveTasteProfile::from_history(&history, skipped_clusters);

        // 1. Fetch library & personalized context in parallel.
        let playlists_fut = async {
            if explicit_seed.is_some() {
                Vec::new()
            } else {
                self.get_my_playlists(16).await.unwrap_or_default()
            }
        };
        let likes_fut = async {
            if explicit_seed.is_some() || my_id == 0 {
                Vec::new()
            } else if filter.mood != crate::WaveMood::Any {
                // When filtering by mood, scan up to 2 pages (~200 likes) so we actually find
                // mood-matching tracks already sitting inside the user's likes library.
                let mut all = Vec::new();
                if let Ok(p1) = self.get_user_likes_page(my_id, 100, None).await {
                    let next = p1.next_href;
                    all.extend(p1.items);
                    if let Some(ref cursor) = next
                        && let Ok(p2) = self.get_user_likes_page(my_id, 100, Some(cursor)).await
                    {
                        all.extend(p2.items);
                    }
                }
                all
            } else {
                self.get_user_likes(my_id, 80).await.unwrap_or_default()
            }
        };
        let mixes_fut = async {
            if explicit_seed.is_some() || filter.character == crate::WaveCharacter::Favorite {
                Vec::new()
            } else {
                self.fetch_personal_mix_tracks(30).await
            }
        };
        let (playlists, liked_tracks, mix_tracks) =
            tokio::join!(playlists_fut, likes_fut, mixes_fut);

        // Collect full-metadata library tracks for taste profiling, smart seeding, and Favorite/Balanced injection.
        let mut library_tracks: Vec<Track> = Vec::with_capacity(liked_tracks.len() + 64);
        let mut lib_seen_ids: HashSet<u64> = HashSet::new();
        for t in liked_tracks {
            if t.id != 0
                && !t.is_geo_blocked()
                && !t.is_snip()
                && !blocklist.is_track_blocked(&t)
                && lib_seen_ids.insert(t.id)
            {
                profile.ingest_liked_track(&t, 2.2);
                library_tracks.push(t);
            }
        }
        for pl in &playlists {
            for t in &pl.tracks {
                if t.id != 0
                    && !t.is_geo_blocked()
                    && !t.is_snip()
                    && !blocklist.is_track_blocked(t)
                    && lib_seen_ids.insert(t.id)
                {
                    profile.ingest_liked_track(t, 1.8);
                    library_tracks.push(t.clone());
                }
            }
        }

        let mut buckets: Vec<WaveBucket> = Vec::new();
        let mut used_seeds: Vec<u64> = Vec::new();

        if let Some(seed_id) = explicit_seed {
            // Dedicated "From Track" mode: stay tightly anchored to the chosen track via 1st + 2nd hop graph!
            used_seeds.push(seed_id);
            if let Ok(hop1_raw) = self.get_related_tracks(seed_id, 30).await {
                let hop1: Vec<Track> = hop1_raw
                    .into_iter()
                    .filter(|t| {
                        t.id != 0
                            && !t.is_geo_blocked()
                            && !t.is_snip()
                            && !blocklist.is_track_blocked(t)
                    })
                    .collect();
                for t in &hop1 {
                    profile.observe_ru_signal(t);
                }
                // Pick top 3 diverse, filter-aligned candidates from hop1 for 2nd-hop expansion.
                let mut hop2_seeds: Vec<u64> = Vec::new();
                let mut hop2_artists: HashSet<String> = HashSet::new();
                let mut hop1_ranked: Vec<(i32, &Track)> = hop1
                    .iter()
                    .filter(|t| !is_wave_junk_track(t, likes.contains(&t.id)))
                    .map(|t| {
                        let mut s = track_mood_score(t, filter.mood) * 5;
                        if track_matches_language_with_context(
                            t,
                            filter.language,
                            &profile.known_ru_artists,
                        ) {
                            s += 12;
                        }
                        s += wave_track_quality_score(t, filter.mood, likes.contains(&t.id));
                        (s, t)
                    })
                    .collect();
                hop1_ranked.sort_by_key(|a| std::cmp::Reverse(a.0));
                for (_, t) in hop1_ranked {
                    let art = canonical_primary_artist(t);
                    if !used_seeds.contains(&t.id)
                        && !hidden.contains(&t.id)
                        && (art.is_empty() || hop2_artists.insert(art))
                    {
                        hop2_seeds.push(t.id);
                        if hop2_seeds.len() >= 3 {
                            break;
                        }
                    }
                }
                if !hop1.is_empty() {
                    buckets.push(WaveBucket {
                        tracks: hop1,
                        from_library: false,
                        weight: 6,
                    });
                }
                if !hop2_seeds.is_empty() {
                    let hop2 = futures_util::future::join_all(
                        hop2_seeds.iter().map(|&sid| self.get_related_tracks(sid, 18)),
                    )
                    .await;
                    for batch in hop2.into_iter().flatten() {
                        let clean: Vec<Track> = batch
                            .into_iter()
                            .filter(|t| {
                                t.id != 0
                                    && !t.is_geo_blocked()
                                    && !t.is_snip()
                                    && !blocklist.is_track_blocked(t)
                            })
                            .collect();
                        if !clean.is_empty() {
                            buckets.push(WaveBucket {
                                tracks: clean,
                                from_library: false,
                                weight: 2,
                            });
                        }
                    }
                }
            }
        } else {
            // General Personal Wave: pick filter-aligned, diverse seeds across likes, playlists, and history.
            let mut seed_artist_seen: HashSet<String> = HashSet::new();
            let push_unique_seed =
                |id: u64,
                 artist_key: &str,
                 seeds: &mut Vec<u64>,
                 seen_art: &mut HashSet<String>| {
                    if id == 0 || (id & 0x8000_0000_0000_0000) != 0 || seeds.contains(&id) {
                        return false;
                    }
                    if !artist_key.is_empty() && !seen_art.insert(artist_key.to_string()) {
                        return false;
                    }
                    seeds.push(id);
                    true
                };

            // Rank full-metadata library tracks by how well they fit the requested mood & language
            // plus artist affinity + fresh session rotation. Skip junk/fan-edit tracks as seeds so
            // SoundCloud `/related` doesn't spiral into sped-up/bass-boost/remix clusters!
            let mut scored_lib_seeds: Vec<(i32, &Track)> = library_tracks
                .iter()
                .filter(|t| !hidden.contains(&t.id) && !is_wave_junk_track(t, false))
                .map(|t| {
                    let mut s = track_mood_score(t, filter.mood) * 6;
                    if filter.mood != crate::WaveMood::Any && s < 0 {
                        s -= 20;
                    }
                    if filter.language != crate::WaveLanguage::All {
                        if track_matches_language_with_context(
                            t,
                            filter.language,
                            &profile.known_ru_artists,
                        ) {
                            s += 18;
                        } else {
                            s -= 18;
                        }
                    }
                    let art = canonical_primary_artist(t);
                    if let Some(&aff) = profile.artist_affinity.get(&art) {
                        s += (aff * 2.0).clamp(-10.0, 12.0) as i32;
                    }
                    // Strongly rotate away from seeds used in recent wave launches so every wave
                    // pulls genuinely fresh SoundCloud `/related` branches!
                    if recent_seed_set.contains(&t.id) {
                        s -= 40;
                    }
                    // Wide freshness jitter so consecutive wave starts pick varied seeds from the top pool.
                    let mix = (t.id as usize)
                        .wrapping_mul(0x9E37_79B9)
                        .wrapping_add(session_salt)
                        ^ ((t.id as usize) >> 7);
                    let jitter = (mix % 27) as i32;
                    (s + jitter, t)
                })
                .collect();
            scored_lib_seeds.sort_by_key(|a| std::cmp::Reverse(a.0));

            // 1. Sample 5 diverse seeds across the top-25 pool (not always the exact same #1..#5!).
            let pool_len = scored_lib_seeds.len().min(25);
            if pool_len > 0 {
                let start_off = session_salt % pool_len;
                let step = if pool_len > 7 { 5 } else { 1 };
                for i in 0..pool_len {
                    if used_seeds.len() >= 5 {
                        break;
                    }
                    let (_, t) = scored_lib_seeds[(start_off + i * step) % pool_len];
                    let key = canonical_primary_artist(t);
                    push_unique_seed(t.id, &key, &mut used_seeds, &mut seed_artist_seen);
                }
            }

            // 2. Up to 2 well-listened recent tracks from history (preferring unused seeds).
            let hist_target = (used_seeds.len() + 2).min(7);
            for pass in 0..2 {
                if used_seeds.len() >= hist_target {
                    break;
                }
                for row in history.iter().take(80) {
                    if used_seeds.len() >= hist_target {
                        break;
                    }
                    if pass == 0 && recent_seed_set.contains(&row.track_id) {
                        continue;
                    }
                    if row.listened_ms >= 45_000 && !hidden.contains(&row.track_id) {
                        let key = normalize_artist_token(&row.artist);
                        if profile.skipped_artist_clusters.get(&key).copied().unwrap_or(0) == 0 {
                            push_unique_seed(row.track_id, &key, &mut used_seeds, &mut seed_artist_seen);
                        }
                    }
                }
            }

            // 3. Fallback spread across all saved like IDs if library metadata was thin.
            if used_seeds.len() < 8 {
                let mut sorted_likes: Vec<u64> = likes
                    .iter()
                    .copied()
                    .filter(|id| {
                        *id != 0
                            && (*id & 0x8000_0000_0000_0000) == 0
                            && !hidden.contains(id)
                    })
                    .collect();
                sorted_likes.sort_unstable();
                if !sorted_likes.is_empty() {
                    let step = (sorted_likes.len() / 8).max(1);
                    for i in 0..sorted_likes.len() {
                        if used_seeds.len() >= 8 {
                            break;
                        }
                        let id = sorted_likes[(session_salt + i * step) % sorted_likes.len()];
                        if !used_seeds.contains(&id) {
                            used_seeds.push(id);
                        }
                    }
                }
            }

            // Fetch related tracks for all seeds in parallel.
            let seed_batches = futures_util::future::join_all(
                used_seeds.iter().map(|&sid| self.get_related_tracks(sid, 20)),
            )
            .await;
            let mut related_artist_counts: HashMap<String, (usize, String)> = HashMap::new();
            for batch in seed_batches.into_iter().filter_map(Result::ok) {
                let clean: Vec<Track> = batch
                    .into_iter()
                    .filter(|t| {
                        t.id != 0
                            && !t.is_geo_blocked()
                            && !t.is_snip()
                            && !blocklist.is_track_blocked(t)
                    })
                    .collect();
                for t in &clean {
                    let raw_name = t.user.display_name().trim();
                    let norm = canonical_primary_artist(t);
                    if norm.len() >= 3
                        && !raw_name.is_empty()
                        && profile.skipped_artist_clusters.get(&norm).copied().unwrap_or(0) == 0
                    {
                        let entry = related_artist_counts
                            .entry(norm)
                            .or_insert_with(|| (0, raw_name.to_string()));
                        entry.0 += 1;
                    }
                }
                if !clean.is_empty() {
                    buckets.push(WaveBucket {
                        tracks: clean,
                        from_library: false,
                        weight: 0,
                    });
                }
            }

            // When a specific mood is active, actively scan catalogs & mood-targeted searches
            // for the user's favorite artists (from likes/playlists) AND top co-occurring similar
            // artists from `/related`, instead of relying only on generic hype `/related` hits!
            if filter.mood != crate::WaveMood::Any {
                let mut fav_artist_stats: HashMap<String, (i32, Option<u64>, String)> =
                    HashMap::new();
                for t in &library_tracks {
                    let norm = canonical_primary_artist(t);
                    if norm.len() < 3
                        || profile.skipped_artist_clusters.get(&norm).copied().unwrap_or(0) > 0
                    {
                        continue;
                    }
                    let raw_name = t.user.display_name().trim().to_string();
                    let is_direct_uploader = !raw_name.is_empty()
                        && !t.title.contains(" - ")
                        && !t.title.contains(" – ")
                        && !t.title.contains(" — ");
                    let entry = fav_artist_stats
                        .entry(norm)
                        .or_insert_with(|| (0, None, raw_name.clone()));
                    entry.0 += 1 + i32::from(t.user.verified) * 2 + i32::from(is_direct_uploader);
                    if entry.1.is_none() && (t.user.verified || is_direct_uploader) && t.user.id != 0
                    {
                        entry.1 = Some(t.user.id);
                        entry.2 = raw_name;
                    }
                }
                let mut ranked_fav_artists: Vec<(i32, String, Option<u64>, String)> =
                    fav_artist_stats
                        .into_iter()
                        .map(|(norm, (score, uid, name))| (score, norm, uid, name))
                        .collect();
                ranked_fav_artists.sort_by(|a, b| {
                    let ja = ((a.1.len() + session_salt) % 3) as i32;
                    let jb = ((b.1.len() + session_salt) % 3) as i32;
                    (b.0 + jb).cmp(&(a.0 + ja))
                });

                // Rotate across top favorite artists so consecutive waves stay fresh.
                let catalog_pool = ranked_fav_artists.len().min(10);
                let mut catalog_uids: Vec<u64> = Vec::new();
                let mut search_names: Vec<String> = Vec::new();
                if catalog_pool > 0 {
                    let off = session_salt % catalog_pool;
                    for i in 0..catalog_pool {
                        let (_, _, uid_opt, ref name) = ranked_fav_artists[(off + i) % catalog_pool];
                        if let Some(uid) = uid_opt
                            && catalog_uids.len() < 4
                            && !catalog_uids.contains(&uid)
                        {
                            catalog_uids.push(uid);
                        }
                        if !name.trim().is_empty()
                            && search_names.len() < 3
                            && !search_names.iter().any(|n| n.eq_ignore_ascii_case(name))
                        {
                            search_names.push(name.clone());
                        }
                    }
                }
                // Add 1–2 top co-occurring similar artists from `/related` for mood-targeted search.
                let mut sim_artists: Vec<(usize, String, String)> = related_artist_counts
                    .into_iter()
                    .filter(|(norm, _)| !ranked_fav_artists.iter().take(6).any(|(_, fn_, _, _)| fn_ == norm))
                    .map(|(norm, (cnt, name))| (cnt, norm, name))
                    .collect();
                sim_artists.sort_by_key(|a| std::cmp::Reverse(a.0));
                for (_, _, name) in sim_artists.into_iter().take(2) {
                    if search_names.len() < 4
                        && !search_names.iter().any(|n| n.eq_ignore_ascii_case(&name))
                    {
                        search_names.push(name);
                    }
                }

                let catalog_fut = futures_util::future::join_all(
                    catalog_uids.into_iter().map(|uid| async move {
                        let ep = format!("/users/{uid}/tracks?limit=25");
                        let val = self.get_public_api_value(&ep).await.ok()?;
                        let tracks: Vec<Track> = val
                            .get("collection")
                            .and_then(|c| c.as_array())
                            .into_iter()
                            .flatten()
                            .filter(|item| !is_ad_or_promoted(item))
                            .filter_map(|item| serde_json::from_value::<Track>(item.clone()).ok())
                            .filter(|t| t.id != 0 && !t.title.is_empty())
                            .collect();
                        Some(tracks)
                    }),
                );
                let mood_hint = filter.mood.search_hint(filter.language);
                let search_fut = async {
                    let Some(hint) = mood_hint else {
                        return Vec::new();
                    };
                    futures_util::future::join_all(
                        search_names
                            .into_iter()
                            .map(|name| async move {
                                let q = format!("{name} {hint}");
                                self.search_tracks(&q, 12).await.unwrap_or_default()
                            }),
                    )
                    .await
                };
                let (catalog_batches, search_batches) = tokio::join!(catalog_fut, search_fut);
                for batch in catalog_batches.into_iter().flatten() {
                    let clean: Vec<Track> = batch
                        .into_iter()
                        .filter(|t| {
                            t.id != 0
                                && !t.is_geo_blocked()
                                && !t.is_snip()
                                && !blocklist.is_track_blocked(t)
                        })
                        .collect();
                    if !clean.is_empty() {
                        buckets.push(WaveBucket {
                            tracks: clean,
                            from_library: false,
                            weight: 6,
                        });
                    }
                }
                for batch in search_batches {
                    let clean: Vec<Track> = batch
                        .into_iter()
                        .filter(|t| {
                            t.id != 0
                                && !t.is_geo_blocked()
                                && !t.is_snip()
                                && !blocklist.is_track_blocked(t)
                        })
                        .collect();
                    if !clean.is_empty() {
                        buckets.push(WaveBucket {
                            tracks: clean,
                            from_library: false,
                            weight: 8,
                        });
                    }
                }
            }

            // Dedicated "Freshmen" retrieval: crawl 2nd-hop niche/rising artists from hop1 AND run
            // time-filtered searches on SoundCloud (`last_month` / `last_year`) tailored to the user's
            // micro-genre tags, mood, and language so genuinely fresh rising artists enter the pool.
            if filter.character == crate::WaveCharacter::Freshmen {
                let mut niche_candidates: Vec<(i32, &Track)> = buckets
                    .iter()
                    .filter(|b| !b.from_library)
                    .flat_map(|b| b.tracks.iter())
                    .filter(|t| {
                        t.id != 0
                            && !used_seeds.contains(&t.id)
                            && !hidden.contains(&t.id)
                            && !likes.contains(&t.id)
                            && !is_wave_junk_track(t, false)
                            && is_freshmen_candidate_allowed(t, false)
                            && !t.user.verified
                            && t.user.followers_count < 35_000
                            && parse_track_age_days(t).is_some_and(|age| age <= 450.0)
                    })
                    .filter(|t| {
                        filter.language == crate::WaveLanguage::All
                            || track_matches_language_with_context(
                                t,
                                filter.language,
                                &profile.known_ru_artists,
                            )
                    })
                    .map(|t| {
                        let art = canonical_primary_artist(t);
                        let in_lib = profile.artist_affinity.get(&art).copied().unwrap_or(0.0) > 1.0;
                        let s = freshmen_breakout_score(t, false, in_lib, 0.0)
                            + track_mood_score(t, filter.mood) * 5;
                        (s, t)
                    })
                    .collect();
                niche_candidates.sort_by_key(|a| std::cmp::Reverse(a.0));
                let mut fresh_seeds: Vec<u64> = Vec::new();
                let mut fresh_seed_artists: HashSet<String> = HashSet::new();
                for (_, t) in niche_candidates {
                    let art = canonical_primary_artist(t);
                    if !fresh_seeds.contains(&t.id)
                        && (art.is_empty() || fresh_seed_artists.insert(art))
                    {
                        fresh_seeds.push(t.id);
                        if fresh_seeds.len() >= 4 {
                            break;
                        }
                    }
                }

                let fresh_queries = build_freshmen_search_queries(&profile, filter, session_salt);
                let niche_fut = futures_util::future::join_all(
                    fresh_seeds.iter().map(|&sid| self.get_related_tracks(sid, 20)),
                );
                let search_fut = futures_util::future::join_all(
                    fresh_queries.into_iter().map(|(time_win, q)| async move {
                        self.search_tracks_recent(&q, time_win, 25)
                            .await
                            .unwrap_or_default()
                    }),
                );
                let (niche_batches, search_batches) = tokio::join!(niche_fut, search_fut);
                for batch in niche_batches.into_iter().filter_map(Result::ok) {
                    let clean: Vec<Track> = batch
                        .into_iter()
                        .filter(|t| {
                            t.id != 0
                                && !t.is_geo_blocked()
                                && !t.is_snip()
                                && !blocklist.is_track_blocked(t)
                                && !likes.contains(&t.id)
                                && is_freshmen_candidate_allowed(t, false)
                        })
                        .collect();
                    if !clean.is_empty() {
                        buckets.push(WaveBucket {
                            tracks: clean,
                            from_library: false,
                            weight: 5,
                        });
                    }
                }
                for batch in search_batches {
                    let clean: Vec<Track> = batch
                        .into_iter()
                        .filter(|t| {
                            t.id != 0
                                && !t.is_geo_blocked()
                                && !t.is_snip()
                                && !blocklist.is_track_blocked(t)
                                && !likes.contains(&t.id)
                                && is_freshmen_candidate_allowed(t, false)
                        })
                        .collect();
                    if !clean.is_empty() {
                        buckets.push(WaveBucket {
                            tracks: clean,
                            from_library: false,
                            weight: 6,
                        });
                    }
                }

                // Hydrate stripped user stubs (missing stats or avatar) on up to 24 fresh candidates
                // so mega-stars and no-avatar burner reuploads can't slip past metadata checks.
                let mut stub_uids: Vec<u64> = Vec::new();
                for b in &buckets {
                    for t in &b.tracks {
                        let missing_stats = t.user.followers_count == 0 && t.user.track_count == 0;
                        let missing_avatar_on_popular =
                            !has_real_user_avatar(&t.user) && t.playback_count.unwrap_or(0) >= 1_000;
                        if t.user.id != 0
                            && (missing_stats || missing_avatar_on_popular)
                            && !t.user.verified
                            && !stub_uids.contains(&t.user.id)
                        {
                            stub_uids.push(t.user.id);
                            if stub_uids.len() >= 24 {
                                break;
                            }
                        }
                    }
                    if stub_uids.len() >= 24 {
                        break;
                    }
                }
                if !stub_uids.is_empty() {
                    let hydrate_fut = futures_util::future::join_all(
                        stub_uids.into_iter().map(|uid| self.fetch_user_profile_light(uid)),
                    );
                    if let Ok(profiles) =
                        tokio::time::timeout(std::time::Duration::from_secs(3), hydrate_fut).await
                    {
                        let prof_map: HashMap<u64, UserProfile> = profiles
                            .into_iter()
                            .flatten()
                            .map(|p| (p.id, p))
                            .collect();
                        if !prof_map.is_empty() {
                            for b in &mut buckets {
                                for t in &mut b.tracks {
                                    if let Some(full_u) = prof_map.get(&t.user.id) {
                                        t.user = full_u.clone();
                                    }
                                }
                                b.tracks.retain(|t| {
                                    b.from_library || is_freshmen_candidate_allowed(t, likes.contains(&t.id))
                                });
                            }
                            buckets.retain(|b| !b.tracks.is_empty());
                        }
                    }
                }
            }

            // Inject SoundCloud's personalized mixes (`Your Mix` / `Daily Drops`) as an extra graph bucket.
            let clean_mix: Vec<Track> = mix_tracks
                .into_iter()
                .filter(|t| {
                    t.id != 0
                        && !t.is_geo_blocked()
                        && !t.is_snip()
                        && !blocklist.is_track_blocked(t)
                        && (filter.character != crate::WaveCharacter::Freshmen
                            || is_freshmen_candidate_allowed(t, likes.contains(&t.id)))
                })
                .collect();
            if !clean_mix.is_empty() {
                buckets.push(WaveBucket {
                    tracks: clean_mix,
                    from_library: false,
                    weight: 4,
                });
            }

            // Inject user's own liked/playlist tracks for Favorite and Balanced modes
            // so "Любимое" actually plays favorites and "Смешанное" blends familiar + discovery!
            if matches!(
                filter.character,
                crate::WaveCharacter::Favorite | crate::WaveCharacter::Balanced
            ) && !library_tracks.is_empty()
            {
                let mut lib_bucket: Vec<Track> = library_tracks
                    .into_iter()
                    .filter(|t| !hidden.contains(&t.id) && !used_seeds.contains(&t.id))
                    .collect();
                // Rotate so every wave pulls a fresh slice of favorites.
                if !lib_bucket.is_empty() {
                    let rot = session_salt % lib_bucket.len();
                    lib_bucket.rotate_left(rot);
                    let cap = if filter.character == crate::WaveCharacter::Favorite {
                        60
                    } else {
                        16
                    };
                    lib_bucket.truncate(cap);
                    buckets.push(WaveBucket {
                        tracks: lib_bucket,
                        from_library: true,
                        weight: 0,
                    });
                }
            }

            // 2nd-hop expansion if 1st hop + mixes are thin.
            let total_candidates: usize = buckets.iter().map(|b| b.tracks.len()).sum();
            if total_candidates < TARGET_LEN * 2 {
                let mut hop2_seeds = Vec::new();
                for b in &buckets {
                    if b.from_library {
                        continue;
                    }
                    for t in b.tracks.iter().take(2) {
                        if !used_seeds.contains(&t.id)
                            && !excluded.contains(&t.id)
                            && !hop2_seeds.contains(&t.id)
                        {
                            hop2_seeds.push(t.id);
                        }
                        if hop2_seeds.len() >= 3 {
                            break;
                        }
                    }
                }
                if !hop2_seeds.is_empty() {
                    let hop2 = futures_util::future::join_all(
                        hop2_seeds.iter().map(|&sid| self.get_related_tracks(sid, 14)),
                    )
                    .await;
                    for batch in hop2.into_iter().flatten() {
                        let clean: Vec<Track> = batch
                            .into_iter()
                            .filter(|t| {
                                t.id != 0
                                    && !t.is_geo_blocked()
                                    && !t.is_snip()
                                    && !blocklist.is_track_blocked(t)
                            })
                            .collect();
                        if !clean.is_empty() {
                            buckets.push(WaveBucket {
                                tracks: clean,
                                from_library: false,
                                weight: 0,
                            });
                        }
                    }
                }
            }
        }

        // Only fall back to global trending if the user has zero personal candidates at all.
        if buckets.is_empty() {
            return self
                .get_discovery_reels(&used_seeds, &excluded, TARGET_LEN)
                .await;
        }

        // Observe dynamic RU/CIS signals across all fetched candidate buckets too.
        for b in &buckets {
            for t in &b.tracks {
                profile.observe_ru_signal(t);
            }
        }

        // Keep explicit seed excluded so it doesn't repeat right back at index 0.
        if let Some(sid) = explicit_seed {
            excluded.insert(sid);
        }

        // Load personal contextual mood feedback (`(track_id, mood) -> delta`).
        let active_mood_tag = crate::mood_storage_tag(filter.mood);
        let mood_fb_map: HashMap<u64, i32> = active_mood_tag
            .map(|tag| self.storage.load_mood_feedback_map(tag))
            .unwrap_or_default();
        for (&tid, &fb) in &mood_fb_map {
            if fb <= -2 {
                // Disliked specifically in this mood — exclude here without banning globally!
                excluded.insert(tid);
            }
        }

        // Fetch crowd audio profiles, mood votes, CLAP mood scores & INT8 embeddings in one fast call (optional).
        // Prioritize tracks with explicit mood evidence and the user's own library tracks first
        // so they never get pushed past the 100-track cap by unrelated `/related` tracks.
        let base_url_opt = crate::api_base_url_from_ws_url(&crate::default_jam_ws_url());
        let mut uniq_ids: Vec<u64> = Vec::with_capacity(120);
        let mut track_meta_for_jobs: HashMap<u64, crate::EmbeddingJobRequest> = HashMap::new();
        let mut track_mood_hint_score: HashMap<u64, i32> = HashMap::new();
        let mut seen_c = HashSet::new();
        for pass in 0..3 {
            for b in &buckets {
                for t in &b.tracks {
                    if t.id == 0 {
                        continue;
                    }
                    let m_score = if filter.mood != crate::WaveMood::Any {
                        track_mood_score(t, filter.mood)
                    } else {
                        0
                    };
                    let matches_pass = match pass {
                        0 => filter.mood != crate::WaveMood::Any && m_score > 0,
                        1 => b.from_library,
                        _ => true,
                    };
                    if !matches_pass || !seen_c.insert(t.id) {
                        continue;
                    }
                    track_mood_hint_score.insert(t.id, m_score);
                    uniq_ids.push(t.id);
                    if let Some(ref url) = t.permalink_url
                        && url.starts_with("https://soundcloud.com/")
                    {
                        track_meta_for_jobs.insert(
                            t.id,
                            crate::EmbeddingJobRequest {
                                track_id: t.id,
                                title: t.title.clone(),
                                artist: t.user.username.clone(),
                                permalink_url: url.clone(),
                            },
                        );
                    }
                    if uniq_ids.len() >= 120 {
                        break;
                    }
                }
                if uniq_ids.len() >= 120 {
                    break;
                }
            }
            if uniq_ids.len() >= 120 {
                break;
            }
        }
        let mut local_embs = self.storage.get_track_embeddings_batch(&uniq_ids);
        // Include up to 180 liked track IDs from local SQLite (zero network load!) so
        // multi-modal `taste_modes` reflects the user's real listening breadth.
        let liked_sample: Vec<u64> = likes.iter().copied().take(180).collect();
        if !liked_sample.is_empty() {
            let liked_embs = self.storage.get_track_embeddings_batch(&liked_sample);
            for (tid, emb) in liked_embs {
                local_embs.entry(tid).or_insert(emb);
            }
        }

        let crowd_intel: HashMap<u64, crate::CrowdTrackIntel> = if let Some(ref base_url) = base_url_opt {
            let client = crate::CloudSyncClient::new(self.net.clone());
            let fetched = client
                .batch_fetch_track_intel_opts(base_url, &uniq_ids, true)
                .await
                .unwrap_or_default();
            // Persist newly fetched INT8 embeddings locally (~512 bytes/track, TinyML cache!).
            // Ignore low-dim DSP heuristics (`nimbus-dsp-v2`, 64-d) so they never masquerade as CLAP+E5.
            for (&tid, intel) in &fetched {
                if let (Some(ms), Some(qvec)) = (intel.mood_scores, intel.decode_embedding_i8())
                    && qvec.len() >= 256
                {
                    let model = intel
                        .emb_model
                        .as_deref()
                        .unwrap_or("Xenova/clap-htsat-unfused");
                    let _ = self.storage.upsert_track_embedding(tid, model, ms, &qvec);
                    local_embs.insert(
                        tid,
                        crate::CachedTrackEmbedding {
                            model: model.to_string(),
                            mood_scores: ms,
                            qvec,
                            updated_at: chrono::Utc::now().timestamp(),
                        },
                    );
                }
            }
            // Drop any legacy low-dim DSP rows loaded from local SQLite so they never pass mood gates.
            local_embs.retain(|_, emb| emb.qvec.len() >= 256);
            // Enqueue up to 30 candidates missing calibrated probe (`:probe-v*`) embeddings.
            // When a specific mood is active and fewer than 8 high-dim candidates are scored yet,
            // do a bounded live wait (up to ~5s across 2 polls) so the worker scores the
            // batch BEFORE the client starts playing an unverified wrong-mood track!
            if let Some(sc_token) = self.storage.load_oauth_token() {
                let missing_jobs: Vec<crate::EmbeddingJobRequest> = uniq_ids
                    .iter()
                    .filter(|tid| {
                        !local_embs
                            .get(tid)
                            .is_some_and(|e| e.qvec.len() >= 256 && is_probe_embedding_model(&e.model))
                    })
                    .filter_map(|tid| track_meta_for_jobs.get(tid).cloned())
                    .take(30)
                    .collect();
                if !missing_jobs.is_empty() {
                    let verified_mood_count = if filter.mood != crate::WaveMood::Any {
                        let min_ok = if filter.mood == crate::WaveMood::Sad {
                            0.12
                        } else {
                            0.0
                        };
                        uniq_ids
                            .iter()
                            .filter(|tid| {
                                local_embs
                                    .get(tid)
                                    .filter(|e| e.qvec.len() >= 256)
                                    .is_some_and(|e| {
                                        effective_mood_score(e.mood_scores, filter.mood) >= min_ok
                                    })
                            })
                            .count()
                    } else {
                        usize::MAX
                    };
                    let need_live_wait =
                        filter.mood != crate::WaveMood::Any && verified_mood_count < 4;
                    if need_live_wait {
                        let _ = client
                            .request_track_embeddings(base_url, &sc_token, &missing_jobs)
                            .await;
                        let wait_ids: Vec<u64> =
                            missing_jobs.iter().map(|j| j.track_id).collect();
                        for (attempt, delay_ms) in [2_600u64, 2_600u64].into_iter().enumerate() {
                            tokio::time::sleep(std::time::Duration::from_millis(delay_ms)).await;
                            if let Ok(polled) = client
                                .batch_fetch_track_intel_opts(base_url, &wait_ids, true)
                                .await
                            {
                                let mut got_new = 0usize;
                                for (&tid, intel) in &polled {
                                    if let (Some(ms), Some(qvec)) =
                                        (intel.mood_scores, intel.decode_embedding_i8())
                                        && qvec.len() >= 256
                                    {
                                        let model = intel
                                            .emb_model
                                            .as_deref()
                                            .unwrap_or("Xenova/clap-htsat-unfused");
                                        let _ = self
                                            .storage
                                            .upsert_track_embedding(tid, model, ms, &qvec);
                                        if local_embs
                                            .insert(
                                                tid,
                                                crate::CachedTrackEmbedding {
                                                    model: model.to_string(),
                                                    mood_scores: ms,
                                                    qvec,
                                                    updated_at: chrono::Utc::now().timestamp(),
                                                },
                                            )
                                            .is_none()
                                        {
                                            got_new += 1;
                                        }
                                    }
                                }
                                let min_ok = if filter.mood == crate::WaveMood::Sad {
                                    0.12
                                } else {
                                    0.0
                                };
                                let now_verified = uniq_ids
                                    .iter()
                                    .filter(|tid| {
                                        local_embs
                                            .get(tid)
                                            .filter(|e| e.qvec.len() >= 256)
                                            .is_some_and(|e| {
                                                effective_mood_score(e.mood_scores, filter.mood)
                                                    >= min_ok
                                            })
                                    })
                                    .count();
                                if now_verified >= 4 || (attempt > 0 && got_new == 0) {
                                    break;
                                }
                            }
                        }
                    } else {
                        let bg_url = base_url.clone();
                        let bg_client = client.clone();
                        tokio::spawn(async move {
                            let _ = bg_client
                                .request_track_embeddings(&bg_url, &sc_token, &missing_jobs)
                                .await;
                        });
                    }
                }
            }
            fetched
        } else {
            HashMap::new()
        };

        // Build multi-modal `taste_modes` (up to 6 normalized centroids from liked tracks' INT8 vectors).
        let liked_vecs: Vec<&[i8]> = liked_sample
            .iter()
            .filter_map(|tid| local_embs.get(tid).map(|e| e.qvec.as_slice()))
            .collect();
        let taste_modes = build_taste_modes(&liked_vecs, 6);

        // Track IDs and primary artist clusters separately for the user's OWN library vs broader SC graph.
        // Ensures every user's wave stays anchored to *their* music before unrelated global `/by-mood` pool tracks.
        let mut library_artist_keys: HashSet<String> = HashSet::new();
        let mut user_graph_ids: HashSet<u64> = likes.iter().copied().collect();
        let mut user_artist_keys: HashSet<String> = HashSet::new();
        for row in history.iter().take(120) {
            if row.listened_ms >= 30_000 {
                let skel = translit_skeleton(&normalize_artist_token(&row.artist));
                if skel.len() >= 3 {
                    library_artist_keys.insert(skel.clone());
                    user_artist_keys.insert(skel);
                }
            }
        }
        for b in &buckets {
            for t in &b.tracks {
                if t.id != 0 {
                    user_graph_ids.insert(t.id);
                }
                let primary = canonical_primary_artist(t);
                let skel = translit_skeleton(&primary);
                if skel.len() >= 3 {
                    if b.from_library || likes.contains(&t.id) {
                        library_artist_keys.insert(skel.clone());
                    }
                    user_artist_keys.insert(skel);
                }
            }
        }

        let loudness = |track_id: u64| {
            self.storage
                .get_track_loudness(track_id)
                .map(|l| l.integrated_lufs)
                .or_else(|| {
                    crowd_intel
                        .get(&track_id)
                        .and_then(|c| c.profile.as_ref())
                        .map(|p| p.integrated_lufs)
                })
        };
        let lyrics_text = |track_id: u64| -> Option<String> {
            self.storage.load_cached_lyrics(track_id).and_then(|l| {
                if let Some(p) = l.plain.filter(|s| !s.trim().is_empty()) {
                    Some(p)
                } else if !l.synced.is_empty() {
                    Some(
                        l.synced
                            .iter()
                            .map(|ln| ln.text.as_str())
                            .collect::<Vec<_>>()
                            .join("\n"),
                    )
                } else {
                    None
                }
            })
        };

        // Remember chosen seeds (capped ring of 40) so consecutive wave starts explore new branches.
        if explicit_seed.is_none() && !used_seeds.is_empty() {
            let mut next_seeds = recent_seeds;
            for &sid in &used_seeds {
                if !next_seeds.contains(&sid) {
                    next_seeds.push(sid);
                }
            }
            if next_seeds.len() > 40 {
                let drop_n = next_seeds.len() - 40;
                next_seeds.drain(0..drop_n);
            }
            let _ = self.storage.set_json("wave_recent_seeds", &next_seeds);
        }

        // Exclude cross-account reuploads of songs already delivered recently.
        if !recent_sig_set.is_empty() {
            for b in &buckets {
                for t in &b.tracks {
                    if t.id != 0 && !likes.contains(&t.id) {
                        let sig = track_sig(t);
                        if sig.len() > 2 && recent_sig_set.contains(&sig) {
                            excluded.insert(t.id);
                        }
                    }
                }
            }
        }

        // Rank a wider pool (2x) first so CLAP mood scores & taste_modes see candidates
        // beyond the initial metadata top-25 before final selection!
        let preselect_len = if filter.mood != crate::WaveMood::Any || !taste_modes.is_empty() {
            TARGET_LEN * 2
        } else {
            TARGET_LEN
        };
        // In Freshmen mode, also strip out:
        //  1) artists already sitting in the user's own likes/history (`library_artist_keys`)
        //  2) small accounts whose title/description mentions a known verified/major artist (`known_big_artists`)
        if filter.character == crate::WaveCharacter::Freshmen {
            let mut known_big_artists: HashSet<String> = HashSet::new();
            for b in &buckets {
                for t in &b.tracks {
                    if t.user.verified || t.user.followers_count >= 25_000 {
                        let norm = normalize_artist_token(t.user.display_name());
                        if norm.len() >= 4 {
                            known_big_artists.insert(norm);
                        }
                    }
                }
            }
            for b in &mut buckets {
                if b.from_library {
                    continue;
                }
                b.tracks.retain(|t| {
                    let artist_skel = translit_skeleton(&canonical_primary_artist(t));
                    if artist_skel.len() >= 3 && library_artist_keys.contains(&artist_skel) {
                        return false;
                    }
                    if !known_big_artists.is_empty() && t.user.followers_count < 15_000 {
                        let haystack = format!(
                            "{} {}",
                            t.title.to_lowercase(),
                            t.description.as_deref().unwrap_or("").to_lowercase()
                        );
                        let self_norm = normalize_artist_token(t.user.display_name());
                        if known_big_artists.iter().any(|big| {
                            big != &self_norm
                                && big.len() >= 5
                                && contains_junk_token(&haystack, big.as_str(), true)
                        }) {
                            return false;
                        }
                    }
                    true
                });
            }
            buckets.retain(|b| !b.tracks.is_empty());
        }

        // Load previously recorded engagement baselines BEFORE recording new samples so Freshmen
        // scores real observed growth deltas across wave runs instead of comparing against itself.
        let growth_now_ts = chrono::Utc::now().timestamp();
        let growth_snapshots: HashMap<u64, crate::TrackGrowthSnapshot> =
            if filter.character == crate::WaveCharacter::Freshmen {
                let mut seen_ids = HashSet::new();
                let mut ids = Vec::new();
                let mut samples = Vec::new();
                for b in &buckets {
                    for t in &b.tracks {
                        if t.id != 0 && seen_ids.insert(t.id) {
                            ids.push(t.id);
                            if !b.from_library {
                                samples.push(crate::TrackGrowthSnapshot {
                                    track_id: t.id,
                                    user_id: t.user.id,
                                    plays: t.playback_count.unwrap_or(0),
                                    followers: t.user.followers_count,
                                    likes: t.likes_count.unwrap_or(0),
                                    captured_at: growth_now_ts,
                                });
                            }
                        }
                    }
                }
                let prev = self.storage.get_track_growth_snapshots_batch(&ids);
                if !samples.is_empty() {
                    let _ = self
                        .storage
                        .record_track_growth_snapshots_batch(&samples, growth_now_ts);
                }
                prev
            } else {
                HashMap::new()
            };

        let mut picked = rank_and_interleave_wave_with_profile(
            &buckets,
            &excluded,
            &likes,
            filter,
            skip_penalties,
            &profile,
            session_salt,
            preselect_len,
            &loudness,
            &lyrics_text,
            &growth_snapshots,
            growth_now_ts,
        );
        // Remember fallback non-negative unindexed candidates only as a last resort if
        // live batch + hop2 + server/local verified mood pool all return 0 verified tracks.
        let mut unverified_mood_fallback: Vec<Track> = Vec::new();
        // Apply CLAP zero-shot mood scores + TinyML `taste_modes` cosine similarity (primary when available!),
        // personal contextual mood feedback, crowd mood votes, and mastering-invariant waveform/DSP fallback.
        if !picked.is_empty() && (filter.mood != crate::WaveMood::Any || !taste_modes.is_empty()) {
            let mut wf_metrics: HashMap<u64, WaveformMoodMetrics> = HashMap::new();
            if filter.mood != crate::WaveMood::Any {
                // Only fetch waveforms for candidates that do NOT yet have a CLAP embedding (max 20, bounded 3s).
                let wf_targets: Vec<(u64, String)> = picked
                    .iter()
                    .take(20)
                    .filter(|t| !local_embs.contains_key(&t.id))
                    .filter_map(|t| t.waveform_url.clone().map(|u| (t.id, u)))
                    .collect();
                if !wf_targets.is_empty() {
                    let wf_fut = futures_util::future::join_all(wf_targets.into_iter().map(
                        |(tid, url)| async move {
                            let peaks = self.fetch_waveform(tid, &url, 128).await.ok()?;
                            let m = analyze_waveform_dynamics(&peaks)?;
                            Some((tid, m))
                        },
                    ));
                    if let Ok(rows) =
                        tokio::time::timeout(std::time::Duration::from_secs(3), wf_fut).await
                    {
                        for (tid, m) in rows.into_iter().flatten() {
                            wf_metrics.insert(tid, m);
                        }
                    }
                }
            }

            let mood_tag = active_mood_tag.unwrap_or("");
            let any_positive_clap = filter.mood != crate::WaveMood::Any
                && !mood_tag.is_empty()
                && picked.iter().any(|t| {
                    verified_clap_mood_score(&local_embs, &crowd_intel, t.id, filter.mood)
                        .is_some_and(|s| s >= 0.15)
                });
            picked.sort_by_cached_key(|t| {
                let mut adj = 0i32;
                let cached_emb = local_embs.get(&t.id).filter(|e| e.qvec.len() >= 256);
                // 1) Primary ML signal: calibrated CLAP+E5 mood score (-1.0..=1.0 -> -75..=+75)
                let clap_score = if filter.mood != crate::WaveMood::Any {
                    verified_clap_mood_score(&local_embs, &crowd_intel, t.id, filter.mood)
                } else {
                    None
                };
                if let Some(cs) = clap_score {
                    adj += (cs * 75.0).round() as i32;
                } else if any_positive_clap {
                    // Gently prefer verified positive CLAP tracks over unindexed mystery tracks.
                    adj -= 18;
                }
                // Preserve Freshmen breakout ranking when a mood filter triggers this re-sort.
                if filter.character == crate::WaveCharacter::Freshmen {
                    let artist_skel = translit_skeleton(&canonical_primary_artist(t));
                    let in_lib_artist =
                        artist_skel.len() >= 3 && library_artist_keys.contains(&artist_skel);
                    let aff = track_artist_clusters(t)
                        .iter()
                        .filter_map(|c| profile.artist_affinity.get(c))
                        .copied()
                        .fold(0.0f32, f32::max);
                    adj += freshmen_breakout_score_with_growth(
                        t,
                        likes.contains(&t.id),
                        in_lib_artist,
                        aff,
                        growth_snapshots.get(&t.id),
                        growth_now_ts,
                    );
                }
                // 2) TinyML multi-centroid `taste_modes` similarity in CLAP's tight cone (~0.65..0.95 -> 0..+32)
                if !taste_modes.is_empty()
                    && let Some(emb) = cached_emb
                {
                    let sim = max_taste_similarity(&emb.qvec, &taste_modes);
                    if sim > 0.65 {
                        adj += ((sim - 0.65) / 0.30 * 32.0).round().clamp(0.0, 32.0) as i32;
                    }
                }
                if filter.mood != crate::WaveMood::Any {
                    // 3) Personal contextual mood feedback & crowd mood votes
                    if let Some(&fb) = mood_fb_map.get(&t.id) {
                        adj += fb * 18;
                    }
                    if let Some(ci) = crowd_intel.get(&t.id) {
                        adj += (ci.moods.score_for(mood_tag).clamp(-10, 15)) as i32 * 2;
                    }
                    // 4) Mastering-invariant waveform dynamics fallback when no CLAP embedding yet
                    if let Some(wf) = wf_metrics.get(&t.id) {
                        match filter.mood {
                            crate::WaveMood::Calm => {
                                if wf.energy_shape < 0.44 {
                                    adj += 18;
                                } else if wf.energy_shape > 0.70 {
                                    adj -= 22;
                                }
                                if wf.quiet_ratio > 0.30 {
                                    adj += 8;
                                }
                            }
                            crate::WaveMood::Sad => {
                                if wf.energy_shape < 0.54 {
                                    adj += 12;
                                } else if wf.energy_shape > 0.76 {
                                    adj -= 18;
                                }
                                if wf.jump_density < 0.14 {
                                    adj += 6;
                                }
                            }
                            crate::WaveMood::Aggressive | crate::WaveMood::Energetic => {
                                if wf.energy_shape > 0.66 {
                                    adj += 16;
                                } else if wf.energy_shape < 0.38 {
                                    adj -= 20;
                                }
                            }
                            _ => {}
                        }
                    }
                    // 5) Local/crowd audio profile (prefer dynamics & bass share over raw mastering volume)
                    if cached_emb.is_none() {
                        let local_prof = self.storage.get_track_audio_profile(t.id);
                        let crest = local_prof.map(|p| p.crest_factor).or_else(|| {
                            crowd_intel
                                .get(&t.id)
                                .and_then(|c| c.profile.as_ref())
                                .map(|p| p.crest_factor)
                        });
                        let bass = local_prof.map(|p| p.bass_ratio).or_else(|| {
                            crowd_intel
                                .get(&t.id)
                                .and_then(|c| c.profile.as_ref())
                                .map(|p| p.bass_ratio)
                        });
                        if let Some(cf) = crest {
                            match filter.mood {
                                crate::WaveMood::Calm => {
                                    if cf > 11.5 {
                                        adj += 10;
                                    } else if cf < 7.5 {
                                        adj -= 10;
                                    }
                                }
                                crate::WaveMood::Sad if cf > 10.5 => {
                                    adj += 6;
                                }
                                _ => {}
                            }
                        }
                        if let Some(br) = bass {
                            match filter.mood {
                                crate::WaveMood::Calm if br > 0.48 => adj -= 12,
                                crate::WaveMood::Sad if br > 0.52 => adj -= 8,
                                crate::WaveMood::Aggressive if br > 0.42 => adj += 8,
                                _ => {}
                            }
                        }
                    }
                }
                -adj
            });
            // Strict mood tiering when a specific mood is active so unindexed mystery tracks
            // (e.g. `Бар 2 Лесбухи`, `Как Фрик`, `Истории` before CLAP+E5 scored them) NEVER sneak
            // into a mood wave whenever ANY verified CLAP+E5 tracks exist in the candidate pool!
            // Unindexed tracks keep getting queued in the background for next refreshes.
            if filter.mood != crate::WaveMood::Any && !mood_tag.is_empty() {
                let score_of = |t: &Track| -> Option<f32> {
                    verified_clap_mood_score(&local_embs, &crowd_intel, t.id, filter.mood)
                };
                let min_strong = if filter.mood == crate::WaveMood::Sad {
                    0.20
                } else {
                    0.05
                };
                let strong_verified: Vec<Track> = picked
                    .iter()
                    .filter(|t| score_of(t).is_some_and(|s| s >= min_strong))
                    .cloned()
                    .collect();
                let verified: Vec<Track> = picked
                    .iter()
                    .filter(|t| {
                        let min_soft = if filter.mood == crate::WaveMood::Sad {
                            0.12
                        } else {
                            0.0
                        };
                        score_of(t).is_some_and(|s| s >= min_soft)
                    })
                    .cloned()
                    .collect();
                let pre_tier_picked = picked.clone();
                if strong_verified.len() >= 3 {
                    picked = strong_verified;
                } else if !verified.is_empty() {
                    picked = verified;
                } else {
                    picked.clear();
                }
                // Populate fallback ONLY with unindexed tracks that actually show positive mood
                // evidence (metadata/lyrics/soft waveform) and NEVER hype/freestyle/anti-mood tracks!
                let _ = track_mood_hint_score;
                unverified_mood_fallback = pre_tier_picked
                    .into_iter()
                    .filter(|t| {
                        if score_of(t).is_some() {
                            // Already scored by CLAP+E5 and rejected — never sneak back in!
                            return false;
                        }
                        let lyr_score = lyrics_text(t.id)
                            .map(|txt| lyrics_mood_score(&txt, filter.mood))
                            .unwrap_or(0);
                        is_unverified_mood_candidate_safe(
                            t,
                            filter.mood,
                            lyr_score,
                            wf_metrics.get(&t.id).copied(),
                        )
                    })
                    .collect();
            }
            // Re-enforce artist cluster diversity AFTER CLAP re-sorting so one artist
            // (e.g. fan reuploads like "Kuznetsky Squad" / "Кузнецкий сквад") never floods the top!
            picked = enforce_post_sort_artist_spacing(picked, TARGET_LEN);
        }

        // If strict `seen` history starved the wave, first try a fresh 2nd-hop expansion from
        // unseen non-library tracks instead of immediately recycling old hits!
        // IMPORTANT: when a specific mood is active, refills MUST obey the same CLAP+E5 mood
        // gate so rejected/unindexed tracks never sneak back in right after strict tiering.
        let mut did_refill = false;
        let active_mood_filter = filter.mood != crate::WaveMood::Any;
        let mut hop2_intel: HashMap<u64, crate::CrowdTrackIntel> = HashMap::new();
        if picked.len() < 8 {
            let mut hop2_seeds: Vec<u64> = Vec::new();
            for b in &buckets {
                if b.from_library {
                    continue;
                }
                for t in &b.tracks {
                    if t.id != 0
                        && !used_seeds.contains(&t.id)
                        && !hidden.contains(&t.id)
                        && !is_wave_junk_track(t, likes.contains(&t.id))
                        && !hop2_seeds.contains(&t.id)
                    {
                        hop2_seeds.push(t.id);
                        if hop2_seeds.len() >= 4 {
                            break;
                        }
                    }
                }
                if hop2_seeds.len() >= 4 {
                    break;
                }
            }
            if !hop2_seeds.is_empty() {
                let extra_batches = futures_util::future::join_all(
                    hop2_seeds.iter().map(|&sid| self.get_related_tracks(sid, 18)),
                )
                .await;
                let mut added_any = false;
                let mut hop2_ids: Vec<u64> = Vec::new();
                let mut hop2_jobs: Vec<crate::EmbeddingJobRequest> = Vec::new();
                let mut hop2_seen = HashSet::new();
                for batch in extra_batches.into_iter().flatten() {
                    let clean: Vec<Track> = batch
                        .into_iter()
                        .filter(|t| {
                            t.id != 0
                                && !t.is_geo_blocked()
                                && !t.is_snip()
                                && !blocklist.is_track_blocked(t)
                                && !is_wave_junk_track(t, likes.contains(&t.id))
                        })
                        .collect();
                    if !clean.is_empty() {
                        for t in &clean {
                            if hop2_seen.insert(t.id) && !local_embs.contains_key(&t.id) {
                                hop2_ids.push(t.id);
                                if let Some(ref url) = t.permalink_url
                                    && url.starts_with("https://soundcloud.com/")
                                {
                                    hop2_jobs.push(crate::EmbeddingJobRequest {
                                        track_id: t.id,
                                        title: t.title.clone(),
                                        artist: t.user.username.clone(),
                                        permalink_url: url.clone(),
                                    });
                                }
                            }
                        }
                        buckets.push(WaveBucket {
                            tracks: clean,
                            from_library: false,
                            weight: 0,
                        });
                        added_any = true;
                    }
                }
                if added_any {
                    // Check local SQLite & server intel for newly fetched 2nd-hop tracks so we
                    // can filter them strictly by mood and queue any unindexed ones in background.
                    if active_mood_filter && !hop2_ids.is_empty() {
                        hop2_ids.truncate(60);
                        let hop2_local = self.storage.get_track_embeddings_batch(&hop2_ids);
                        for (tid, emb) in hop2_local {
                            if emb.qvec.len() >= 256 {
                                local_embs.entry(tid).or_insert(emb);
                            }
                        }
                        if let Some(ref base_url) = base_url_opt {
                            let client = crate::CloudSyncClient::new(self.net.clone());
                            if let Ok(fetched2) = client
                                .batch_fetch_track_intel_opts(base_url, &hop2_ids, true)
                                .await
                            {
                                for (tid, intel) in fetched2 {
                                    if let (Some(ms), Some(qvec)) =
                                        (intel.mood_scores, intel.decode_embedding_i8())
                                        && qvec.len() >= 256
                                    {
                                        let model = intel
                                            .emb_model
                                            .as_deref()
                                            .unwrap_or("Xenova/clap-htsat-unfused");
                                        let _ = self
                                            .storage
                                            .upsert_track_embedding(tid, model, ms, &qvec);
                                        local_embs.insert(
                                            tid,
                                            crate::CachedTrackEmbedding {
                                                model: model.to_string(),
                                                mood_scores: ms,
                                                qvec,
                                                updated_at: chrono::Utc::now().timestamp(),
                                            },
                                        );
                                    }
                                    hop2_intel.insert(tid, intel);
                                }
                            }
                            if let Some(sc_token) = self.storage.load_oauth_token() {
                                let missing_hop2: Vec<crate::EmbeddingJobRequest> = hop2_jobs
                                    .into_iter()
                                    .filter(|j| {
                                        !local_embs.get(&j.track_id).is_some_and(|e| {
                                            e.qvec.len() >= 256
                                                && is_probe_embedding_model(&e.model)
                                        })
                                    })
                                    .take(25)
                                    .collect();
                                if !missing_hop2.is_empty() {
                                    let bg_url = base_url.clone();
                                    let bg_client = client.clone();
                                    tokio::spawn(async move {
                                        let _ = bg_client
                                            .request_track_embeddings(
                                                &bg_url,
                                                &sc_token,
                                                &missing_hop2,
                                            )
                                            .await;
                                    });
                                }
                            }
                        }
                    }

                    for t in &picked {
                        excluded.insert(t.id);
                    }
                    let refill_limit = if active_mood_filter {
                        TARGET_LEN * 2
                    } else {
                        TARGET_LEN.saturating_sub(picked.len())
                    };
                    let mut extra = rank_and_interleave_wave_with_profile(
                        &buckets,
                        &excluded,
                        &likes,
                        filter,
                        skip_penalties,
                        &profile,
                        session_salt.wrapping_add(13),
                        refill_limit,
                        &loudness,
                        &lyrics_text,
                        &growth_snapshots,
                        growth_now_ts,
                    );
                    if active_mood_filter {
                        let score_of = |tid: u64| -> Option<f32> {
                            verified_clap_mood_score(&local_embs, &crowd_intel, tid, filter.mood)
                                .or_else(|| {
                                    hop2_intel
                                        .get(&tid)
                                        .filter(|c| c.emb_dim.is_some_and(|d| d >= 256))
                                        .and_then(|c| c.mood_scores)
                                        .map(|m| effective_mood_score(m, filter.mood))
                                })
                        };
                        let min_verified = if filter.mood == crate::WaveMood::Sad {
                            if !picked.is_empty() { 0.22 } else { 0.15 }
                        } else if !picked.is_empty() {
                            0.0
                        } else {
                            -0.05
                        };
                        let verified_extra: Vec<Track> = extra
                            .iter()
                            .filter(|t| score_of(t.id).is_some_and(|s| s >= min_verified))
                            .cloned()
                            .collect();
                        // Never let unindexed (`score_of == None`) tracks fill `picked` here,
                        // otherwise the verified `by-mood` pool below gets skipped completely!
                        extra = verified_extra;
                        extra.sort_by_cached_key(|t| {
                            let is_probe = local_embs
                                .get(&t.id)
                                .is_some_and(|e| is_probe_embedding_model(&e.model));
                            let probe_bonus = if is_probe { 30 } else { 0 };
                            -(score_of(t.id).unwrap_or(-0.2) * 100.0).round() as i32 - probe_bonus
                        });
                    }
                    let take_n = TARGET_LEN.saturating_sub(picked.len());
                    if !extra.is_empty() && take_n > 0 {
                        picked.extend(extra.into_iter().take(take_n));
                        did_refill = true;
                    }
                }
            }
        }

        // Only if fresh 2nd-hop still yielded < 8 tracks, relax `seen` (keeping `hidden`, explicit
        // seed, AND the strict CLAP+E5 mood gate when a mood filter is active).
        if picked.len() < 8 {
            let mut relaxed_excluded = hidden.clone();
            if let Some(sid) = explicit_seed {
                relaxed_excluded.insert(sid);
            }
            if matches!(
                filter.character,
                crate::WaveCharacter::Discovery | crate::WaveCharacter::Freshmen
            ) {
                relaxed_excluded.extend(likes.iter().copied());
            }
            for t in &picked {
                relaxed_excluded.insert(t.id);
            }
            let refill_limit = if active_mood_filter {
                TARGET_LEN * 2
            } else {
                TARGET_LEN.saturating_sub(picked.len())
            };
            let mut extra = rank_and_interleave_wave_with_profile(
                &buckets,
                &relaxed_excluded,
                &likes,
                filter,
                skip_penalties,
                &profile,
                session_salt.wrapping_add(7),
                refill_limit,
                &loudness,
                &lyrics_text,
                &growth_snapshots,
                growth_now_ts,
            );
            if active_mood_filter {
                let score_of = |tid: u64| -> Option<f32> {
                    verified_clap_mood_score(&local_embs, &crowd_intel, tid, filter.mood)
                };
                let (min_hi, min_lo) = if filter.mood == crate::WaveMood::Sad {
                    (0.22, 0.15)
                } else {
                    (0.0, -0.05)
                };
                let verified_extra: Vec<Track> = extra
                    .iter()
                    .filter(|t| score_of(t.id).is_some_and(|s| s >= min_hi))
                    .cloned()
                    .collect();
                let soft_verified: Vec<Track> = extra
                    .iter()
                    .filter(|t| score_of(t.id).is_some_and(|s| s >= min_lo))
                    .cloned()
                    .collect();
                extra = if !verified_extra.is_empty() {
                    verified_extra
                } else if !soft_verified.is_empty() {
                    soft_verified
                } else {
                    // Never dilute or block the verified `by-mood` pool with unindexed/rejected tracks!
                    Vec::new()
                };
                extra.sort_by_cached_key(|t| {
                    let is_probe = local_embs
                        .get(&t.id)
                        .is_some_and(|e| is_probe_embedding_model(&e.model));
                    let probe_bonus = if is_probe { 30 } else { 0 };
                    -(score_of(t.id).unwrap_or(-0.2) * 100.0).round() as i32 - probe_bonus
                });
            }
            let take_n = TARGET_LEN.saturating_sub(picked.len());
            if !extra.is_empty() && take_n > 0 {
                picked.extend(extra.into_iter().take(take_n));
                did_refill = true;
            }
        }

        if did_refill {
            picked = enforce_post_sort_artist_spacing(picked, TARGET_LEN);
        }

        // Verified CLAP+E5 mood pool fallback (local SQLite cache + optional remote `by-mood`):
        // Keep "My Wave" truly personal:
        // - In `Favorite` mode ("Любимое"), NEVER overwrite the user's wave with random strangers from
        //   the remote global pool — prefer their own library/graph (`unverified_mood_fallback`) or local cache.
        // - In `Balanced`/`Discovery`, only pull remote `by-mood` when the user's own graph genuinely
        //   yielded fewer than 8 verified tracks (never force global pool just for `strong_sad_count`).
        let is_favorite_mode = filter.character == crate::WaveCharacter::Favorite;
        let is_freshmen_mode = filter.character == crate::WaveCharacter::Freshmen;
        let need_local_pool = active_mood_filter && picked.len() < 12;
        let allow_remote_pool = active_mood_filter
            && !is_favorite_mode
            && !is_freshmen_mode
            && picked.len() < 8;
        let need_pool_for_empty_fav = is_favorite_mode
            && active_mood_filter
            && picked.len() < 3
            && unverified_mood_fallback.len() < 5;
        if need_local_pool || need_pool_for_empty_fav {
            let mut pool_scores: HashMap<u64, crate::MoodScores> = HashMap::new();
            let mut pool_ids: Vec<u64> = Vec::new();
            let mut already_picked: HashSet<u64> = picked.iter().map(|t| t.id).collect();
            let mut push_pool = |tid: u64, ms: crate::MoodScores| {
                if tid == 0
                    || hidden.contains(&tid)
                    || already_picked.contains(&tid)
                    || (matches!(
                        filter.character,
                        crate::WaveCharacter::Discovery | crate::WaveCharacter::Freshmen
                    ) && likes.contains(&tid))
                    || explicit_seed == Some(tid)
                {
                    return;
                }
                let eff = effective_mood_score(ms, filter.mood);
                let min_pool_eff = if filter.mood == crate::WaveMood::Sad {
                    0.18
                } else {
                    0.05
                };
                if eff < min_pool_eff {
                    return;
                }
                if pool_scores.insert(tid, ms).is_none() {
                    pool_ids.push(tid);
                }
            };

            if (allow_remote_pool || need_pool_for_empty_fav)
                && let (Some(base_url), Some(mood_tag)) = (base_url_opt.as_ref(), active_mood_tag)
            {
                let client = crate::CloudSyncClient::new(self.net.clone());
                if let Ok(items) = client.fetch_verified_mood_pool(base_url, mood_tag, 120).await {
                    for item in items {
                        if let Some(qvec) = item.decode_embedding_i8()
                            && qvec.len() >= 256
                        {
                            let model = if item.emb_model.is_empty() {
                                "Xenova/clap-htsat-unfused"
                            } else {
                                item.emb_model.as_str()
                            };
                            let _ = self
                                .storage
                                .upsert_track_embedding(item.track_id, model, item.mood_scores, &qvec);
                            local_embs.entry(item.track_id).or_insert(crate::CachedTrackEmbedding {
                                model: model.to_string(),
                                mood_scores: item.mood_scores,
                                qvec,
                                updated_at: chrono::Utc::now().timestamp(),
                            });
                            push_pool(item.track_id, item.mood_scores);
                        }
                    }
                }
            }
            for (tid, emb) in self.storage.get_local_embeddings_all(250) {
                if emb.qvec.len() < 256 {
                    continue;
                }
                // In Favorite mode, only draw from the local cache if the track belongs to the user's
                // library/graph or closely matches their artists/likes.
                if is_favorite_mode && !likes.contains(&tid) && !user_graph_ids.contains(&tid) {
                    continue;
                }
                local_embs.entry(tid).or_insert_with(|| emb.clone());
                push_pool(tid, emb.mood_scores);
            }

            if !pool_ids.is_empty() {
                // Deterministic per-session shuffle across verified pool IDs before capping hydration.
                for i in (1..pool_ids.len()).rev() {
                    let h = pool_ids[i]
                        .wrapping_mul(0x9e37_79b9_7f4a_7c15)
                        .wrapping_add(session_salt as u64);
                    let j = (h as usize) % (i + 1);
                    pool_ids.swap(i, j);
                }
                pool_ids.truncate(80);
                let mut hydrated: Vec<Track> = self
                    .fetch_tracks_by_ids(&pool_ids)
                    .await
                    .into_iter()
                    .filter(|t| {
                        t.id != 0
                            && !t.title.is_empty()
                            && !t.is_geo_blocked()
                            && !t.is_snip()
                            && !blocklist.is_track_blocked(t)
                            && !is_wave_junk_track(t, likes.contains(&t.id))
                            && (!is_freshmen_mode
                                || (is_freshmen_candidate_allowed(t, likes.contains(&t.id))
                                    && {
                                        let skel = translit_skeleton(&canonical_primary_artist(t));
                                        !(skel.len() >= 3 && library_artist_keys.contains(&skel))
                                    }))
                            && (filter.language == crate::WaveLanguage::All
                                || track_matches_language_with_context(
                                    t,
                                    filter.language,
                                    &profile.known_ru_artists,
                                ))
                    })
                    .collect();

                // Prefer unseen tracks first, then recycle seen verified tracks if still short.
                // Filter out unrelated global pool tracks far from the user's CLAP taste cone.
                let min_pool_taste_sim = if !taste_modes.is_empty() && picked.len() >= 3 {
                    0.75f32
                } else {
                    0.0f32
                };
                hydrated.sort_by_cached_key(|t| {
                    let sig = track_sig(t);
                    let is_liked = likes.contains(&t.id);
                    let is_recent = !is_liked
                        && ((sig.len() > 2 && recent_sig_set.contains(&sig))
                            || seen.contains(&t.id));
                    let eff = pool_scores
                        .get(&t.id)
                        .map(|&ms| effective_mood_score(ms, filter.mood))
                        .unwrap_or(0.0);
                    let artist_skel = translit_skeleton(&canonical_primary_artist(t));
                    let in_lib_artist =
                        artist_skel.len() >= 3 && library_artist_keys.contains(&artist_skel);
                    let in_graph = user_graph_ids.contains(&t.id);
                    let in_user_artist =
                        artist_skel.len() >= 3 && user_artist_keys.contains(&artist_skel);
                    let personal_pts = wave_final_personal_bonus(
                        t,
                        filter.character,
                        is_liked,
                        in_lib_artist,
                        in_graph,
                        in_user_artist,
                        &profile,
                    );
                    let taste_sim = if !taste_modes.is_empty() {
                        local_embs
                            .get(&t.id)
                            .map(|e| max_taste_similarity(&e.qvec, &taste_modes))
                    } else {
                        None
                    };
                    let taste_bonus = taste_sim
                        .map(|sim| ((sim - 0.72).max(0.0) / 0.23 * 40.0).round().clamp(0.0, 40.0) as i32)
                        .unwrap_or(0);
                    let off_vibe_penalty = if !in_graph
                        && !in_user_artist
                        && !is_liked
                        && taste_sim.is_some_and(|sim| sim < min_pool_taste_sim)
                    {
                        240
                    } else {
                        0
                    };
                    let qual_pts = if is_freshmen_mode {
                        let aff = track_artist_clusters(t)
                            .iter()
                            .filter_map(|c| profile.artist_affinity.get(c))
                            .copied()
                            .fold(0.0f32, f32::max);
                        freshmen_breakout_score_with_growth(
                            t,
                            is_liked,
                            in_lib_artist,
                            aff,
                            growth_snapshots.get(&t.id),
                            growth_now_ts,
                        )
                    } else {
                        wave_track_quality_score(t, filter.mood, is_liked)
                    };
                    // Keep probe tie-break modest so globally-probed hits never displace personal tracks.
                    let probe_bonus = if local_embs
                        .get(&t.id)
                        .is_some_and(|e| is_probe_embedding_model(&e.model))
                    {
                        8
                    } else {
                        0
                    };
                    let jitter = ((t.id.wrapping_mul(0xbf58_476d_1ce4_e5b9) ^ (session_salt as u64)) % 15) as i32;
                    let penalty = if is_recent { 500 } else { 0 };
                    penalty + off_vibe_penalty
                        - (eff.min(0.55) * 60.0).round() as i32
                        - personal_pts
                        - taste_bonus
                        - qual_pts
                        - probe_bonus
                        - jitter
                });

                for t in hydrated {
                    if picked.len() >= TARGET_LEN {
                        break;
                    }
                    let is_liked = likes.contains(&t.id);
                    let in_graph = user_graph_ids.contains(&t.id);
                    let artist_skel = translit_skeleton(&canonical_primary_artist(&t));
                    let in_user_artist =
                        artist_skel.len() >= 3 && user_artist_keys.contains(&artist_skel);
                    let off_taste = !is_liked
                        && !in_graph
                        && !in_user_artist
                        && min_pool_taste_sim > 0.0
                        && local_embs
                            .get(&t.id)
                            .is_some_and(|e| max_taste_similarity(&e.qvec, &taste_modes) < min_pool_taste_sim);
                    if off_taste && picked.len() >= 6 {
                        continue;
                    }
                    if already_picked.insert(t.id) {
                        picked.push(t);
                    }
                }
                // Re-sort the ENTIRE merged queue so:
                // 1) borderline mood tracks never beat verified mood tracks, AND
                // 2) every user's own likes, WaveCharacter ("Любимое"!), library artists,
                //    artist/tag affinity, SC graph & CLAP taste cone strongly outrank unrelated global tracks.
                picked.sort_by_cached_key(|t| {
                    let sig = track_sig(t);
                    let is_liked = likes.contains(&t.id);
                    let is_recent = !is_liked
                        && ((sig.len() > 2 && recent_sig_set.contains(&sig))
                            || seen.contains(&t.id));
                    let eff = verified_clap_mood_score(&local_embs, &crowd_intel, t.id, filter.mood)
                        .or_else(|| {
                            pool_scores
                                .get(&t.id)
                                .map(|&ms| effective_mood_score(ms, filter.mood))
                        })
                        .unwrap_or(0.0);
                    let mood_pts = if filter.mood == crate::WaveMood::Sad {
                        (eff.min(0.55) * 65.0).round() as i32
                    } else {
                        (eff.min(0.65) * 65.0).round() as i32
                    };
                    let artist_skel = translit_skeleton(&canonical_primary_artist(t));
                    let in_lib_artist =
                        artist_skel.len() >= 3 && library_artist_keys.contains(&artist_skel);
                    let in_graph = user_graph_ids.contains(&t.id);
                    let in_user_artist =
                        artist_skel.len() >= 3 && user_artist_keys.contains(&artist_skel);
                    let personal_pts = wave_final_personal_bonus(
                        t,
                        filter.character,
                        is_liked,
                        in_lib_artist,
                        in_graph,
                        in_user_artist,
                        &profile,
                    );
                    let taste_bonus = if !taste_modes.is_empty() {
                        local_embs
                            .get(&t.id)
                            .map(|e| {
                                let sim = max_taste_similarity(&e.qvec, &taste_modes);
                                ((sim - 0.72).max(0.0) / 0.23 * 40.0).round().clamp(0.0, 40.0) as i32
                            })
                            .unwrap_or(0)
                    } else {
                        0
                    };
                    let qual_pts = if is_freshmen_mode {
                        let aff = track_artist_clusters(t)
                            .iter()
                            .filter_map(|c| profile.artist_affinity.get(c))
                            .copied()
                            .fold(0.0f32, f32::max);
                        freshmen_breakout_score_with_growth(
                            t,
                            is_liked,
                            in_lib_artist,
                            aff,
                            growth_snapshots.get(&t.id),
                            growth_now_ts,
                        )
                    } else {
                        wave_track_quality_score(t, filter.mood, is_liked)
                    };
                    let probe_bonus = if local_embs
                        .get(&t.id)
                        .is_some_and(|e| is_probe_embedding_model(&e.model))
                    {
                        8
                    } else {
                        0
                    };
                    let jitter = ((t.id.wrapping_mul(0xbf58_476d_1ce4_e5b9) ^ (session_salt as u64)) % 15) as i32;
                    let penalty = if is_recent { 500 } else { 0 };
                    penalty - mood_pts - personal_pts - taste_bonus - qual_pts - probe_bonus - jitter
                });
                picked = enforce_post_sort_artist_spacing_cap(
                    picked,
                    TARGET_LEN,
                    if is_freshmen_mode { 1 } else { 2 },
                );
            }
        }

        // When a mood filter is active, keep unverified fallback strictly limited to tracks with
        // positive mood evidence (already filtered by `is_unverified_mood_candidate_safe` above).
        // Never dump neutral/hype unindexed tracks like `Zombieland` or `VE FREESTYLE` into `Sad`!
        if is_favorite_mode && picked.len() < 6 && !unverified_mood_fallback.is_empty() {
            let mut seen_ids: HashSet<u64> = picked.iter().map(|t| t.id).collect();
            for t in unverified_mood_fallback {
                if picked.len() >= TARGET_LEN {
                    break;
                }
                let artist_skel = translit_skeleton(&canonical_primary_artist(&t));
                let is_personal = likes.contains(&t.id)
                    || (artist_skel.len() >= 3 && library_artist_keys.contains(&artist_skel));
                if is_personal && seen_ids.insert(t.id) {
                    picked.push(t);
                }
            }
            picked = enforce_post_sort_artist_spacing(picked, TARGET_LEN);
        } else if picked.is_empty() && !unverified_mood_fallback.is_empty() {
            picked = enforce_post_sort_artist_spacing(unverified_mood_fallback, TARGET_LEN);
        }

        // Persist delivered track signatures (capped ring of 600) to suppress reuploads next time.
        if !picked.is_empty() {
            for t in &picked {
                let sig = track_sig(t);
                if sig.len() > 2 && !recent_sigs.contains(&sig) {
                    recent_sigs.push(sig);
                }
            }
            if recent_sigs.len() > 600 {
                let drop_n = recent_sigs.len() - 600;
                recent_sigs.drain(0..drop_n);
            }
            let _ = self.storage.set_json("wave_recent_sigs", &recent_sigs);
        }

        if picked.is_empty() {
            if active_mood_filter {
                // Never silently fall back to unfiltered trending tracks when a mood is explicitly requested.
                return Ok(Vec::new());
            }
            return self
                .get_discovery_reels(&used_seeds, &hidden, TARGET_LEN)
                .await;
        }
        Ok(picked)
    }

    /// Генерирует бесконечную ленту «Рилсы / Открытия» на основе любимых треков и чартов.
    pub async fn get_discovery_reels(
        &self,
        seed_track_ids: &[u64],
        exclude_ids: &HashSet<u64>,
        limit: usize,
    ) -> Result<Vec<Track>> {
        let mut out = Vec::new();
        let mut seen: HashSet<u64> = exclude_ids.clone();
        let blocklist = self.storage.load_blocklist();
        let mut rng_state: u64 = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0x9e37_79b9_7f4a_7c15)
            ^ (limit as u64).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        let mut next_rand = || -> u64 {
            rng_state ^= rng_state << 13;
            rng_state ^= rng_state >> 7;
            rng_state ^= rng_state << 17;
            rng_state
        };

        let mut seeds: Vec<u64> = seed_track_ids
            .iter()
            .copied()
            .filter(|&sid| sid != 0 && (sid & 0x8000_0000_0000_0000) == 0)
            .collect();
        for i in (1..seeds.len()).rev() {
            let j = (next_rand() as usize) % (i + 1);
            seeds.swap(i, j);
        }

        for sid in seeds.into_iter().take(6) {
            if let Ok(mut rel) = self.get_related_tracks(sid, 18).await {
                for i in (1..rel.len()).rev() {
                    let j = (next_rand() as usize) % (i + 1);
                    rel.swap(i, j);
                }
                for t in rel {
                    if !t.is_geo_blocked()
                        && !t.is_snip()
                        && !blocklist.is_track_blocked(&t)
                        && !is_wave_junk_track(&t, false)
                        && seen.insert(t.id)
                    {
                        out.push(t);
                        if out.len() >= limit {
                            return Ok(out);
                        }
                    }
                }
            }
        }

        // Top up with shuffled trending tracks if needed
        if out.len() < limit
            && let Ok(charts) = self
                .get_public_api_value(
                    "/charts?kind=trending&genre=soundcloud%3Agenres%3Aall-music&limit=100",
                )
                .await
            && let Some(arr) = charts.get("collection").and_then(|c| c.as_array())
        {
            let mut chart_tracks: Vec<Track> = arr
                .iter()
                .filter_map(|entry| {
                    let tr_val = entry.get("track").unwrap_or(entry);
                    if is_ad_or_promoted(tr_val) {
                        return None;
                    }
                    let t = serde_json::from_value::<Track>(tr_val.clone()).ok()?;
                    if t.id != 0
                        && !t.is_geo_blocked()
                        && !blocklist.is_track_blocked(&t)
                        && !is_wave_junk_track(&t, false)
                    {
                        Some(t)
                    } else {
                        None
                    }
                })
                .collect();
            for i in (1..chart_tracks.len()).rev() {
                let j = (next_rand() as usize) % (i + 1);
                chart_tracks.swap(i, j);
            }
            for t in chart_tracks {
                if seen.insert(t.id) {
                    out.push(t);
                    if out.len() >= limit {
                        break;
                    }
                }
            }
        }
        Ok(out)
    }
}

fn with_client_id(url: Url, cid: &str) -> Url {
    with_client_id_and_version(url, cid, DEFAULT_APP_VERSION)
}

fn with_client_id_and_version(url: Url, cid: &str, app_version: &str) -> Url {
    with_optional_client_id_and_version(url, Some(cid), app_version)
}

fn with_optional_client_id_and_version(
    mut url: Url,
    cid: Option<&str>,
    app_version: &str,
) -> Url {
    let mut has_version = false;
    let mut has_locale = false;
    let other: Vec<_> = url
        .query_pairs()
        .filter_map(|(key, value)| {
            has_version |= key == "app_version";
            has_locale |= key == "app_locale";
            (key != "client_id").then(|| (key.into_owned(), value.into_owned()))
        })
        .collect();
    {
        let mut query = url.query_pairs_mut();
        query.clear().extend_pairs(other);
        if let Some(c) = cid.filter(|s| !s.is_empty()) {
            query.append_pair("client_id", c);
        }
        if !has_version {
            query.append_pair("app_version", app_version);
        }
        if !has_locale {
            query.append_pair("app_locale", "en");
        }
    }
    url
}

fn normalize_oauth_playlist(playlist: &mut Value) {
    crate::oauth::normalize_resource_id(playlist, "soundcloud:playlists:");
    if let Some(user) = playlist.get_mut("user") {
        crate::oauth::normalize_resource_id(user, "soundcloud:users:");
    }
    if let Some(tracks) = playlist.get_mut("tracks").and_then(Value::as_array_mut) {
        for track in tracks {
            crate::oauth::normalize_resource_id(track, "soundcloud:tracks:");
            if let Some(user) = track.get_mut("user") {
                crate::oauth::normalize_resource_id(user, "soundcloud:users:");
            }
        }
    }
}

fn parse_oauth_playlist(mut value: Value) -> Result<Playlist> {
    normalize_oauth_playlist(&mut value);
    let playlist: Playlist = serde_json::from_value(value).context("Некорректный ответ SoundCloud о плейлисте")?;
    anyhow::ensure!(playlist.id != 0, "В ответе SoundCloud отсутствует ID плейлиста");
    Ok(playlist)
}

fn complete_playlist_track_ids(playlist: &Value, id: u64) -> Result<Vec<u64>> {
    let incomplete = || anyhow!("SoundCloud вернул неполный плейлист. Изменения не сохранены.");
    let tracks = playlist
        .get("tracks")
        .and_then(Value::as_array)
        .ok_or_else(incomplete)?;
    if playlist.get("id").and_then(Value::as_u64) != Some(id)
        || playlist.get("track_count").and_then(Value::as_u64) != Some(tracks.len() as u64)
        || playlist
            .get("next_href")
            .is_some_and(|next| !next.is_null())
    {
        return Err(incomplete());
    }
    tracks
        .iter()
        .map(|track| {
            track
                .get("id")
                .and_then(Value::as_u64)
                .filter(|id| *id != 0)
                .ok_or_else(incomplete)
        })
        .collect()
}

fn is_public_https_media_url(raw: &str) -> bool {
    let Ok(url) = Url::parse(raw.trim()) else {
        return false;
    };
    if url.scheme() != "https" || !url.username().is_empty() || url.password().is_some() {
        return false;
    }
    let Some(host) = url.host_str() else {
        return false;
    };
    let clean = host.trim_matches(['[', ']']);
    if clean.eq_ignore_ascii_case("localhost") {
        return false;
    }
    if let Ok(ip) = clean.parse::<std::net::IpAddr>() {
        return match ip {
            std::net::IpAddr::V4(v4) => {
                !(v4.is_loopback()
                    || v4.is_private()
                    || v4.is_link_local()
                    || v4.is_unspecified()
                    || v4.is_multicast())
            }
            std::net::IpAddr::V6(v6) => {
                !(v6.is_loopback()
                    || v6.is_unspecified()
                    || v6.is_multicast()
                    || (v6.segments()[0] & 0xfe00) == 0xfc00
                    || (v6.segments()[0] & 0xffc0) == 0xfe80)
            }
        };
    }
    true
}

fn fnv1a_64(data: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for &b in data {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

fn is_emoji_char(c: char) -> bool {
    matches!(
        c,
        '\u{2300}'..='\u{23FF}'
            | '\u{2600}'..='\u{27BF}'
            | '\u{2B00}'..='\u{2BFF}'
            | '\u{1F000}'..='\u{1FAFF}'
    )
}

fn contains_word_token(haystack_lower: &str, needle: &str) -> bool {
    let mut start = 0;
    while let Some(rel) = haystack_lower[start..].find(needle) {
        let idx = start + rel;
        let end = idx + needle.len();
        let left_ok = idx == 0
            || !haystack_lower[..idx]
                .chars()
                .next_back()
                .is_some_and(char::is_alphanumeric);
        let right_ok = end >= haystack_lower.len()
            || !haystack_lower[end..]
                .chars()
                .next()
                .is_some_and(char::is_alphanumeric);
        if left_ok && right_ok {
            return true;
        }
        start = end;
    }
    false
}

fn parse_related_tracks_value(val: &Value, exclude_track_id: u64) -> Vec<Track> {
    let arr_opt = val
        .get("collection")
        .and_then(|v| v.as_array())
        .or_else(|| val.as_array());
    let Some(arr) = arr_opt else {
        return Vec::new();
    };
    let mut tracks = Vec::new();
    let mut seen = HashSet::new();
    for item in arr {
        if is_ad_or_promoted(item) {
            continue;
        }
        let tr_val = item.get("track").unwrap_or(item);
        if is_ad_or_promoted(tr_val) {
            continue;
        }
        match serde_json::from_value::<Track>(tr_val.clone()) {
            Ok(tr)
                if tr.id != 0
                    && tr.id != exclude_track_id
                    && !tr.title.trim().is_empty()
                    && seen.insert(tr.id) =>
            {
                tracks.push(tr);
            }
            Ok(_) => {}
            Err(err) => {
                tracing::debug!("Skipping malformed related track item: {err}");
            }
        }
    }
    tracks
}

fn build_related_search_query(track: &Track) -> Option<String> {
    let clean_part = |raw: &str| -> String {
        raw.split_whitespace()
            .filter(|w| {
                let l = w.to_lowercase();
                !matches!(
                    l.as_str(),
                    "official" | "audio" | "leak" | "unreleased" | "slowed" | "reverb" | "sped" | "up"
                )
            })
            .collect::<Vec<_>>()
            .join(" ")
    };

    let artist = track
        .publisher_metadata
        .as_ref()
        .and_then(|pm| pm.artist.as_deref())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| track.user.display_name());
    let artist_clean = clean_part(artist);
    let genre_clean = track
        .genre
        .as_deref()
        .map(clean_part)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("none"));
    let tag_clean = track.tag_list.as_deref().and_then(|tags| {
        tags.split('"')
            .flat_map(|seg| seg.split_whitespace())
            .map(|t| t.trim_matches(|c: char| !c.is_alphanumeric() && c != '-'))
            .find(|t| t.chars().count() >= 3 && !t.eq_ignore_ascii_case("soundcloud"))
            .map(str::to_string)
    });

    let mut parts = Vec::new();
    if !artist_clean.is_empty() && !artist_clean.eq_ignore_ascii_case("SoundCloud User") {
        parts.push(artist_clean);
    } else if let Some(g) = genre_clean.clone() {
        parts.push(g);
    }
    if parts.is_empty() {
        if let Some(t) = tag_clean {
            parts.push(t);
        }
    } else if let Some(g) = genre_clean
        && !parts[0].to_lowercase().contains(&g.to_lowercase())
    {
        parts.push(g);
    }

    let q = parts.join(" ").trim().to_string();
    (!q.is_empty()).then_some(q)
}

/// Pure filter rejecting empty/junk, obvious promo/URL spam, and excessive repeated-character spam
/// from SoundCloud timed track comments.
pub fn is_spam_or_junk_comment(body: &str) -> bool {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return true;
    }

    let cleaned: String = trimmed
        .chars()
        .filter(|c| !matches!(c, '\u{200B}' | '\u{200C}' | '\u{200D}' | '\u{FEFF}'))
        .collect();
    let non_ws: Vec<char> = cleaned.chars().filter(|c| !c.is_whitespace()).collect();
    if non_ws.is_empty() {
        return true;
    }
    if non_ws.len() < 2 {
        let c = non_ws[0];
        if !c.is_alphanumeric() && !is_emoji_char(c) {
            return true;
        }
    }

    let lower = cleaned.to_lowercase();
    const SPAM_SUBSTRINGS: &[&str] = &[
        // URLs / shorteners / external platforms
        "http://",
        "https://",
        "www.",
        "soundcloud.com/",
        "on.soundcloud.com",
        "bit.ly",
        "tinyurl.com",
        "linktr.ee",
        "band.link",
        "bandlink",
        "boosty.to",
        "t.me/",
        "t.me",
        "tg.me/",
        "vk.com/",
        "vk.cc/",
        "instagram.com",
        "instagr.am",
        "tiktok.com",
        "youtube.com",
        "youtu.be",
        "spotify.com",
        "music.yandex",
        "yandex.ru/music",
        "discord.gg/",
        "discord.com/invite",
        // Russian self-promotion / Telegram spam
        "tgk:",
        "tgk ",
        "тгк:",
        "тгк ",
        "tg:",
        "тг:",
        "чек треки",
        "чек трек",
        "чек альбом",
        "чекни трек",
        "чекни мой",
        "чекни альбом",
        "чекните трек",
        "чекните мой",
        "чек профил",
        "зацени",
        "переходи в тг",
        "переходите в тг",
        "залетай в тг",
        "залетайте в тг",
        "переходи ко мне",
        "переходите ко мне",
        "мой тг",
        "наш тг",
        "в тгк",
        "мой тгк",
        "наш тгк",
        "фулл в тг",
        "слив в тг",
        "сливы в тг",
        "ссылка в тг",
        "дроп в тг",
        "тг канал",
        "tg канал",
        "тг-канал",
        "ссылка в профиле",
        "ссылка в био",
        "подписывайся на",
        "подпишись на",
        "продаю биты",
        "куплю биты",
        "бесплатные биты",
        "биты в тг",
        "дешевые биты",
        "промо в лс",
        "пиши в лс",
        // English self-promotion
        "check out my",
        "check my track",
        "check my bio",
        "check my profile",
        "check my page",
        "link in bio",
        "repost for repost",
        "follow for follow",
        "like for like",
        "sub for sub",
        "buy beats",
        "free beats",
        "dm for promo",
        "dm me for",
        "promote your",
        "stream my",
        "my new track",
        "my new single",
    ];
    if SPAM_SUBSTRINGS.iter().any(|p| lower.contains(p)) {
        return true;
    }

    const SPAM_WORD_TOKENS: &[&str] = &[
        "f4f", "l4l", "r4r", "s4s", "sub4sub", "tgk", "тгк", "в тг", "тг", "tg",
    ];
    if SPAM_WORD_TOKENS
        .iter()
        .any(|tok| contains_word_token(&lower, tok))
    {
        return true;
    }

    // Reject excessive repeated-character spam (> 12 identical consecutive chars with nothing else meaningful).
    let chars: Vec<char> = lower.chars().collect();
    let mut has_long_run = false;
    let mut outside_meaningful_distinct = HashSet::new();
    let mut outside_meaningful_count = 0usize;
    let mut i = 0;
    while i < chars.len() {
        let ch = chars[i];
        let mut j = i + 1;
        while j < chars.len() && chars[j] == ch {
            j += 1;
        }
        let run_len = j - i;
        if run_len > 12 {
            has_long_run = true;
        } else {
            for &rc in &chars[i..j] {
                if rc.is_alphanumeric() || is_emoji_char(rc) {
                    outside_meaningful_count += 1;
                    outside_meaningful_distinct.insert(rc);
                }
            }
        }
        i = j;
    }
    has_long_run && (outside_meaningful_count < 4 || outside_meaningful_distinct.len() < 3)
}

#[cfg(test)]
#[allow(clippy::items_after_test_module)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn concurrent_client_id_refresh_uses_one_request() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let tick = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "nimbus-refresh-test-{}-{tick}",
            std::process::id()
        ));
        std::fs::create_dir(&root).unwrap();
        let paths = crate::AppPaths {
            db_path: root.join("nimbus.db"),
            is_portable: true,
            artwork_cache: root.join("art"),
            waveform_cache: root.join("wave"),
            audio_cache: root.join("audio"),
            downloads_dir: root.join("downloads"),
            themes_dir: root.join("themes"),
            root: root.clone(),
        };
        let storage = Storage::open_at(paths).unwrap();
        let api = SoundCloudApi::new(NetClient::new(Default::default()), storage);
        let calls = Arc::new(AtomicUsize::new(0));
        let mut tasks = tokio::task::JoinSet::new();
        for _ in 0..20 {
            let api = api.clone();
            let calls = calls.clone();
            tasks.spawn(async move {
                api.refresh_client_id_with(None, || async {
                    calls.fetch_add(1, Ordering::SeqCst);
                    tokio::time::sleep(Duration::from_millis(30)).await;
                    Ok("fixture-client-id-123456789".to_string())
                })
                .await
                .unwrap()
            });
        }
        while let Some(task) = tasks.join_next().await {
            assert_eq!(task.unwrap(), "fixture-client-id-123456789");
        }
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        drop(api);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn authenticated_api_uses_only_official_https_origins() {
        assert_eq!(
            official_api_url("/me").unwrap().as_str(),
            "https://api-v2.soundcloud.com/me"
        );
        assert!(official_api_url("https://api.soundcloud.com:443/tracks/1").is_ok());
        for endpoint in [
            "https://relay.example/me",
            "http://api.soundcloud.com/me",
            "https://api.soundcloud.com:8443/me",
            "//relay.example/me",
        ] {
            assert!(official_api_url(endpoint).is_err());
        }
    }

    #[test]
    fn refreshed_client_id_preserves_cursor_and_deduplicates_old_values() {
        let url = official_api_url("/me?cursor=a%2Bb&client_id=old&client_id=stale&app_locale=ru")
            .unwrap();
        let url = with_client_id(url, "current");
        let params: Vec<_> = url.query_pairs().collect();
        assert_eq!(params.iter().filter(|(k, _)| k == "client_id").count(), 1);
        assert!(params.contains(&("client_id".into(), "current".into())));
        assert!(params.contains(&("cursor".into(), "a+b".into())));
        assert!(params.contains(&("app_locale".into(), "ru".into())));
    }

    #[test]
    fn playlist_edits_keep_stubs_and_refuse_missing_tracks() {
        let mut body = serde_json::json!({"id": 8, "track_count": 3, "tracks": [
            {"id": 10, "title": "first"}, {"id": 20}, {"id": 10}
        ]});
        assert_eq!(complete_playlist_track_ids(&body, 8).unwrap(), [10, 20, 10]);
        body["track_count"] = 4.into();
        assert!(complete_playlist_track_ids(&body, 8).is_err());
        assert!(complete_playlist_track_ids(&body, 7).is_err());
    }

    #[test]
    fn official_playlist_urns_keep_tracks_and_owner_ids() {
        let mut value = serde_json::json!({
            "urn": "soundcloud:playlists:42", "title": "Saved", "track_count": 2,
            "user": { "urn": "soundcloud:users:5" },
            "tracks": [{ "urn": "soundcloud:tracks:3" }, { "id": 7 }]
        });
        let playlist = parse_oauth_playlist(value.clone()).unwrap();
        assert_eq!((playlist.id, playlist.user.id), (42, 5));
        normalize_oauth_playlist(&mut value);
        assert_eq!(complete_playlist_track_ids(&value, 42).unwrap(), [3, 7]);
    }

    #[test]
    fn mutation_response_parser_distinguishes_operation_403_captcha_html_and_bad_json() {
        let make_resp = |status: http::StatusCode, ct: &str, body: &'static [u8]| {
            let mut headers = http::HeaderMap::new();
            if !ct.is_empty() {
                headers.insert("content-type", http::HeaderValue::from_str(ct).unwrap());
            }
            rc_net::HttpResponse {
                status,
                headers,
                body: Bytes::from_static(body),
            }
        };

        // Plain 403 on Like must say "лайк трека" and NOT claim CAPTCHA or playlist!
        let r_403_plain = make_resp(http::StatusCode::FORBIDDEN, "application/json", b"{\"error\":\"forbidden\"}");
        let e1 = parse_mutation_response(MutationOp::LikeTrack, &r_403_plain)
            .unwrap_err()
            .to_string();
        assert!(e1.contains("лайк трека"), "wrong op label: {e1}");
        assert!(e1.contains("без подтверждённой CAPTCHA"), "must not falsely claim CAPTCHA: {e1}");
        assert!(!e1.contains("плейлист"), "must not mention playlist for like: {e1}");

        // Confirmed CAPTCHA 403 on Like must name CAPTCHA and "лайк трека" (not playlist)
        let r_403_cap = make_resp(
            http::StatusCode::FORBIDDEN,
            "text/html",
            b"<html><script src=\"https://geo.captcha-delivery.com/c.js\"></script></html>",
        );
        let e2 = parse_mutation_response(MutationOp::LikeTrack, &r_403_cap)
            .unwrap_err()
            .to_string();
        assert!(e2.contains("лайк трека") && e2.contains("CAPTCHA"), "unexpected: {e2}");
        assert!(!e2.contains("плейлист"), "must not mention playlist: {e2}");

        let challenge = parse_mutation_response(MutationOp::LikeTrack, &r_403_cap).unwrap_err();
        assert_eq!(
            challenge.downcast_ref::<SecurityChallenge>().map(|c| c.operation),
            Some(MutationOp::LikeTrack)
        );
        let r_200_cap = make_resp(
            http::StatusCode::OK,
            "text/html",
            br#"<html><script src="https://geo.captcha-delivery.com/c.js"></script></html>"#,
        );
        assert!(parse_mutation_response(MutationOp::LikeTrack, &r_200_cap)
            .unwrap_err().downcast_ref::<SecurityChallenge>().is_some());
        assert!(parse_mutation_response(MutationOp::LikeTrack, &r_403_plain)
            .unwrap_err().downcast_ref::<SecurityChallenge>().is_none());

        // 401 and 429 on CreatePlaylist
        let e_401 = parse_mutation_response(
            MutationOp::CreatePlaylist,
            &make_resp(http::StatusCode::UNAUTHORIZED, "application/json", b"{}"),
        )
        .unwrap_err()
        .to_string();
        assert!(e_401.contains("401") && e_401.contains("создание плейлиста"));

        let e_429_err = parse_mutation_response(
            MutationOp::CreatePlaylist,
            &make_resp(http::StatusCode::TOO_MANY_REQUESTS, "application/json", b"{}"),
        )
        .unwrap_err();
        let e_429 = e_429_err.to_string();
        assert!(e_429.contains("429") && e_429.contains("создание плейлиста"));
        assert_eq!(classify_mutation_error(&e_429_err).kind, MutationErrorKind::RateLimited);

        let e_401_err = parse_mutation_response(
            MutationOp::CreatePlaylist,
            &make_resp(http::StatusCode::UNAUTHORIZED, "application/json", b"{}"),
        )
        .unwrap_err();
        let e_403_plain_err = parse_mutation_response(MutationOp::LikeTrack, &r_403_plain).unwrap_err();
        assert_eq!(classify_mutation_error(&e_401_err).kind, MutationErrorKind::Unauthorized);
        assert_eq!(classify_mutation_error(&e_403_plain_err).kind, MutationErrorKind::Forbidden);
        assert_eq!(classify_mutation_error(&challenge).kind, MutationErrorKind::Captcha);
        assert_eq!(classify_mutation_error(&anyhow!("Сетевой сбой (timeout)")).kind, MutationErrorKind::Network);

        // 200 OK with HTML must fail (no silent Value::Null false success!)
        let r_html = make_resp(http::StatusCode::OK, "text/html", b"<!DOCTYPE html><html>blocked</html>");
        assert!(parse_mutation_response(MutationOp::LikeTrack, &r_html).is_err());

        // 200 OK with malformed non-empty JSON must fail
        let r_bad_json = make_resp(http::StatusCode::OK, "application/json", b"{not-json");
        assert!(parse_mutation_response(MutationOp::LikeTrack, &r_bad_json).is_err());
        assert!(parse_mutation_response(MutationOp::CreatePlaylist, &r_bad_json).is_err());

        // 204 No Content is valid for LikeTrack, invalid for CreatePlaylist
        let r_204 = make_resp(http::StatusCode::NO_CONTENT, "", b"");
        assert!(parse_mutation_response(MutationOp::LikeTrack, &r_204).is_ok());
        assert!(parse_mutation_response(MutationOp::CreatePlaylist, &r_204).is_err());
    }

    #[tokio::test]
    async fn invalid_manual_token_fails_locally_without_network() {
        let tick = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "nimbus-token-local-test-{}-{tick}",
            std::process::id()
        ));
        std::fs::create_dir(&root).unwrap();
        let paths = crate::AppPaths {
            db_path: root.join("nimbus.db"),
            is_portable: true,
            artwork_cache: root.join("art"),
            waveform_cache: root.join("wave"),
            audio_cache: root.join("audio"),
            downloads_dir: root.join("downloads"),
            themes_dir: root.join("themes"),
            root: root.clone(),
        };
        let storage = Storage::open_at(paths).unwrap();
        // Deliberately point UpstreamProxy at a closed port so any network call would fail with proxy error
        let closed = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let dead_port = closed.local_addr().unwrap().port();
        drop(closed);
        let net = NetClient::new(rc_net::NetConfig {
            mode: rc_net::NetMode::UpstreamProxy,
            upstream_proxy: Some(format!("http://127.0.0.1:{dead_port}")),
            use_doh: false,
            use_cf_edge_pool: false,
            ..Default::default()
        });
        let api = SoundCloudApi::new(net, storage);
        let started = Instant::now();
        let err = api.login_with_token("bad token with spaces!").await.unwrap_err();
        assert!(started.elapsed() < Duration::from_secs(1), "should fail immediately without network");
        assert!(
            err.to_string().contains("не похожа на токен"),
            "expected local format error, got: {err:#}"
        );
        drop(api);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn public_api_relay_works_with_empty_client_id_cache_and_sends_no_auth() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 4096];
            let n = sock.read(&mut buf).await.unwrap();
            let req = String::from_utf8_lossy(&buf[..n]).to_ascii_lowercase();
            assert!(!req.contains("authorization:"), "public relay MUST NOT receive Authorization header");
            assert!(!req.contains("cookie:"), "public relay MUST NOT receive Cookie header");
            let body = r#"{"collection":[{"id":1,"title":"Relay OK"}]}"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            sock.write_all(resp.as_bytes()).await.unwrap();
        });

        let tick = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "nimbus-relay-empty-cid-{}-{tick}",
            std::process::id()
        ));
        std::fs::create_dir(&root).unwrap();
        let paths = crate::AppPaths {
            db_path: root.join("nimbus.db"),
            is_portable: true,
            artwork_cache: root.join("art"),
            waveform_cache: root.join("wave"),
            audio_cache: root.join("audio"),
            downloads_dir: root.join("downloads"),
            themes_dir: root.join("themes"),
            root: root.clone(),
        };
        let storage = Storage::open_at(paths).unwrap();
        let net = NetClient::new(rc_net::NetConfig {
            mode: rc_net::NetMode::Direct,
            api_relay_base: Some(format!("http://127.0.0.1:{port}")),
            use_doh: false,
            use_cf_edge_pool: false,
            ..Default::default()
        });
        let api = SoundCloudApi::new(net, storage);
        // Set a fake oauth token in memory to verify it is NEVER leaked to public relay
        *api.oauth_token.write() = Some("secret-oauth-token-123456".to_string());
        // client_id cache is empty!
        assert!(api.client_id.read().is_empty());

        let val = api.get_public_api_value("/search/tracks?q=test").await.unwrap();
        assert_eq!(val["collection"][0]["title"], "Relay OK");
        server.await.unwrap();
        drop(api);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn unlike_31st_track_cannot_be_confirmed_from_top_30_page() {
        let top_30: Vec<u64> = (1..=30).collect();
        // Track #31 is NOT on page 1 -> absence on a full 30-item page must return None (Uncertain), NEVER Some(true)!
        assert_eq!(can_confirm_like_from_first_page(&top_30, 30, 31, false), None);
        // Track #5 IS on page 1 -> still liked, definitely NOT unliked!
        assert_eq!(can_confirm_like_from_first_page(&top_30, 30, 5, false), Some(false));
        // If user has only 10 likes (< page_limit) and track #99 is absent -> safely confirmed unliked.
        let small: Vec<u64> = (1..=10).collect();
        assert_eq!(can_confirm_like_from_first_page(&small, 30, 99, false), Some(true));
        // Liking track #5: presence on page 1 confirms like succeeded.
        assert_eq!(can_confirm_like_from_first_page(&top_30, 30, 5, true), Some(true));
    }

    #[test]
    fn api_headers_include_browser_ua_origin_referer_auth_and_session_cookies() {
        let tick = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "nimbus-headers-test-{}-{tick}",
            std::process::id()
        ));
        std::fs::create_dir(&root).unwrap();
        let paths = crate::AppPaths {
            db_path: root.join("nimbus.db"),
            is_portable: true,
            artwork_cache: root.join("art"),
            waveform_cache: root.join("wave"),
            audio_cache: root.join("audio"),
            downloads_dir: root.join("downloads"),
            themes_dir: root.join("themes"),
            root: root.clone(),
        };
        let storage = Storage::open_at(paths).unwrap();
        let api = SoundCloudApi::new(NetClient::new(Default::default()), storage.clone());

        let mut resp_headers = http::HeaderMap::new();
        resp_headers.append(
            http::header::SET_COOKIE,
            "datadome=fresh_dd_999; Path=/; Secure".parse().unwrap(),
        );
        resp_headers.append(
            http::header::SET_COOKIE,
            "sc_anonymous_id=anon_42; Path=/".parse().unwrap(),
        );
        api.capture_response_cookies(&resp_headers);

        // Must persist to storage immediately
        assert_eq!(
            storage.load_session_cookies().get("datadome").map(String::as_str),
            Some("fresh_dd_999")
        );

        let headers = api.build_api_headers(Some("OAuth tok-123"), false);
        let find = |name: &str| {
            headers
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(name))
                .map(|(_, v)| v.as_str())
        };
        assert_eq!(find("User-Agent"), Some(auth::BROWSER_USER_AGENT));
        assert_eq!(find("Origin"), Some("https://soundcloud.com"));
        assert_eq!(find("Referer"), Some("https://soundcloud.com/"));
        assert_eq!(
            find("Accept"),
            Some("application/json, text/javascript, */*; q=0.01")
        );
        assert_eq!(find("Authorization"), Some("OAuth tok-123"));
        assert_eq!(find("Cookie"), Some("datadome=fresh_dd_999; sc_anonymous_id=anon_42"));

        let oauth_headers = api.build_oauth_api_headers(Some("OAuth tok-123"), true);
        let find_oauth = |name: &str| {
            oauth_headers
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(name))
                .map(|(_, v)| v.as_str())
        };
        assert_eq!(find_oauth("User-Agent"), Some(auth::APP_USER_AGENT));
        assert_eq!(find_oauth("Accept"), Some("application/json"));
        assert_eq!(find_oauth("Authorization"), Some("OAuth tok-123"));
        assert_eq!(find_oauth("Content-Type"), Some("application/json"));
        assert_eq!(find_oauth("Cookie"), None);
        assert_eq!(find_oauth("Origin"), None);
        assert_eq!(find_oauth("Referer"), None);
        assert_eq!(find_oauth("Sec-Fetch-Site"), None);

        let url = with_client_id_and_version(
            official_api_url("/users/1/track_likes/2").unwrap(),
            "cid123",
            "1748000001",
        );
        let qs: Vec<_> = url.query_pairs().collect();
        assert!(qs.contains(&("app_version".into(), "1748000001".into())));
        assert!(qs.contains(&("app_locale".into(), "en".into())));
        assert!(qs.contains(&("client_id".into(), "cid123".into())));

        drop(api);
        drop(storage);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn wave_interleave_enforces_diversity_and_round_robin() {
        let mk = |id: u64, artist: u64, genre: &str, title: &str| Track {
            id,
            title: title.into(),
            genre: Some(genre.into()),
            user: crate::UserProfile {
                id: artist,
                username: format!("artist_{artist}"),
                ..Default::default()
            },
            ..Default::default()
        };
        let b1 = vec![
            mk(1, 10, "phonk", "Fast A"),
            mk(2, 10, "phonk", "Fast B"),
            mk(3, 10, "phonk", "Fast C"),
        ];
        let b2 = vec![
            mk(4, 20, "ambient", "Calm A"),
            mk(5, 30, "edm", "Drop B"),
            mk(6, 40, "techno", "Rave C"),
        ];
        let filter = crate::WaveFilter {
            character: crate::WaveCharacter::Balanced,
            mood: crate::WaveMood::Energetic,
            language: crate::WaveLanguage::All,
        };
        let out = rank_and_interleave_wave(
            vec![b1, b2],
            &HashSet::new(),
            &HashSet::new(),
            filter,
            &HashMap::new(),
            5,
        );
        assert_eq!(out.len(), 5);
        // No consecutive tracks by artist 10!
        for w in out.windows(2) {
            assert_ne!(w[0].user.id, w[1].user.id, "adjacent duplicate artist in wave");
        }
        // Energetic mood must rank edm/techno ahead of ambient inside bucket 2.
        assert_ne!(out[1].id, 4);
    }

    #[test]
    fn wave_discovery_and_skip_penalty_work() {
        let mk = |id: u64, artist: u64| Track {
            id,
            title: format!("Track {id}"),
            user: crate::UserProfile {
                id: artist,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut likes = HashSet::new();
        likes.insert(1);
        let mut excluded = HashSet::new();
        excluded.extend(likes.iter().copied());
        let mut penalties = HashMap::new();
        penalties.insert(99, 5);
        let out = rank_and_interleave_wave(
            vec![vec![mk(1, 1), mk(2, 99), mk(3, 42)]],
            &excluded,
            &likes,
            crate::WaveFilter {
                character: crate::WaveCharacter::Discovery,
                mood: crate::WaveMood::Any,
                language: crate::WaveLanguage::All,
            },
            &penalties,
            5,
        );
        assert!(!out.iter().any(|t| t.id == 1));
        assert_eq!(out[0].id, 3);
    }

    #[test]
    fn wave_clusters_fan_uploads_by_title_artist_and_dedups_titles() {
        let mk = |id: u64, uploader_id: u64, uploader: &str, title: &str| Track {
            id,
            title: title.into(),
            user: crate::UserProfile {
                id: uploader_id,
                username: uploader.into(),
                ..Default::default()
            },
            ..Default::default()
        };
        let bucket = vec![
            mk(1, 100, "2wcasa", "Платина - Salam"),
            mk(2, 101, "leaks1", "platina - diana"),
            mk(3, 102, "leaks2", "Платина - Групи"),
            mk(4, 103, "leaks3", "Платина - Salam (slowed)"),
            mk(5, 200, "fendiglock", "Fendiglock - 100"),
            mk(6, 201, "avgust", "Август - Ветер"),
            mk(7, 202, "sheluvleaks!", "OKHA - Lil Krystalll"),
            mk(8, 203, "bleedxs", "Lil Krystall - rambo"),
            mk(9, 204, "coldxrlxr", "Лил Кристалл - Скам"),
            mk(10, 205, "other", "Other Artist - Song"),
        ];
        let out = rank_and_interleave_wave(
            vec![bucket],
            &HashSet::new(),
            &HashSet::new(),
            crate::WaveFilter::default(),
            &HashMap::new(),
            10,
        );
        let platina_count = out
            .iter()
            .filter(|t| {
                let l = t.title.to_lowercase();
                l.contains("платина") || l.contains("platina")
            })
            .count();
        assert!(platina_count <= 2, "expected <= 2 Platina tracks, got {platina_count}");
        assert!(out.iter().any(|t| t.title.contains("Fendiglock")));
        assert!(out.iter().any(|t| t.title.contains("Август")));
    }

    #[test]
    fn wave_aggressive_ranks_rage_phonk_drill_above_slowed_lofi_ambient() {
        let mk = |id: u64, artist: u64, genre: &str, tags: &str, title: &str, dur_ms: u64| Track {
            id,
            title: title.into(),
            genre: Some(genre.into()),
            tag_list: Some(tags.into()),
            duration: dur_ms,
            user: crate::UserProfile {
                id: artist,
                username: format!("artist_{artist}"),
                ..Default::default()
            },
            ..Default::default()
        };
        let bucket = vec![
            mk(1, 10, "ambient", "sleep calm", "Midnight Rain", 600_000),
            mk(2, 20, "lofi", "study chill piano", "Soft Coffee Beats", 210_000),
            mk(3, 30, "rage", "opium heavy distorted", "DESTROY IT", 145_000),
            mk(4, 40, "phonk", "hard bass", "Дрилл мясо", 130_000),
            mk(5, 50, "acoustic", "ballad sad", "Спокойный медляк", 240_000),
            mk(6, 60, "drill", "mosh banger", "RAGE MODE", 110_000),
            // Junk / fan edits MUST be filtered completely out of My Wave (never in top 3 or output).
            mk(7, 70, "rage", "bass boost", "DESTROY IT (BASS BOOSTED)", 145_000),
            mk(8, 80, "phonk", "sped up", "Дрилл мясо (sped up)", 130_000),
            mk(9, 90, "trap", "remix", "Track Name (TikTok Remix)", 150_000),
            mk(10, 100, "pop", "nightcore", "Song (1.25x)", 120_000),
            mk(11, 110, "rap", "бассбуст", "Репчик спидап", 140_000),
        ];
        assert!(track_mood_score(&bucket[2], crate::WaveMood::Aggressive) > 0);
        assert!(track_mood_score(&bucket[3], crate::WaveMood::Aggressive) > 0);
        assert!(track_mood_score(&bucket[0], crate::WaveMood::Aggressive) < 0);
        assert!(track_mood_score(&bucket[1], crate::WaveMood::Aggressive) < 0);
        assert!(track_mood_score(&bucket[4], crate::WaveMood::Aggressive) < 0);

        let filter = crate::WaveFilter {
            character: crate::WaveCharacter::Balanced,
            mood: crate::WaveMood::Aggressive,
            language: crate::WaveLanguage::All,
        };
        let out = rank_and_interleave_wave(
            vec![bucket],
            &HashSet::new(),
            &HashSet::new(),
            filter,
            &HashMap::new(),
            12,
        );
        let all_ids: Vec<u64> = out.iter().map(|t| t.id).collect();
        for junk_id in [7u64, 8, 9, 10, 11] {
            assert!(
                !all_ids.contains(&junk_id),
                "junk/edit track {junk_id} must be excluded from My Wave, got {all_ids:?}"
            );
        }
        let top_ids: Vec<u64> = out.iter().take(3).map(|t| t.id).collect();
        assert!(
            top_ids.iter().all(|id| matches!(id, 3 | 4 | 6)),
            "expected rage/phonk/drill in top 3, got {top_ids:?}"
        );
        let bottom_ids: Vec<u64> = out.iter().skip(3).map(|t| t.id).collect();
        assert!(
            bottom_ids.iter().all(|id| matches!(id, 1 | 2 | 5)),
            "expected calm/lofi/ambient in bottom 3, got {bottom_ids:?}"
        );
    }

    #[test]
    fn sad_mood_uses_cached_lyrics_and_genre_anti_keywords_without_slang_crutches() {
        let mk = |id: u64, title: &str| Track {
            id,
            title: title.into(),
            genre: Some("Hip-hop & Rap".into()),
            duration: 160_000,
            playback_count: Some(50_000),
            user: crate::UserProfile {
                id,
                username: format!("artist_{id}"),
                ..Default::default()
            },
            ..Default::default()
        };
        let sad_lyr_track = mk(1, "Ради");
        let party_track = mk(2, "Club Party");
        let slow_motion = mk(3, "SLOW MOTION");
        let wrapped = vec![WaveBucket {
            tracks: vec![party_track, slow_motion, sad_lyr_track],
            from_library: false,
            weight: 0,
        }];
        let mut likes = HashSet::new();
        likes.insert(2);
        let lyrics_fn = |id: u64| match id {
            1 => Some("Так грустно и пусто в этой темноте, грустил о тебе".to_string()),
            2 => Some("party rave summer disco dance".to_string()),
            _ => None,
        };
        let out = rank_and_interleave_wave_with_profile(
            &wrapped,
            &HashSet::new(),
            &likes,
            crate::WaveFilter {
                character: crate::WaveCharacter::Favorite,
                mood: crate::WaveMood::Sad,
                language: crate::WaveLanguage::All,
            },
            &HashMap::new(),
            &WaveTasteProfile::default(),
            0,
            5,
            &|_| None,
            &lyrics_fn,
            &HashMap::new(),
            0,
        );
        assert_eq!(out[0].id, 1, "track with sad lyrics must rank #1 in Sad mood");
        assert_eq!(out.last().map(|t| t.id), Some(2), "genre-opposite party track must sink");
        // Slang words like "деньги"/"сироп" must NOT trigger a hardcoded penalty in Sad mood!
        assert_eq!(track_mood_score(&mk(4, "Заны и сироп"), crate::WaveMood::Sad), 0);
        assert_eq!(track_mood_score(&mk(5, "Деньги"), crate::WaveMood::Sad), 0);
    }

    #[test]
    fn taste_modes_clusters_orthogonal_genres_separately() {
        let mut sad_mode = vec![0i8; 64];
        for v in sad_mode.iter_mut().take(32) {
            *v = 100;
        }
        let mut rage_mode = vec![0i8; 64];
        for v in rage_mode.iter_mut().skip(32) {
            *v = 100;
        }
        let modes = build_taste_modes(&[&sad_mode, &rage_mode], 4);
        assert_eq!(modes.len(), 2, "orthogonal genres must form 2 distinct taste modes");
        assert!(max_taste_similarity(&sad_mode, &modes) > 0.99);
        assert!(max_taste_similarity(&rage_mode, &modes) > 0.99);
        let mut mixed = vec![0i8; 64];
        mixed[0] = 127;
        assert!(max_taste_similarity(&mixed, &modes) < 0.25);
    }

    #[test]
    fn post_sort_spacing_collapses_latin_and_cyrillic_fan_reuploads() {
        let mk = |id: u64, uploader: &str, title: &str| Track {
            id,
            title: title.into(),
            user: crate::UserProfile {
                id,
                username: uploader.into(),
                ..Default::default()
            },
            ..Default::default()
        };
        let input = vec![
            mk(1, "Helsor", "Kuznetsky Squad - Клубника"),
            mk(2, "Влад Остапов", "Кузнецкий сквад - Первый"),
            mk(3, "Vlone", "Kuznetsky Squad - Леденец"),
            mk(4, "безымянный проект.", "Днями и ночами"),
            mk(5, "тёмный принц", "ты че обиделась"),
        ];
        // Note: `q` maps to `k`; ensure at least two Latin Kuznetsky reuploads don't sit adjacent.
        let out = enforce_post_sort_artist_spacing(input, 5);
        assert_eq!(out[0].id, 1);
        assert_ne!(out[1].id, 3, "same Latin artist must not sit back-to-back");
        assert_eq!(out.len(), 5);
    }

    #[test]
    fn contrastive_mood_separates_sad_from_chill_vibey_tracks() {
        let chill_blunt = crate::MoodScores {
            sad: 0.10,
            calm: 0.62,
            happy: 0.22,
            energetic: -0.30,
            aggressive: -0.75,
        };
        let genuinely_sad = crate::MoodScores {
            sad: 0.52,
            calm: 0.18,
            happy: -0.25,
            energetic: -0.45,
            aggressive: -0.50,
        };
        assert!(
            effective_mood_score(chill_blunt, crate::WaveMood::Sad) < -0.05,
            "chill vibey cloud-trap must be routed out of Sad"
        );
        assert!(
            effective_mood_score(chill_blunt, crate::WaveMood::Calm) > 0.55,
            "chill vibey cloud-trap must score high in Calm"
        );
        assert!(
            effective_mood_score(genuinely_sad, crate::WaveMood::Sad) > 0.45,
            "genuinely sad track must remain high in Sad"
        );
        // Real DB examples reported by user (`Скам` and `Орбит`): upbeat/happy >= sad must be rejected from Sad.
        let scam = crate::MoodScores {
            sad: -0.0919,
            calm: -0.43,
            happy: 0.3363,
            energetic: -0.1697,
            aggressive: -0.3723,
        };
        let orbit = crate::MoodScores {
            sad: 0.2582,
            calm: -0.1351,
            happy: 0.2675,
            energetic: -0.1972,
            aggressive: -0.5702,
        };
        assert!(
            effective_mood_score(scam, crate::WaveMood::Sad) < -0.25,
            "Скам (negative sad + high happy) must be strongly rejected from Sad"
        );
        assert!(
            effective_mood_score(orbit, crate::WaveMood::Sad) < 0.0,
            "Орбит (happy >= sad) must drop below 0.0 in Sad"
        );
    }

    #[test]
    fn waveform_dynamics_is_scale_invariant_and_separates_flat_vs_dynamic() {
        let dynamic: Vec<f32> = (0..64)
            .map(|i| match i % 16 {
                0..=5 => 0.18,
                6..=9 => 0.35,
                10..=12 => 0.58,
                _ => 0.72,
            })
            .collect();
        let louder_same_shape: Vec<f32> = dynamic.iter().map(|v| v * 2.5).collect();
        let quieter_same_shape: Vec<f32> = dynamic.iter().map(|v| v * 0.4).collect();
        let brickwalled: Vec<f32> = (0..64)
            .map(|i| if i % 2 == 0 { 0.98 } else { 0.68 })
            .collect();

        let d1 = analyze_waveform_dynamics(&dynamic).expect("dynamic metrics");
        let d2 = analyze_waveform_dynamics(&louder_same_shape).expect("louder metrics");
        let d3 = analyze_waveform_dynamics(&quieter_same_shape).expect("quieter metrics");
        let bw = analyze_waveform_dynamics(&brickwalled).expect("brickwalled metrics");

        assert!((d1.energy_shape - d2.energy_shape).abs() < 1e-5);
        assert!((d1.energy_shape - d3.energy_shape).abs() < 1e-5);
        assert!((d1.quiet_ratio - d2.quiet_ratio).abs() < 1e-5);
        assert!((d1.jump_density - d2.jump_density).abs() < 1e-5);
        assert!(d1.quiet_ratio > bw.quiet_ratio);
        assert!(bw.energy_shape > d1.energy_shape + 0.25);
    }

    #[test]
    fn smart_similar_filters_junk_boosts_producer_and_cooccurrence_and_spreads_artists() {
        let mk = |id: u64, artist: &str, title: &str| Track {
            id,
            title: title.into(),
            genre: Some("Hip-hop & Rap".into()),
            duration: 150_000,
            playback_count: Some(40_000),
            user: crate::UserProfile {
                id,
                username: artist.into(),
                ..Default::default()
            },
            ..Default::default()
        };
        let seed = mk(1, "OG Buda", "Порш (prod. yungarson)");
        let hop1 = vec![
            mk(2, "OG Buda", "Другой трек"),
            mk(3, "OG Buda", "Ещё один трек"),
            mk(4, "sqwiij", "Бандит (prod. yungarson)"),
            mk(5, "junk", "Порш (BASS BOOSTED)"),
            mk(6, "MAYOT", "Сваг"),
            mk(7, "ROCKET", "Fye"),
        ];
        let hop2 = vec![vec![mk(7, "ROCKET", "Fye"), mk(8, "FENDIGLOCK", "GLE")]];
        let out = rank_similar_candidates(&seed, &hop1, &hop2, Some(-10.0), &|_| None, 4);
        let ids: Vec<u64> = out.iter().map(|t| t.id).collect();
        assert!(!ids.contains(&5), "bass boosted junk must be filtered out");
        assert_eq!(ids[0], 4, "same-producer track should rank #1");
        assert!(ids.contains(&7), "2nd-hop co-occurring track should be included");
        assert!(
            ids.iter().filter(|&&id| id == 2 || id == 3).count() <= 1,
            "seed artist should not flood smart similar picks: {ids:?}"
        );
    }

    #[test]
    fn wave_v2_cooccurrence_global_mmr_junk_and_latin_ru_artists() {
        let mk = |id: u64, artist_id: u64, artist: &str, title: &str, genre: &str| Track {
            id,
            title: title.into(),
            genre: Some(genre.into()),
            duration: 150_000,
            playback_count: Some(50_000),
            likes_count: Some(2_000),
            user: crate::UserProfile {
                id: artist_id,
                username: artist.into(),
                ..Default::default()
            },
            ..Default::default()
        };

        // 1. Co-occurrence across 2 buckets beats single-bucket tracks; anti-mood never jumps ahead.
        let shared = mk(100, 10, "MAYOT", "B-Polar", "rage");
        let junk_beat = mk(101, 11, "beats99", "FREE OG BUDA TYPE BEAT 2026", "rage");
        let short_snip = Track {
            duration: 22_000,
            ..mk(102, 12, "leaker", "Snippet 1", "rage")
        };
        let anti_mood = mk(103, 13, "ChillGuy", "Rainy Sleep", "ambient");
        let good_b1 = mk(104, 14, "ROCKET", "Fye", "trap");
        let out = rank_and_interleave_wave(
            vec![
                vec![good_b1.clone(), shared.clone(), junk_beat, short_snip],
                vec![anti_mood.clone(), shared.clone()],
            ],
            &HashSet::new(),
            &HashSet::new(),
            crate::WaveFilter {
                character: crate::WaveCharacter::Balanced,
                mood: crate::WaveMood::Aggressive,
                language: crate::WaveLanguage::All,
            },
            &HashMap::new(),
            10,
        );
        assert_eq!(out[0].id, 100, "co-occurring track must rank #1");
        assert!(!out.iter().any(|t| t.id == 101), "type beat must be filtered");
        assert!(!out.iter().any(|t| t.id == 102), "short snippet must be filtered");
        assert_eq!(
            out.last().map(|t| t.id),
            Some(103),
            "anti-mood track from bucket 2 must NOT jump ahead of good bucket 1 tracks"
        );

        // 2. RU language filter keeps RU artists with Latin titles (via country_code, city,
        //    description Cyrillic, dynamic cluster graph, OR RU-scene bucket even if located abroad
        //    like Dusseldorf/DE!) while excluding unrelated Western tracks.
        let mut ru_country = mk(201, 21, "ArtistRU", "VIP", "Hip-hop & Rap");
        ru_country.user.country_code = Some("RU".into());
        let mut ru_city = mk(202, 22, "cardinparis", "armani", "Hip-hop & Rap");
        ru_city.user.city = Some("Moscow".into());
        let ru_cyr_same_artist = mk(203, 23, "LIL KRYSTALLL", "твое лицо", "Hip-hop & Rap");
        let ru_lat_same_artist = mk(204, 23, "LIL KRYSTALLL", "Wushu", "Hip-hop & Rap");
        // Artist living abroad (Dusseldorf, DE) with Latin-only title & no Cyrillic bio, inside RU scene!
        let mut ru_abroad = mk(206, 25, "FENDIGLOCK", "Glock", "Hip-hop & Rap");
        ru_abroad.user.city = Some("Dusseldorf".into());
        ru_abroad.user.country_code = Some("DE".into());
        let foreign = Track {
            user: crate::UserProfile {
                id: 24,
                username: "Drake".into(),
                country_code: Some("CA".into()),
                city: Some("Toronto".into()),
                ..Default::default()
            },
            ..mk(205, 24, "Drake", "Hotline Bling", "Hip-hop & Rap")
        };
        let ru_out = rank_and_interleave_wave(
            vec![vec![
                ru_country,
                ru_city,
                ru_cyr_same_artist,
                ru_lat_same_artist,
                ru_abroad,
                foreign,
            ]],
            &HashSet::new(),
            &HashSet::new(),
            crate::WaveFilter {
                character: crate::WaveCharacter::Balanced,
                mood: crate::WaveMood::Any,
                language: crate::WaveLanguage::Russian,
            },
            &HashMap::new(),
            10,
        );
        let ids: HashSet<u64> = ru_out.iter().map(|t| t.id).collect();
        assert!(ids.contains(&201), "country_code=RU Latin title must pass RU filter");
        assert!(ids.contains(&202), "city=Moscow Latin title must pass RU filter");
        assert!(ids.contains(&204), "Latin title of dynamically-known RU artist must pass RU filter");
        assert!(ids.contains(&206), "RU artist living in Dusseldorf inside RU scene must pass RU filter");
        assert!(!ids.contains(&205), "foreign Western track must be excluded by RU filter");
    }

    #[test]
    fn spam_or_junk_comment_filters_promo_urls_junk_and_repeats() {
        assert!(is_spam_or_junk_comment(""));
        assert!(is_spam_or_junk_comment("   \n\t  "));
        assert!(is_spam_or_junk_comment("."));
        assert!(is_spam_or_junk_comment("!"));

        assert!(is_spam_or_junk_comment("check out my new track https://soundcloud.com/foo"));
        assert!(is_spam_or_junk_comment("Listen at http://example.com"));
        assert!(is_spam_or_junk_comment("follow me t.me/mychannel"));
        assert!(is_spam_or_junk_comment("bit.ly/free-beats"));
        assert!(is_spam_or_junk_comment("DM for promo / buy beats"));
        assert!(is_spam_or_junk_comment("free beats on my page"));
        assert!(is_spam_or_junk_comment("f4f anyone?"));
        assert!(is_spam_or_junk_comment("Repost for repost!"));
        assert!(is_spam_or_junk_comment("Follow for follow pls"));
        assert!(is_spam_or_junk_comment("insta instagram.com/dj"));
        assert!(is_spam_or_junk_comment("tiktok.com/@beatmaker"));
        assert!(is_spam_or_junk_comment("youtube.com/watch?v=123"));
        assert!(is_spam_or_junk_comment("youtu.be/abc"));
        assert!(is_spam_or_junk_comment("open.spotify.com/track/xyz"));
        assert!(is_spam_or_junk_comment("Зацените мой трек в профиле!"));
        assert!(is_spam_or_junk_comment("Переходи ко мне на канал"));
        assert!(is_spam_or_junk_comment("TGK: @mybeats"));
        assert!(is_spam_or_junk_comment("tgk @soundleak"));
        assert!(is_spam_or_junk_comment("ТГК в описании"));
        assert!(is_spam_or_junk_comment("тгк: лучший звук"));
        assert!(is_spam_or_junk_comment("Чек треки на странице"));
        assert!(is_spam_or_junk_comment("чек альбом братик"));
        assert!(is_spam_or_junk_comment("ЗАЦЕНИ новый бит"));
        assert!(is_spam_or_junk_comment("переходи в тг за фуллом"));
        assert!(is_spam_or_junk_comment("дроп уже в тг!"));
        assert!(is_spam_or_junk_comment("linktr.ee/artist"));
        assert!(is_spam_or_junk_comment("https://vk.com/public123"));
        assert!(is_spam_or_junk_comment("vk.com/mygroup"));
        assert!(is_spam_or_junk_comment("t\u{200B}.me/evasion"));
        assert!(is_spam_or_junk_comment("check my bio for link in bio"));
        assert!(is_spam_or_junk_comment("l4l bro"));

        assert!(is_spam_or_junk_comment("aaaaaaaaaaaaaaaaa"));
        assert!(is_spam_or_junk_comment("!!!!!!!!!!!!!!!!!"));
        assert!(is_spam_or_junk_comment("🔥aaaaaaaaaaaaaaa"));

        assert!(!is_spam_or_junk_comment("🔥"));
        assert!(!is_spam_or_junk_comment("W"));
        assert!(!is_spam_or_junk_comment("This drop goes crazy!"));
        assert!(!is_spam_or_junk_comment("лучший парт в треке"));
        assert!(!is_spam_or_junk_comment("Woooooooooooooow this drop is insane"));
        assert!(!is_spam_or_junk_comment("хахахаха"));
        assert!(!is_spam_or_junk_comment("очень сильный бит и сведение"));
        assert!(!is_spam_or_junk_comment("OG Buda не подвёл"));
    }

    #[test]
    fn parse_related_tracks_handles_collection_wrapped_array_dedup_and_ads() {
        let val = serde_json::json!({
            "collection": [
                { "id": 100, "title": "Seed Track" },
                { "id": 200, "title": "Valid Related 1", "kind": "track" },
                { "id": 200, "title": "Duplicate Related 1", "kind": "track" },
                { "id": 300, "title": "Promoted Ad", "is_promoted": true },
                { "track": { "id": 400, "title": "Wrapped Track" } },
                { "id": 0, "title": "Zero ID" },
                { "id": 500, "title": "   " }
            ]
        });
        let parsed = parse_related_tracks_value(&val, 100);
        let ids: Vec<u64> = parsed.into_iter().map(|t| t.id).collect();
        assert_eq!(ids, vec![200, 400]);

        let bare = serde_json::json!([
            { "id": 100, "title": "Self" },
            { "id": 600, "title": "Bare Track" }
        ]);
        let bare_ids: Vec<u64> = parse_related_tracks_value(&bare, 100)
            .into_iter()
            .map(|t| t.id)
            .collect();
        assert_eq!(bare_ids, vec![600]);
    }

    #[test]
    fn build_related_search_query_uses_artist_and_genre() {
        let track = Track {
            id: 42,
            title: "Дончич + Йокич".into(),
            genre: Some("Hip-hop & Rap".into()),
            user: crate::UserProfile {
                id: 7,
                username: "OG Buda".into(),
                ..Default::default()
            },
            ..Default::default()
        };
        assert_eq!(
            build_related_search_query(&track).as_deref(),
            Some("OG Buda Hip-hop & Rap")
        );
    }

    #[test]
    fn rank_playlist_recs_prefers_cooccurrence_mood_and_excludes_existing() {
        let make_track = |id: u64, title: &str, artist: &str, genre: &str, tags: &str| Track {
            id,
            title: title.into(),
            duration: 150_000,
            genre: Some(genre.into()),
            tag_list: Some(tags.into()),
            user: crate::UserProfile {
                id: id + 1000,
                username: artist.into(),
                ..Default::default()
            },
            ..Default::default()
        };

        let p1 = make_track(1, "Ночной дождь", "Артист Один", "Hip-hop & Rap", "cloud chill");
        let p2 = make_track(2, "Туман", "Артист Два", "Hip-hop & Rap", "cloud night");
        let pl = vec![p1.clone(), p2.clone()];

        // Candidate 10: co-occurs in BOTH seeds, matches calm/sad mood & language.
        let c_best = make_track(10, "Пустой город", "Артист Три", "Hip-hop & Rap", "cloud chill");
        // Candidate 11: duplicate title of playlist track p1 (must be excluded).
        let c_dup = make_track(11, "Ночной дождь (slowed)", "Кто-то", "Hip-hop & Rap", "cloud");
        // Candidate 12: only 1 hop, clashing aggressive mood, English.
        let c_clash = make_track(12, "Destroy Everything", "MetalDude", "Metal", "screamo");
        // Candidate 13: explicitly excluded (e.g. dismissed/refreshed).
        let c_excl = make_track(13, "Тихий ветер", "Артист Четыре", "Hip-hop & Rap", "chill");

        let mut embs: HashMap<u64, crate::CachedTrackEmbedding> = HashMap::new();
        let make_emb = |mood: crate::MoodScores, val: i8| crate::CachedTrackEmbedding {
            model: "Xenova/clap-htsat-unfused:probe-v1".into(),
            mood_scores: mood,
            qvec: vec![val; 256],
            updated_at: 0,
        };
        let calm_mood = crate::MoodScores {
            calm: 0.7,
            sad: 0.3,
            happy: 0.0,
            energetic: -0.4,
            aggressive: -0.8,
        };
        let agg_mood = crate::MoodScores {
            calm: -0.8,
            sad: -0.2,
            happy: -0.5,
            energetic: 0.9,
            aggressive: 0.95,
        };
        embs.insert(1, make_emb(calm_mood, 60));
        embs.insert(2, make_emb(calm_mood, 62));
        embs.insert(10, make_emb(calm_mood, 61));
        embs.insert(12, make_emb(agg_mood, 10));

        let pl_modes = vec![vec![1.0 / (256.0f32).sqrt(); 256]];
        let pl_mood = average_mood_scores(&[calm_mood, calm_mood]);
        let mut excluded = HashSet::new();
        excluded.insert(1);
        excluded.insert(2);
        excluded.insert(13);

        let hop1 = vec![
            vec![p1.clone(), c_best.clone(), c_dup.clone(), c_clash.clone()],
            vec![c_best.clone(), c_excl.clone()],
        ];
        let out = rank_playlist_recommendations(
            &pl,
            &pl,
            &hop1,
            &[],
            &excluded,
            &embs,
            &pl_modes,
            pl_mood,
            &[],
            None,
            &|_| None,
            10,
        );
        let ids: Vec<u64> = out.iter().map(|t| t.id).collect();
        assert!(!ids.contains(&1), "playlist track must be excluded");
        assert!(!ids.contains(&11), "near-duplicate title must be excluded");
        assert!(!ids.contains(&13), "excluded track must be skipped");
        assert_eq!(ids.first().copied(), Some(10), "best vibe+co-occurrence match must rank first");
    }

    #[test]
    fn wave_favorite_with_mood_keeps_liked_tracks_ahead_of_popular_strangers() {
        let mk = |id: u64, artist: &str, title: &str, plays: u64| Track {
            id,
            title: title.into(),
            genre: Some("Hip-hop & Rap".into()),
            tag_list: Some("sad melanchol грустн".into()),
            duration: 150_000,
            playback_count: Some(plays),
            likes_count: Some(plays / 20),
            user: crate::UserProfile {
                id,
                username: artist.into(),
                verified: plays >= 200_000,
                ..Default::default()
            },
            ..Default::default()
        };
        let liked_track = mk(1, "elyaplugg!", "дождь и боль", 12_000);
        let stranger_hit = mk(2, "Нервы", "Батареи грустно", 500_000);
        let mut likes = HashSet::new();
        likes.insert(1);
        let filter = crate::WaveFilter {
            character: crate::WaveCharacter::Favorite,
            mood: crate::WaveMood::Sad,
            language: crate::WaveLanguage::Russian,
        };
        let out = rank_and_interleave_wave(
            vec![vec![stranger_hit.clone()], vec![liked_track.clone()]],
            &HashSet::new(),
            &likes,
            filter,
            &HashMap::new(),
            4,
        );
        assert_eq!(
            out.first().map(|t| t.id),
            Some(1),
            "Favorite + Sad must keep the user's liked track ahead of a popular stranger"
        );
    }

    #[test]
    fn wave_final_personal_bonus_respects_character_and_negative_affinity() {
        let mk = |id: u64, artist: &str, title: &str| Track {
            id,
            title: title.into(),
            user: crate::UserProfile {
                id,
                username: artist.into(),
                ..Default::default()
            },
            ..Default::default()
        };
        let mut profile = WaveTasteProfile::default();
        profile
            .artist_affinity
            .insert(normalize_artist_token("LIL KRYSTALLL"), 4.0);
        profile
            .artist_affinity
            .insert(normalize_artist_token("SkippedArtist"), -4.0);

        let fav_track = mk(1, "LIL KRYSTALLL", "витон");
        let stranger = mk(2, "Нервы", "Батареи");
        let skipped = mk(3, "SkippedArtist", "Старый хит");

        let fav_pts = wave_final_personal_bonus(
            &fav_track,
            crate::WaveCharacter::Favorite,
            true,
            true,
            true,
            true,
            &profile,
        );
        let stranger_pts = wave_final_personal_bonus(
            &stranger,
            crate::WaveCharacter::Favorite,
            false,
            false,
            false,
            false,
            &profile,
        );
        let disc_liked_pts = wave_final_personal_bonus(
            &fav_track,
            crate::WaveCharacter::Discovery,
            true,
            true,
            false,
            false,
            &profile,
        );
        let skipped_pts = wave_final_personal_bonus(
            &skipped,
            crate::WaveCharacter::Favorite,
            false,
            false,
            false,
            false,
            &profile,
        );

        assert!(fav_pts > stranger_pts + 100);
        assert!(disc_liked_pts < -100, "Discovery must strongly demote liked tracks");
        assert!(skipped_pts < 0, "negative artist affinity must remain negative");
    }

    #[test]
    fn wave_track_recency_score_prefers_fresh_and_protects_liked_classics() {
        let now = chrono::Utc::now();
        let fresh_ts = (now - chrono::Duration::days(60)).to_rfc3339();
        let mid_ts = (now - chrono::Duration::days(400)).to_rfc3339();
        let old_sc_ts = (now - chrono::Duration::days(3_200))
            .format("%Y/%m/%d %H:%M:%S +0000")
            .to_string();

        let mk = |created_at: String| Track {
            created_at: Some(created_at),
            ..Default::default()
        };
        assert_eq!(wave_track_recency_score(&mk(fresh_ts), false), 6);
        assert_eq!(wave_track_recency_score(&mk(mid_ts), false), 4);
        assert_eq!(wave_track_recency_score(&mk(old_sc_ts.clone()), false), -7);
        assert_eq!(wave_track_recency_score(&mk(old_sc_ts), true), 0);
    }

    #[test]
    fn freshmen_reupload_filter_catches_leaks_without_false_positives() {
        let mk = |artist: &str, title: &str| Track {
            id: 1,
            title: title.into(),
            user: crate::UserProfile {
                id: 10,
                username: artist.into(),
                ..Default::default()
            },
            ..Default::default()
        };

        assert!(is_freshmen_excluded_reupload(&mk("carti leaks", "pop out")));
        assert!(is_freshmen_excluded_reupload(&mk("archivecore", "OG Buda - unreleased")));
        assert!(is_freshmen_excluded_reupload(&mk("youngx", "Track (snippet)")));
        assert!(is_freshmen_excluded_reupload(&mk("killa", "Слив демка 2026")));
        assert!(is_freshmen_excluded_reupload(&mk("prodby", "free type beat rage")));
        assert!(is_freshmen_excluded_reupload(&mk("opium fan", "new track")));
        // Real-world cases caught from live Freshmen wave screenshot:
        assert!(is_freshmen_excluded_reupload(&mk("undersssky", "I Miss The Rage (bass + slow)")));
        assert!(is_freshmen_excluded_reupload(&mk("starboylonelygeek", "На другой стороне закона (без блюра)")));
        assert!(is_wave_junk_track(&mk("undersssky", "I Miss The Rage (bass + slow)"), false));
        assert!(is_wave_junk_track(&mk("starboylonelygeek", "На другой стороне закона (без блюра)"), false));

        // Publisher metadata mismatch = third-party reupload.
        let mut pm_mismatch = mk("random_reup", "4 слона");
        pm_mismatch.publisher_metadata = Some(crate::PublisherMetadata {
            artist: Some("DooMee".into()),
            ..Default::default()
        });
        assert!(is_freshmen_excluded_reupload(&pm_mismatch));

        // Bio/description TG leak bait blocked, plain artist TG link allowed.
        let mut tg_leak = mk("plugguy", "new track");
        tg_leak.description = Some("Фулл в тг t.me/leaks_channel".into());
        assert!(is_freshmen_excluded_reupload(&tg_leak));
        let mut tg_clean = mk("realartist", "new track");
        tg_clean.user.description = Some("booking / news: t.me/realartist_music".into());
        assert!(!is_freshmen_excluded_reupload(&tg_clean));

        // Normal artist/title words containing substrings must NOT be flagged.
        assert!(!is_freshmen_excluded_reupload(&mk("fantasyboy", "bleak demon")));
        assert!(!is_freshmen_excluded_reupload(&mk("vampkid", "ночной дрифт")));
        assert!(!is_freshmen_excluded_reupload(&mk("fantom", "demons run")));
    }

    #[test]
    fn freshmen_blocks_burner_reuploads_and_verified_ru_stars() {
        let now = chrono::Utc::now();
        let fresh_ts = (now - chrono::Duration::days(15)).to_rfc3339();

        // Burner no-avatar account reuploading a famous track (like `PAKETA` -> `4 слона`).
        let no_avatar_burner = Track {
            id: 201,
            title: "4 слона".into(),
            created_at: Some(fresh_ts.clone()),
            duration: 104_000,
            playback_count: Some(45_000),
            likes_count: Some(2_400),
            user: crate::UserProfile {
                id: 2001,
                username: "PAKETA".into(),
                avatar_url: None,
                followers_count: 180,
                track_count: 1,
                verified: false,
                ..Default::default()
            },
            ..Default::default()
        };
        assert!(!is_freshmen_candidate_allowed(&no_avatar_burner, false));

        // Account WITH avatar, but inhuman plays/followers (100x) and terrible followers/likes (0.14).
        let stealth_reuploader = Track {
            id: 202,
            title: "Бритни Спирс".into(),
            created_at: Some(fresh_ts.clone()),
            duration: 130_000,
            playback_count: Some(25_000),
            likes_count: Some(1_800),
            user: crate::UserProfile {
                id: 2002,
                username: "stealthup".into(),
                avatar_url: Some("https://i1.sndcdn.com/avatars-001-large.jpg".into()),
                followers_count: 250,
                track_count: 4,
                verified: false,
                ..Default::default()
            },
            ..Default::default()
        };
        assert!(!is_freshmen_candidate_allowed(&stealth_reuploader, false));

        // Verified RU artist with only 12k followers on SoundCloud is still NOT a freshman.
        let verified_star = Track {
            id: 203,
            title: "Нитки".into(),
            created_at: Some(fresh_ts),
            duration: 140_000,
            playback_count: Some(60_000),
            likes_count: Some(2_500),
            user: crate::UserProfile {
                id: 2003,
                username: "BigRUStar".into(),
                avatar_url: Some("https://i1.sndcdn.com/avatars-002-large.jpg".into()),
                followers_count: 12_000,
                track_count: 40,
                verified: true,
                ..Default::default()
            },
            ..Default::default()
        };
        assert!(!is_freshmen_candidate_allowed(&verified_star, false));
    }

    #[test]
    fn freshmen_scoring_rewards_fresh_rising_artist_over_megastar_and_dead_upload() {
        let now = chrono::Utc::now();
        let fresh_20d = (now - chrono::Duration::days(20)).to_rfc3339();
        let old_900d = (now - chrono::Duration::days(900)).to_rfc3339();

        // Rising underground freshman: 1.2k followers, 18k plays in 20 days (900/day, 15x reach!), 6% likes, 1% reposts.
        let rising = Track {
            id: 101,
            title: "CHROME HEARTZ".into(),
            created_at: Some(fresh_20d.clone()),
            duration: 145_000,
            playback_count: Some(18_000),
            likes_count: Some(1_080),
            reposts_count: Some(180),
            comment_count: Some(42),
            user: crate::UserProfile {
                id: 1001,
                username: "nexxy".into(),
                avatar_url: Some("https://i1.sndcdn.com/avatars-nexxy-large.jpg".into()),
                followers_count: 1_200,
                track_count: 14,
                verified: false,
                ..Default::default()
            },
            ..Default::default()
        };

        // Established mega-star: 250k followers, verified, 1M plays.
        let megastar = Track {
            id: 102,
            title: "MAIN HIT".into(),
            created_at: Some(fresh_20d.clone()),
            duration: 165_000,
            playback_count: Some(1_000_000),
            likes_count: Some(45_000),
            reposts_count: Some(4_000),
            comment_count: Some(900),
            user: crate::UserProfile {
                id: 1002,
                username: "BigStar".into(),
                followers_count: 250_000,
                track_count: 120,
                verified: true,
                ..Default::default()
            },
            ..Default::default()
        };

        // Stalled bedroom upload: 80 followers, 40 plays in 20 days, 2 likes.
        let dead = Track {
            id: 103,
            title: "track 1".into(),
            created_at: Some(fresh_20d),
            duration: 150_000,
            playback_count: Some(40),
            likes_count: Some(2),
            reposts_count: Some(0),
            comment_count: Some(0),
            user: crate::UserProfile {
                id: 1003,
                username: "randomguy".into(),
                followers_count: 80,
                track_count: 3,
                verified: false,
                ..Default::default()
            },
            ..Default::default()
        };

        // Old sleeper from 2.5 years ago.
        let old = Track {
            created_at: Some(old_900d),
            id: 104,
            ..rising.clone()
        };

        assert!(is_freshmen_candidate_allowed(&rising, false));
        assert!(!is_freshmen_candidate_allowed(&megastar, false));
        assert!(!is_freshmen_candidate_allowed(&rising, true));

        let s_rising = freshmen_breakout_score(&rising, false, false, 0.0);
        let s_mega = freshmen_breakout_score(&megastar, false, false, 0.0);
        let s_dead = freshmen_breakout_score(&dead, false, false, 0.0);
        let s_old = freshmen_breakout_score(&old, false, false, 0.0);

        assert!(s_rising > 100, "rising freshman should score strongly positive, got {s_rising}");
        assert!(s_rising > s_mega + 150, "rising ({s_rising}) must crush megastar ({s_mega})");
        assert!(s_rising > s_dead + 100, "rising ({s_rising}) must crush dead demo ({s_dead})");
        assert!(s_rising > s_old + 60, "fresh rising ({s_rising}) must outrank old track ({s_old})");
    }

    #[test]
    fn freshmen_ranker_enforces_one_track_per_artist_and_filters_stars_and_likes() {
        let now = chrono::Utc::now();
        let fresh_ts = (now - chrono::Duration::days(15)).to_rfc3339();
        let mk_fresh = |id: u64, uid: u64, artist: &str, title: &str, followers: u64, plays: u64, likes_c: u64| Track {
            id,
            title: title.into(),
            created_at: Some(fresh_ts.clone()),
            duration: 140_000,
            playback_count: Some(plays),
            likes_count: Some(likes_c),
            reposts_count: Some(plays / 100),
            comment_count: Some((plays / 400).max(3)),
            user: crate::UserProfile {
                id: uid,
                username: artist.into(),
                avatar_url: Some(format!("https://i1.sndcdn.com/avatars-{uid}-large.jpg")),
                followers_count: followers,
                track_count: 10,
                verified: false,
                ..Default::default()
            },
            ..Default::default()
        };

        let pool = vec![
            mk_fresh(1, 10, "risingone", "Track A", 1_000, 12_000, 700),
            mk_fresh(2, 10, "risingone", "Track B", 1_000, 10_000, 600), // duplicate artist
            mk_fresh(3, 11, "megastar", "Viral", 300_000, 900_000, 40_000), // too big
            mk_fresh(4, 12, "leaks hub", "snippet", 900, 15_000, 800), // leak reupload
            mk_fresh(5, 13, "likedguy", "Already Liked", 1_200, 9_000, 500), // already liked
            mk_fresh(6, 14, "risingtwo", "Fresh Drop", 600, 5_000, 320),
        ];

        let likes: HashSet<u64> = [5].into_iter().collect();
        let filter = crate::WaveFilter {
            character: crate::WaveCharacter::Freshmen,
            mood: crate::WaveMood::Any,
            language: crate::WaveLanguage::All,
        };
        let ranked = rank_and_interleave_wave(
            vec![pool],
            &HashSet::new(),
            &likes,
            filter,
            &HashMap::new(),
            10,
        );
        let ids: Vec<u64> = ranked.iter().map(|t| t.id).collect();
        assert_eq!(ids, vec![1, 6], "expected 1 track per unique rising artist, got {ids:?}");
    }

    #[test]
    fn freshmen_search_queries_use_user_tags_mood_and_language() {
        let mut profile = WaveTasteProfile::default();
        profile.tag_affinity.insert("rap".into(), 12.0); // generic -> skipped
        profile.tag_affinity.insert("pluggnb".into(), 8.0);
        profile.tag_affinity.insert("supertrap".into(), 6.0);
        profile.known_ru_artists.insert("artist1".into());
        profile.known_ru_artists.insert("artist2".into());
        profile.known_ru_artists.insert("artist3".into());

        let filter = crate::WaveFilter {
            character: crate::WaveCharacter::Freshmen,
            mood: crate::WaveMood::Aggressive,
            language: crate::WaveLanguage::Russian,
        };
        let qs = build_freshmen_search_queries(&profile, filter, 0);
        assert!(!qs.is_empty() && qs.len() <= 3);
        assert!(qs.iter().any(|(win, _)| *win == "last_month"));
        assert!(qs.iter().any(|(_, q)| q.contains("pluggnb") || q.contains("supertrap")));
    }

    #[test]
    fn freshmen_growth_delta_rewards_real_momentum_and_flags_bots_and_stalls() {
        let now_ts = 1_800_000_000i64;
        let fresh_ts = (chrono::Utc::now() - chrono::Duration::days(20)).to_rfc3339();
        let mk_track = |id: u64, plays: u64, followers: u64, likes: u64| Track {
            id,
            title: "Drop".into(),
            created_at: Some(fresh_ts.clone()),
            duration: 145_000,
            playback_count: Some(plays),
            likes_count: Some(likes),
            reposts_count: Some(plays / 100),
            comment_count: Some(12),
            user: crate::UserProfile {
                id: 500 + id,
                username: format!("artist{id}"),
                avatar_url: Some(format!("https://i1.sndcdn.com/avatars-{id}-large.jpg")),
                followers_count: followers,
                track_count: 10,
                verified: false,
                ..Default::default()
            },
            ..Default::default()
        };

        // 1. Too-recent baseline (< 6h) yields 0 to prevent intra-session noise.
        let t_fast = mk_track(1, 5_000, 1_000, 300);
        let too_fresh = crate::TrackGrowthSnapshot {
            track_id: 1,
            user_id: 501,
            plays: 2_000,
            followers: 800,
            likes: 120,
            captured_at: now_ts - 3 * 3_600,
        };
        assert_eq!(freshmen_growth_delta_bonus(&t_fast, &too_fresh, now_ts), 0);

        // 2. Over 3 days: +1,800 plays (+600/day), +120 followers (+15% in 3d = +35%/wk), +90 likes (5% of delta).
        let growing = crate::TrackGrowthSnapshot {
            track_id: 1,
            user_id: 501,
            plays: 3_200,
            followers: 880,
            likes: 210,
            captured_at: now_ts - 3 * 86_400,
        };
        let grow_bonus = freshmen_growth_delta_bonus(&t_fast, &growing, now_ts);
        assert_eq!(grow_bonus, 48, "exploding organic growth should hit cap +48, got {grow_bonus}");

        // 3. Stalled over 5 days: only +5 plays (1/day), 0 follower growth -> negative bonus.
        let stalled_track = mk_track(2, 5_005, 1_000, 300);
        let stalled_snap = crate::TrackGrowthSnapshot {
            track_id: 2,
            user_id: 502,
            plays: 5_000,
            followers: 1_000,
            likes: 300,
            captured_at: now_ts - 5 * 86_400,
        };
        assert!(freshmen_growth_delta_bonus(&stalled_track, &stalled_snap, now_ts) < 0);

        // 4. Suspected bot spike: +1,000 plays in 2 days with 0 new likes -> penalized relative to organic.
        let bot_track = mk_track(3, 6_000, 1_000, 300);
        let bot_snap = crate::TrackGrowthSnapshot {
            track_id: 3,
            user_id: 503,
            plays: 5_000,
            followers: 1_000,
            likes: 300,
            captured_at: now_ts - 2 * 86_400,
        };
        let org_track = mk_track(4, 6_000, 1_000, 350);
        let org_snap = crate::TrackGrowthSnapshot {
            track_id: 4,
            user_id: 504,
            plays: 5_000,
            followers: 1_000,
            likes: 300,
            captured_at: now_ts - 2 * 86_400,
        };
        assert!(
            freshmen_growth_delta_bonus(&org_track, &org_snap, now_ts)
                > freshmen_growth_delta_bonus(&bot_track, &bot_snap, now_ts) + 10
        );

        // 5. Ranker breaks ties strongly in favor of the track with verified observed growth.
        let t_no_hist = mk_track(10, 5_000, 1_000, 300);
        let t_with_growth = mk_track(11, 5_000, 1_000, 300);
        let mut snaps = HashMap::new();
        snaps.insert(
            11,
            crate::TrackGrowthSnapshot {
                track_id: 11,
                user_id: 511,
                plays: 3_000,
                followers: 800,
                likes: 180,
                captured_at: now_ts - 3 * 86_400,
            },
        );
        let buckets = vec![WaveBucket {
            tracks: vec![t_no_hist, t_with_growth],
            from_library: false,
            weight: 0,
        }];
        let ranked = rank_and_interleave_wave_with_profile(
            &buckets,
            &HashSet::new(),
            &HashSet::new(),
            crate::WaveFilter {
                character: crate::WaveCharacter::Freshmen,
                mood: crate::WaveMood::Any,
                language: crate::WaveLanguage::All,
            },
            &HashMap::new(),
            &WaveTasteProfile::default(),
            0,
            5,
            &|_| None,
            &|_| None,
            &snaps,
            now_ts,
        );
        assert_eq!(ranked.first().map(|t| t.id), Some(11));
    }

    #[test]
    fn unverified_mood_fallback_rejects_hype_freestyle_and_neutral_tracks_from_sad() {
        let mk = |id: u64, artist: &str, title: &str, genre: &str| Track {
            id,
            title: title.into(),
            genre: Some(genre.into()),
            user: crate::UserProfile {
                id,
                username: artist.into(),
                ..Default::default()
            },
            ..Default::default()
        };
        let zombieland = mk(1, "FENDIGLOCK", "Zombieland", "Hip-hop & Rap");
        let ve_freestyle = mk(2, "hellhurt", "tewiq - VE FREESTYLE", "Hip-hop & Rap");
        let pop_out = mk(3, "Arigameh", "Pop out feat. Pittkiid", "Trap");
        let sad_artist_track = mk(4, "FENDIGLOCK", "Дождь и грусть", "Hip-hop & Rap");

        let hype_wf = Some(WaveformMoodMetrics {
            quiet_ratio: 0.08,
            jump_density: 0.26,
            energy_shape: 0.78,
        });
        let soft_wf = Some(WaveformMoodMetrics {
            quiet_ratio: 0.36,
            jump_density: 0.10,
            energy_shape: 0.41,
        });

        assert!(!is_unverified_mood_candidate_safe(&zombieland, crate::WaveMood::Sad, 0, None));
        assert!(!is_unverified_mood_candidate_safe(&zombieland, crate::WaveMood::Sad, 0, hype_wf));
        assert!(!is_unverified_mood_candidate_safe(&ve_freestyle, crate::WaveMood::Sad, 0, soft_wf));
        assert!(!is_unverified_mood_candidate_safe(&pop_out, crate::WaveMood::Sad, 0, soft_wf));
        assert!(is_unverified_mood_candidate_safe(&sad_artist_track, crate::WaveMood::Sad, 0, soft_wf));
        assert!(is_unverified_mood_candidate_safe(&zombieland, crate::WaveMood::Sad, 0, soft_wf));
        assert_eq!(crate::WaveMood::Sad.search_hint(crate::WaveLanguage::Russian), Some("грустный"));
        assert_eq!(crate::WaveMood::Sad.search_hint(crate::WaveLanguage::English), Some("sad"));
        assert_eq!(crate::WaveMood::Any.search_hint(crate::WaveLanguage::Russian), None);
    }
}

/// Scores how well a SoundCloud track matches the requested "My Wave" mood using genre/tags/title.
fn track_mood_score(track: &Track, mood: crate::WaveMood) -> i32 {
    let kws = mood.keywords();
    let anti_kws = mood.anti_keywords();
    if kws.is_empty() && anti_kws.is_empty() {
        return 0;
    }
    let genre = track.genre.as_deref().unwrap_or("").to_lowercase();
    let tags = track.tag_list.as_deref().unwrap_or("").to_lowercase();
    let title = track.title.to_lowercase();
    let mut score = 0i32;
    for kw in kws {
        if genre.contains(kw) {
            score += 4;
        }
        if tags.contains(kw) {
            score += 2;
        }
        if title.contains(kw) {
            score += 2;
        }
    }
    for anti in anti_kws {
        if genre.contains(anti) {
            score -= 5;
        }
        if tags.contains(anti) {
            score -= 3;
        }
        if title.contains(anti) {
            score -= 4;
        }
    }
    if mood == crate::WaveMood::Aggressive {
        let mut alpha_count = 0usize;
        let mut upper_count = 0usize;
        for ch in track.title.chars() {
            if ch.is_alphabetic() {
                alpha_count += 1;
                if ch.is_uppercase() {
                    upper_count += 1;
                }
            }
        }
        if alpha_count >= 5 && upper_count * 100 >= alpha_count * 65 {
            score += 2;
        }
        let dur_secs = track.duration / 1000;
        if (50..240).contains(&dur_secs) {
            score += 2;
        } else if dur_secs > 420 {
            score -= 3;
        }
    }
    score
}

/// Universal phonetic Cyrillic ↔ Latin transliteration skeleton (ZERO hardcoded artists!).
/// Collapses Cyrillic/Latin spelling variants and repeated letters so reposts/leaks of ANY
/// artist in ANY language map to the same canonical cluster key.
fn translit_skeleton(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut prev = '\0';
    for ch in raw.trim().to_lowercase().chars() {
        let mapped = match ch {
            'а' => "a",
            'б' => "b",
            'в' => "v",
            'г' => "g",
            'д' => "d",
            'е' | 'ё' | 'э' => "e",
            'ж' => "zh",
            'з' => "z",
            'и' | 'й' | 'ы' => "i",
            'к' => "k",
            'л' => "l",
            'м' => "m",
            'н' => "n",
            'о' => "o",
            'п' => "p",
            'р' => "r",
            'с' => "s",
            'т' => "t",
            'у' => "u",
            'ф' => "f",
            'х' => "h",
            'ц' => "ts",
            'ч' => "ch",
            'ш' | 'щ' => "sh",
            'ю' => "yu",
            'я' => "ya",
            'ь' | 'ъ' => "",
            'c' => "k",
            'q' => "k",
            'y' => "i",
            'w' => "v",
            c if c.is_ascii_alphanumeric() => {
                if c != prev {
                    out.push(c);
                    prev = c;
                }
                continue;
            }
            c if c.is_whitespace() || matches!(c, '-' | '_' | '/') => {
                if prev != ' ' && !out.is_empty() {
                    out.push(' ');
                    prev = ' ';
                }
                continue;
            }
            _ => continue,
        };
        for mc in mapped.chars() {
            if mc != prev {
                out.push(mc);
                prev = mc;
            }
        }
    }
    out.trim().to_string()
}

fn normalize_artist_token(raw: &str) -> String {
    let mut s = raw.to_lowercase();
    for noise in [
        "feat.", "feat", "ft.", "ft", "prod.", "prod by", "prod", "official", "audio",
        "leak", "unreleased", "snippet", "slowed", "reverb", "sped up", "speed up", "remix",
        "version", "music", "records", "archives", "archive", "leaks", "channel",
    ] {
        s = s.replace(noise, " ");
    }
    translit_skeleton(&s)
}

/// Extracts generic artist cluster keys structurally from `track.user.display_name()` and
/// standard title artist delimiters (` - `, ` – `, ` — `, `, `, ` & `, ` x `). Zero hardcoding!
fn track_artist_clusters(track: &Track) -> Vec<String> {
    let mut keys: Vec<String> = Vec::new();
    let mut push_key = |raw: &str| {
        let key = normalize_artist_token(raw);
        if key.len() >= 3 && key.len() <= 36 && !keys.iter().any(|k| k == &key) {
            keys.push(key);
        }
    };

    push_key(track.user.display_name());

    // Split common "Artist - Title" or "Title (feat. Artist)" patterns universally.
    let title = track.title.as_str();
    let candidate_head = title
        .split_once(" - ")
        .or_else(|| title.split_once(" – "))
        .or_else(|| title.split_once(" — "))
        .map(|(l, _)| l)
        .unwrap_or(title);

    for part in candidate_head
        .split([',', '&', '+'])
        .flat_map(|seg| seg.split(" x "))
        .flat_map(|seg| seg.split(" X "))
    {
        let cleaned = part.trim_matches(|c: char| !c.is_alphanumeric() && c != ' ');
        let token_count = cleaned.split_whitespace().count();
        if (1..=3).contains(&token_count) {
            push_key(cleaned);
        }
    }
    keys
}

fn canonical_primary_artist(track: &Track) -> String {
    track_artist_clusters(track)
        .into_iter()
        .next()
        .unwrap_or_default()
}

/// Normalizes track title tokens for near-duplicate repost/slowed/reverb detection (Jaccard similarity).
fn normalized_title_tokens(title: &str) -> HashSet<String> {
    let mut s = title.to_lowercase();
    for noise in [
        "slowed", "reverb", "sped up", "speed up", "prod.", "prod by", "leak", "unreleased",
        "snippet", "remaster", "official", "audio", "feat", "ft", "hq", "demo", "edit",
    ] {
        s = s.replace(noise, " ");
    }
    translit_skeleton(&s)
        .split_whitespace()
        .filter(|tok| !tok.is_empty())
        .map(str::to_string)
        .collect()
}

fn is_near_duplicate_title(a: &HashSet<String>, b: &HashSet<String>) -> bool {
    if a.is_empty() || b.is_empty() {
        return false;
    }
    let inter = a.intersection(b).count();
    let union = a.union(b).count();
    union > 0 && (inter as f32 / union as f32) >= 0.72
}

fn clusters_overlap(a: &[String], b: &[String]) -> bool {
    a.iter().any(|ka| {
        b.iter().any(|kb| {
            ka == kb
                || (ka.len() >= 5 && kb.len() >= 5 && (ka.contains(kb.as_str()) || kb.contains(ka.as_str())))
        })
    })
}

/// Public normalizer for artist cluster keys (shared with `rc-audio` skip-penalty tracking).
pub fn normalize_wave_artist_key(raw: &str) -> String {
    normalize_artist_token(raw)
}

struct WaveBucket {
    tracks: Vec<Track>,
    from_library: bool,
    weight: i32,
}

#[derive(Default)]
struct WaveTasteProfile {
    artist_affinity: HashMap<String, f32>,
    tag_affinity: HashMap<String, f32>,
    known_ru_artists: HashSet<String>,
    skipped_artist_clusters: HashMap<String, u32>,
}

impl WaveTasteProfile {
    fn from_history(
        history: &[crate::stats::PlayHistoryRow],
        skipped_artist_clusters: HashMap<String, u32>,
    ) -> Self {
        let mut p = Self {
            skipped_artist_clusters,
            ..Default::default()
        };
        for (idx, row) in history.iter().enumerate() {
            let decay = 1.0 / (1.0 + (idx as f32) * 0.015);
            let key = normalize_artist_token(&row.artist);
            if key.len() >= 3 {
                let delta = if row.listened_ms >= 90_000 {
                    2.2 * decay
                } else if row.listened_ms >= 35_000 {
                    1.2 * decay
                } else if row.listened_ms < 15_000 {
                    -1.4 * decay
                } else {
                    0.0
                };
                if delta != 0.0 {
                    let entry = p.artist_affinity.entry(key.clone()).or_insert(0.0);
                    *entry = (*entry + delta).clamp(-8.0, 14.0);
                }
                if contains_cyrillic(&row.title) || contains_cyrillic(&row.artist) {
                    p.known_ru_artists.insert(key);
                }
            }
        }
        p
    }

    fn ingest_liked_track(&mut self, track: &Track, boost: f32) {
        for cluster in track_artist_clusters(track) {
            let entry = self.artist_affinity.entry(cluster).or_insert(0.0);
            *entry = (*entry + boost).clamp(-8.0, 16.0);
        }
        for tok in extract_track_style_tokens(track) {
            let entry = self.tag_affinity.entry(tok).or_insert(0.0);
            *entry = (*entry + 1.0).min(12.0);
        }
        self.observe_ru_signal(track);
    }

    fn observe_ru_signal(&mut self, track: &Track) {
        if has_direct_ru_signal(track) {
            for cluster in track_artist_clusters(track) {
                self.known_ru_artists.insert(cluster);
            }
        }
    }
}

fn contains_cyrillic(s: &str) -> bool {
    s.chars().any(|c| ('\u{0400}'..='\u{04FF}').contains(&c))
}

fn extract_track_style_tokens(track: &Track) -> Vec<String> {
    let mut out = Vec::new();
    let mut push = |raw: &str| {
        let t = raw.trim().trim_matches('"').to_lowercase();
        if t.len() >= 3 && t.len() <= 24 && !out.contains(&t) {
            out.push(t);
        }
    };
    if let Some(g) = track.genre.as_deref() {
        push(g);
    }
    if let Some(tags) = track.tag_list.as_deref() {
        for part in tags.split([' ', ',', '#']) {
            push(part);
        }
    }
    out
}

fn is_cis_city(city: &str) -> bool {
    let c = city.trim().to_lowercase();
    if c.is_empty() {
        return false;
    }
    if contains_cyrillic(&c) {
        return true;
    }
    [
        "moscow",
        "moskva",
        "saint petersburg",
        "st. petersburg",
        "st petersburg",
        "spb",
        "msk",
        "minsk",
        "almaty",
        "astana",
        "kazan",
        "ekaterinburg",
        "yekaterinburg",
        "novosibirsk",
        "krasnodar",
        "rostov",
        "samara",
        "ufa",
        "perm",
        "voronezh",
        "kyiv",
        "kiev",
        "kharkiv",
        "odessa",
        "tashkent",
        "russia",
        "belarus",
        "kazakhstan",
    ]
    .iter()
    .any(|kw| c.contains(kw))
}

fn has_direct_ru_signal(track: &Track) -> bool {
    if contains_cyrillic(&track.title)
        || contains_cyrillic(&track.user.username)
        || track
            .user
            .full_name
            .as_deref()
            .is_some_and(contains_cyrillic)
        || track.genre.as_deref().is_some_and(contains_cyrillic)
        || track.tag_list.as_deref().is_some_and(contains_cyrillic)
        || track.description.as_deref().is_some_and(contains_cyrillic)
        || track
            .user
            .description
            .as_deref()
            .is_some_and(contains_cyrillic)
    {
        return true;
    }
    if let Some(cc) = track.user.country_code.as_deref() {
        let up = cc.trim().to_ascii_uppercase();
        if matches!(up.as_str(), "RU" | "BY" | "KZ" | "UA") {
            return true;
        }
    }
    if track.user.city.as_deref().is_some_and(is_cis_city) {
        return true;
    }
    let meta = format!(
        " {} {} ",
        track.genre.as_deref().unwrap_or("").to_lowercase(),
        track.tag_list.as_deref().unwrap_or("").to_lowercase()
    );
    [
        " russian", " rusrap", " ru rap", " ru-rap", " rus ", " rurap", " cis ", " moscow",
        " spb ",
    ]
    .iter()
    .any(|m| meta.contains(m))
}

fn has_non_ru_primary_signal(track: &Track) -> bool {
    if contains_cyrillic(&track.title)
        || contains_cyrillic(&track.user.username)
        || track
            .user
            .full_name
            .as_deref()
            .is_some_and(contains_cyrillic)
        || track.genre.as_deref().is_some_and(contains_cyrillic)
        || track.tag_list.as_deref().is_some_and(contains_cyrillic)
    {
        return false;
    }
    if let Some(cc) = track.user.country_code.as_deref() {
        let up = cc.trim().to_ascii_uppercase();
        if matches!(up.as_str(), "RU" | "BY" | "KZ" | "UA") {
            return false;
        }
    }
    true
}

/// Matches `needle` inside `haystack` with word-boundary checks for short/ambiguous tokens
/// so e.g. `"8d"` never matches `"18d"` and `"rmx"` never matches inside unrelated words.
fn contains_junk_token(haystack: &str, needle: &str, word_boundary: bool) -> bool {
    if haystack.is_empty() || needle.is_empty() {
        return false;
    }
    if !word_boundary {
        return haystack.contains(needle);
    }
    let mut start = 0usize;
    while let Some(rel) = haystack[start..].find(needle) {
        let pos = start + rel;
        let end = pos + needle.len();
        let before_ok = haystack[..pos]
            .chars()
            .next_back()
            .is_none_or(|c| !c.is_alphanumeric());
        let after_ok = haystack[end..]
            .chars()
            .next()
            .is_none_or(|c| !c.is_alphanumeric());
        if before_ok && after_ok {
            return true;
        }
        start = end;
    }
    false
}

/// Filters out obvious SoundCloud spam/junk and unsolicited fan edits
/// (bass boosted, sped up, slowed/reverb, nightcore, remixes, bootlegs, mashups, 8D,
/// beat leases, podcasts, snippets, full-album rips, 1-hour loops) across title,
/// genre, tags, and uploader username — while always sparing tracks the user explicitly liked.
fn has_speed_multiplier(title_low: &str) -> bool {
    title_low
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '.' || c == ','))
        .any(|tok| {
            let Some(num_s) = tok.strip_suffix('x') else {
                return false;
            };
            let norm = num_s.replace(',', ".");
            if !norm.contains('.') {
                return false;
            }
            matches!(norm.parse::<f32>(), Ok(v) if (0.5..=2.0).contains(&v) && (v - 1.0).abs() >= 0.03)
        })
}

fn is_wave_junk_track(track: &Track, is_liked: bool) -> bool {
    if is_liked {
        return false;
    }
    if track.duration > 0 && (track.duration < 45_000 || track.duration > 720_000) {
        return true;
    }
    let title = track.title.to_lowercase();
    if has_speed_multiplier(&title) {
        return true;
    }
    let genre = track.genre.as_deref().unwrap_or("").to_lowercase();
    let tags = track.tag_list.as_deref().unwrap_or("").to_lowercase();
    let username = track.user.username.to_lowercase();

    // Unambiguous substring phrases checked across title, genre, tags, AND uploader name.
    const STRICT_PHRASES: &[&str] = &[
        // Beat leases / spam
        "type beat",
        "free beat",
        "free for profit",
        "buy 1 get",
        "[free]",
        "(free)",
        // Bass boost / distortion edits
        "bass boost",
        "bassboost",
        "bass-boost",
        "bass_boost",
        "mega bass",
        "super bass",
        "sub boost",
        "extra bass",
        "earrape",
        "ear rape",
        "басс буст",
        "бассбуст",
        "бас буст",
        "басбуст",
        "бустед",
        // Sped up / Nightcore / pitch edits
        "sped up",
        "speed up",
        "sped-up",
        "speed-up",
        "spedup",
        "speedup",
        "спидап",
        "спид ап",
        "спид-ап",
        "ускоренн",
        "ускорение",
        "nightcore",
        "daycore",
        "найткор",
        "дейкор",
        "chipmunk",
        "pitched up",
        "pitched down",
        "pitch shift",
        // Slowed + Reverb edits
        "slowed",
        "reverb",
        "слоуед",
        "слоуд",
        "замедленн",
        "замедление",
        // Remixes / Bootlegs / Mashups / TikTok edits
        "remix",
        "re-mix",
        "ремикс",
        "bootleg",
        "бутлег",
        "mashup",
        "mash-up",
        "mash up",
        "мэшап",
        "мешап",
        "rework",
        "реворк",
        "refix",
        "tiktok",
        "tik tok",
        "tik-tok",
        "тикток",
        "тик ток",
        "hardstyle edit",
        "club edit",
        "vip edit",
        "sped edit",
        "slow edit",
        "phonk edit",
        // Spatial / gimmick audio
        "8d audio",
        "16d audio",
        "3d audio",
        "432hz",
        "528hz",
        // Non-music / partial rips
        "karaoke",
        "караоке",
        "instrumental",
        "минусовка",
        "acapella",
        "acappella",
        "акапелла",
        "podcast",
        "подкаст",
        "interview",
        "интервью",
        "audiobook",
        "аудиокнига",
        "snippet",
        "сниппет",
        "отрывок",
        "full album",
        "весь альбом",
        "1 hour",
        "10 hours",
        "1h loop",
        "часовая версия",
        // Pirate / fan-edit combos missed by simple substring checks
        "bass + slow",
        "slow + bass",
        "bass+slow",
        "slow+bass",
        "bass & slow",
        "slow & reverb",
        "slow + reverb",
        "slow+reverb",
        "без блюра",
        "без цензуры",
        "uncensored",
        "no blur",
        // Piracy site filename rips
        ".mp3",
        ".wav",
        ".flac",
        "dizer.net",
        "zaycev.net",
        "muzmo",
        "drivemusic",
        "mp3party",
        "sefon",
        "@sliv",
        "slivnew",
        "сливняк",
    ];
    for junk in STRICT_PHRASES {
        if title.contains(junk)
            || genre.contains(junk)
            || tags.contains(junk)
            || username.contains(junk)
        {
            return true;
        }
    }

    // Short / ambiguous tokens checked with strict word boundaries.
    const WORD_TOKENS_ALL: &[&str] = &[
        "8d", "16d", "32d", "rmx", "slwd", "spdp", "1.1x", "1.2x", "1.25x", "1.3x", "1.4x",
        "1.5x", "1.75x", "2x", "0.8x", "0.85x", "0.9x",
    ];
    for tok in WORD_TOKENS_ALL {
        if contains_junk_token(&title, tok, true)
            || contains_junk_token(&genre, tok, true)
            || contains_junk_token(&tags, tok, true)
            || contains_junk_token(&username, tok, true)
        {
            return true;
        }
    }

    // Title-only edit/cover/minus tags (safer than checking username/tags).
    const TITLE_WORD_TOKENS: &[&str] = &[
        "edit", "flip", "cover", "кавер", "минус", "слив", "leak",
    ];
    for tok in TITLE_WORD_TOKENS {
        if contains_junk_token(&title, tok, true) {
            // Allow plain "edit" only if explicitly paired with "radio edit" / "album edit" / "original".
            if *tok == "edit"
                && (title.contains("radio edit")
                    || title.contains("album edit")
                    || title.contains("original edit"))
            {
                continue;
            }
            // Match bracketed/parenthesized or trailing edition keywords (`(flip)`, `[cover]`, `- edit`).
            if title.contains(&format!("({tok})"))
                || title.contains(&format!("[{tok}]"))
                || title.contains(&format!("- {tok}"))
                || title.contains(&format!(" {tok})"))
                || title.contains(&format!(" {tok}]"))
                || title.ends_with(&format!(" {tok}"))
            {
                return true;
            }
        }
    }
    false
}

/// Strict guard for unindexed tracks (no CLAP+E5 score yet) when a mood filter is active.
/// Prevents hype/neutral tracks (e.g. `Zombieland`, `VE FREESTYLE`, `Pop out`) from sneaking into
/// `Sad`/`Calm` waves when the user's library isn't fully embedded yet.
fn is_unverified_mood_candidate_safe(
    track: &Track,
    mood: crate::WaveMood,
    lyrics_score: i32,
    wf: Option<WaveformMoodMetrics>,
) -> bool {
    if mood == crate::WaveMood::Any {
        return true;
    }
    let meta_score = track_mood_score(track, mood);
    let total = meta_score + lyrics_score;
    if total < 0 {
        return false;
    }
    match mood {
        crate::WaveMood::Sad => {
            if wf.is_some_and(|w| w.energy_shape > 0.62) {
                return false;
            }
            total > 0 || wf.is_some_and(|w| w.energy_shape < 0.48 && w.quiet_ratio > 0.25)
        }
        crate::WaveMood::Calm => {
            if wf.is_some_and(|w| w.energy_shape > 0.56) {
                return false;
            }
            total > 0 || wf.is_some_and(|w| w.energy_shape < 0.44 && w.quiet_ratio > 0.30)
        }
        crate::WaveMood::Aggressive | crate::WaveMood::Energetic => {
            if wf.is_some_and(|w| w.energy_shape < 0.42) {
                return false;
            }
            total > 0 || wf.is_some_and(|w| w.energy_shape > 0.66)
        }
        crate::WaveMood::Happy => total > 0,
        crate::WaveMood::Any => true,
    }
}

/// Parses `track.created_at` into age in days (`>= 0.0`).
fn parse_track_age_days(track: &Track) -> Option<f64> {
    let raw = track.created_at.as_deref().map(str::trim).filter(|s| !s.is_empty())?;
    let parsed_ts = chrono::DateTime::parse_from_rfc3339(raw)
        .map(|dt| dt.timestamp())
        .or_else(|_| {
            chrono::DateTime::parse_from_str(raw, "%Y/%m/%d %H:%M:%S %z").map(|dt| dt.timestamp())
        })
        .or_else(|_| {
            chrono::NaiveDate::parse_from_str(raw.get(..10).unwrap_or(raw), "%Y-%m-%d")
                .map(|d| d.and_hms_opt(0, 0, 0).expect("midnight").and_utc().timestamp())
        })
        .ok()?;
    let secs = (chrono::Utc::now().timestamp() - parsed_ts).max(0) as f64;
    Some(secs / 86_400.0)
}

/// Tokenizes text into lowercase alphanumeric tokens for false-positive-free boundary matching.
fn has_any_boundary_token(text: &str, tokens: &[&str]) -> bool {
    text.split(|c: char| !c.is_alphanumeric())
        .any(|part| !part.is_empty() && tokens.contains(&part))
}

/// True when the SoundCloud profile has a real uploaded avatar (not empty / `default_avatar`).
fn has_real_user_avatar(user: &UserProfile) -> bool {
    user.avatar_url
        .as_deref()
        .is_some_and(|u| !u.trim().is_empty() && !u.contains("default_avatar"))
}

/// Detects fan-reupload, leak, snippet, archive, beat-lease, uncensored-rip, and AI-cover uploads
/// that pollute the "Freshmen" character feed (checks title, tags, description, uploader name/bio,
/// and `publisher_metadata.artist`).
fn is_freshmen_excluded_reupload(track: &Track) -> bool {
    let title = track.title.to_lowercase();
    let username = track.user.username.to_lowercase();
    let tags = track.tag_list.as_deref().unwrap_or("").to_lowercase();
    let desc_raw = track.description.as_deref().unwrap_or("");
    let desc: String = desc_raw.chars().take(600).collect::<String>().to_lowercase();
    let bio_raw = track.user.description.as_deref().unwrap_or("");
    let bio: String = bio_raw.chars().take(400).collect::<String>().to_lowercase();

    // Publisher metadata naming a different artist than the uploader is a direct reupload signal.
    if let Some(pm_artist) = track
        .publisher_metadata
        .as_ref()
        .and_then(|pm| pm.artist.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let pm_norm = normalize_artist_token(pm_artist);
        let u_norm = normalize_artist_token(track.user.display_name());
        if pm_norm.len() >= 3
            && u_norm.len() >= 3
            && !pm_norm.contains(&u_norm)
            && !u_norm.contains(&pm_norm)
        {
            return true;
        }
    }

    // Unambiguous substrings checked in title, tags, and description.
    const CONTENT_SUBSTRINGS: &[&str] = &[
        "unreleased",
        "ai cover",
        "ии кавер",
        "нейросеть",
        "suno",
        "free beat",
        "type beat",
        "тайп бит",
        "prod by",
        "prod.",
        "reupload",
        "re-upload",
        "перезалив",
        "сниппет",
        "демка",
        "слив ",
        "слил ",
        "без блюра",
        "без цензуры",
        "uncensored",
        "no blur",
        "bass + slow",
        "slow + bass",
        "bass+slow",
        "slow+bass",
        "slow + reverb",
        "slow+reverb",
        "из тиктока",
        "from tiktok",
        "с клипа",
        "с ютуба",
        "фулл в тг",
        "полная в тг",
        "cdq",
        "hq rip",
        "yt rip",
        "soundcloud rip",
    ];
    if CONTENT_SUBSTRINGS
        .iter()
        .any(|p| title.contains(p) || tags.contains(p) || desc.contains(p))
    {
        return true;
    }

    // Word-boundary tokens checked in title (avoids false hits like "demon" -> "demo", "bleak" -> "leak").
    const TITLE_TOKENS: &[&str] = &[
        "leak", "leaks", "leaked", "snippet", "snippets", "demo", "reprod", "reup", "rip", "слив",
        "сливы", "перезалив",
    ];
    if has_any_boundary_token(&title, TITLE_TOKENS) {
        return true;
    }

    // Bio markers revealing leak/reupload/archive/fan channels.
    const BIO_SUBSTRINGS: &[&str] = &[
        "перезалив",
        "слив",
        "архив",
        "фан аккаунт",
        "фан-аккаунт",
        "fan account",
        "fanpage",
        "unofficial",
        "reupload",
        "re-upload",
        "не автор",
        "unreleased",
    ];
    if BIO_SUBSTRINGS.iter().any(|p| bio.contains(p)) {
        return true;
    }

    // Telegram link combined with leak/full/reupload bait in description or bio.
    let tg_bait = |txt: &str| -> bool {
        txt.contains("t.me/")
            && [
                "фулл",
                "полн",
                "слив",
                "архив",
                "перезалив",
                "leak",
                "full",
                "unreleased",
                "reupload",
            ]
            .iter()
            .any(|k| txt.contains(k))
    };
    if tg_bait(&desc) || tg_bait(&bio) {
        return true;
    }

    // Unambiguous substrings checked in uploader username.
    const USER_SUBSTRINGS: &[&str] = &[
        "unreleased",
        "reupload",
        "re-upload",
        "перезалив",
        "fanpage",
        "fan page",
        "сниппет",
        "архив",
        "сливы",
        "type beat",
        "free beat",
    ];
    if USER_SUBSTRINGS.iter().any(|p| username.contains(p)) {
        return true;
    }

    // Word-boundary tokens checked in uploader username (avoids "fantasy" -> "fan", "bleak" -> "leak").
    const USER_TOKENS: &[&str] = &[
        "leak", "leaks", "leaked", "archive", "snippets", "snippet", "fan", "clips", "beats",
        "reup", "слив", "фан",
    ];
    has_any_boundary_token(&username, USER_TOKENS)
}

/// Hard candidate gate for "Freshmen" mode: blocks liked tracks, fan/leak/archive reuploads,
/// established/verified stars, and throwaway burner accounts reuploading famous artists.
fn is_freshmen_candidate_allowed(track: &Track, is_liked: bool) -> bool {
    if is_liked || is_freshmen_excluded_reupload(track) {
        return false;
    }
    let followers = track.user.followers_count;
    let track_count = track.user.track_count;
    let plays = track.playback_count.unwrap_or(0);
    let likes = track.likes_count.unwrap_or(0);
    let has_avatar = has_real_user_avatar(&track.user);
    let has_user_stats = followers > 0 || track_count > 0 || track.user.avatar_url.is_some();

    // Established / verified artists are never freshmen (RU SC majors often sit at 15k–45k).
    if track.user.verified || followers > 40_000 {
        return false;
    }
    if plays >= 250_000 {
        return false;
    }

    if has_user_stats {
        // Default grey avatar + non-trivial plays = classic burner reupload account (e.g. `PAKETA`).
        if !has_avatar && plays >= 1_500 {
            return false;
        }
        // Single-track burner account dumping a leak/reupload.
        if track_count <= 1 && (plays >= 3_000 || !has_avatar) {
            return false;
        }
        // Inhuman plays/followers spike (> 80x) screams stolen hit/reupload rather than organic growth.
        if plays >= 5_000 && followers > 0 && plays > followers.saturating_mul(80) {
            return false;
        }
        // Low follower-to-like conversion (< 0.167): listeners liked the song, not the uploader.
        if likes >= 250 && followers > 0 && followers.saturating_mul(6) < likes {
            return false;
        }
    }

    true
}

#[derive(Debug, Clone, Copy, Default)]
struct FreshmenMetrics {
    age_days: Option<f64>,
    plays_per_day: Option<f64>,
    reach_ratio: Option<f64>,
    like_rate: Option<f64>,
    repost_rate: Option<f64>,
    comment_rate: Option<f64>,
    has_user_stats: bool,
}

fn compute_freshmen_metrics(track: &Track) -> FreshmenMetrics {
    let age_days = parse_track_age_days(track);
    let followers = track.user.followers_count;
    let has_user_stats = followers > 0 || track.user.track_count > 0 || track.user.verified;
    let plays = track.playback_count;

    let plays_per_day = match (plays, age_days) {
        (Some(p), Some(age)) => Some(p as f64 / age.max(3.0)),
        _ => None,
    };
    let reach_ratio = match (plays, has_user_stats) {
        (Some(p), true) => Some(p as f64 / followers.max(100) as f64),
        _ => None,
    };
    let like_rate = match (plays, track.likes_count) {
        (Some(p), Some(l)) if p >= 300 => Some(l as f64 / p as f64),
        _ => None,
    };
    let repost_rate = match (plays, track.reposts_count) {
        (Some(p), Some(r)) if p >= 300 => Some(r as f64 / p as f64),
        _ => None,
    };
    let comment_rate = match (plays, track.comment_count) {
        (Some(p), Some(c)) if p >= 300 && c >= 3 => Some(c as f64 / p as f64),
        _ => None,
    };

    FreshmenMetrics {
        age_days,
        plays_per_day,
        reach_ratio,
        like_rate,
        repost_rate,
        comment_rate,
        has_user_stats,
    }
}

/// Computes real observed growth bonus between a stored SQLite baseline snapshot and the
/// current SoundCloud counts. Ignores intervals under 6 hours to prevent intra-session noise.
fn freshmen_growth_delta_bonus(
    track: &Track,
    prev: &crate::TrackGrowthSnapshot,
    now_ts: i64,
) -> i32 {
    if prev.captured_at <= 0 || now_ts <= prev.captured_at {
        return 0;
    }
    let elapsed_hours = (now_ts - prev.captured_at) as f64 / 3_600.0;
    if elapsed_hours < 6.0 {
        return 0;
    }
    let elapsed_days = (elapsed_hours / 24.0).max(0.25);
    let mut bonus = 0i32;

    // 1. Observed plays/day growth rate
    let mut plays_delta_opt: Option<u64> = None;
    if let Some(cur_plays) = track.playback_count
        && prev.plays > 0
    {
        let plays_delta = cur_plays.saturating_sub(prev.plays);
        plays_delta_opt = Some(plays_delta);
        let delta_per_day = plays_delta as f64 / elapsed_days;
        bonus += if delta_per_day >= 300.0 {
            26
        } else if delta_per_day >= 100.0 {
            20
        } else if delta_per_day >= 35.0 {
            14
        } else if delta_per_day >= 10.0 {
            8
        } else if elapsed_days >= 2.0 && delta_per_day < 2.0 {
            -10
        } else {
            0
        };
    }

    // 2. Observed follower growth % per week (real snowballing audience signal!)
    let cur_followers = track.user.followers_count;
    if prev.followers > 0 && cur_followers > 0 {
        let f_delta = cur_followers.saturating_sub(prev.followers) as f64;
        let base = prev.followers.max(200) as f64;
        let weekly_pct = (f_delta / base) * (7.0 / elapsed_days);
        bonus += if weekly_pct >= 0.15 {
            22
        } else if weekly_pct >= 0.05 {
            14
        } else if weekly_pct >= 0.015 {
            7
        } else {
            0
        };
    }

    // 3. Observed likes delta sanity check (rewards organic fans, penalizes suspected botted spikes)
    if let (Some(plays_delta), Some(cur_likes)) = (plays_delta_opt, track.likes_count)
        && prev.likes > 0
        && elapsed_days >= 1.0
    {
        let likes_delta = cur_likes.saturating_sub(prev.likes);
        if plays_delta >= 500 && likes_delta == 0 {
            bonus -= 10;
        } else if plays_delta >= 40 && (likes_delta as f64 / plays_delta as f64) >= 0.025 {
            bonus += 6;
        }
    }

    bonus.clamp(-20, 48)
}

/// Scores how strongly a SoundCloud track represents a genuinely fresh, rising ("freshman") artist:
///   1) Freshness (`created_at` age)
///   2) Artist size window (sweet spot ~250–15k followers, compact catalog, non-verified)
///   3) Momentum velocity (`plays / max(age_days, 3)`)
///   4) Breakout reach ratio (`plays / max(followers, 100)`) — key organic-growth signal
///   5) Engagement quality (healthy like/repost/comment ratios, anti-bot & anti-dead-upload floors)
///   6) Optional observed SQLite growth delta (`freshmen_growth_delta_bonus`) when a prior baseline exists
fn freshmen_breakout_score_with_growth(
    track: &Track,
    is_liked: bool,
    in_library_artist: bool,
    artist_aff: f32,
    prev_snapshot: Option<&crate::TrackGrowthSnapshot>,
    now_ts: i64,
) -> i32 {
    if is_liked {
        return -160;
    }
    let mut score = freshmen_breakout_score(track, is_liked, in_library_artist, artist_aff);
    if let Some(prev) = prev_snapshot {
        score += freshmen_growth_delta_bonus(track, prev, now_ts);
    }
    score
}

fn freshmen_breakout_score(
    track: &Track,
    is_liked: bool,
    in_library_artist: bool,
    artist_aff: f32,
) -> i32 {
    if is_liked {
        return -160;
    }
    let mut score = 0i32;

    if is_freshmen_excluded_reupload(track) {
        score -= 120;
    }
    if in_library_artist {
        score -= 65;
    } else if artist_aff > 0.8 {
        score -= (artist_aff * 14.0).min(45.0) as i32;
    }

    let m = compute_freshmen_metrics(track);
    let followers = track.user.followers_count;
    let track_count = track.user.track_count;
    let plays = track.playback_count;
    let likes = track.likes_count;

    // 1. Freshness score
    score += match m.age_days {
        Some(age) if age <= 30.0 => 26,
        Some(age) if age <= 90.0 => 22,
        Some(age) if age <= 180.0 => 16,
        Some(age) if age <= 270.0 => 9,
        Some(age) if age <= 365.0 => 2,
        Some(age) if age <= 540.0 => -18,
        Some(_) => -45,
        None => -10,
    };

    // 2. Artist size window, identity & catalog sanity
    if track.user.verified {
        score -= 120;
    }
    if m.has_user_stats {
        if has_real_user_avatar(&track.user) {
            score += 8;
        } else {
            score -= 24;
        }
        score += match followers {
            40_001.. => -140,
            25_001..=40_000 => -18,
            12_001..=25_000 => 8,
            3_001..=12_000 => 20,
            250..=3_000 => 24,
            50..=249 => 6,
            _ => -22,
        };
        if (3..=60).contains(&track_count) {
            score += 8;
        } else if track_count == 2 {
            score += 2;
        } else if track_count <= 1 {
            score -= 35;
        } else if track_count > 250 && followers < 10_000 {
            score -= 26;
        }
    }

    // Follower-to-like conversion: real artists convert likers into followers; reuploaders don't.
    if let Some(l) = likes
        && l >= 100
        && followers > 0
    {
        if followers >= l {
            score += 8;
        } else if followers.saturating_mul(3) >= l {
            score += 3;
        } else if followers.saturating_mul(5) < l {
            score -= 22;
        }
    }

    // Penalize likely third-party repost channels ("Artist - Title" where uploader != Artist).
    if let Some((prefix, _)) = track
        .title
        .split_once(" - ")
        .or_else(|| track.title.split_once(" – "))
        .or_else(|| track.title.split_once(" — "))
    {
        let p_norm = normalize_artist_token(prefix);
        let u_norm = normalize_artist_token(track.user.display_name());
        if !p_norm.is_empty() && !u_norm.is_empty() && !u_norm.contains(&p_norm) && !p_norm.contains(&u_norm) {
            score -= if track_count > 100 { 26 } else { 14 };
        }
    }

    // 3. Velocity: plays per day (damped by 3 days to avoid brand-new upload noise)
    if let Some(vel) = m.plays_per_day {
        score += if vel >= 500.0 {
            28
        } else if vel >= 150.0 {
            24
        } else if vel >= 50.0 {
            18
        } else if vel >= 18.0 {
            12
        } else if vel >= 7.0 {
            5
        } else if m.age_days.unwrap_or(0.0) > 14.0 && vel < 3.0 {
            -18
        } else {
            0
        };
    }

    // 4. Breakout reach ratio: plays relative to follower base
    // Sweet spot is 1.5x–20x (genuine organic breakout); extreme >40x spikes are penalized
    // because throwaway accounts reuploading famous leaks hit 50x–500x ratios.
    if let Some(ratio) = m.reach_ratio {
        score += if ratio > 40.0 {
            -24
        } else if ratio >= 20.0 {
            12
        } else if ratio >= 1.5 {
            22
        } else if ratio >= 0.6 {
            8
        } else if ratio < 0.15 && m.age_days.unwrap_or(30.0) > 7.0 {
            -14
        } else {
            0
        };
    }

    // 5. Engagement quality & anti-bot / anti-ghost floors
    if let Some(p) = plays {
        if p >= 500_000 && followers >= 20_000 {
            score -= 60;
        }
        if p < 300 && m.age_days.unwrap_or(14.0) > 7.0 {
            score -= 22;
        } else if p < 1_000 {
            score -= 8;
        }
        if let Some(lr) = m.like_rate {
            if (0.025..=0.22).contains(&lr) {
                score += 10;
            } else if (0.015..0.025).contains(&lr) {
                score += 4;
            } else if lr < 0.008 && p >= 3_000 {
                score -= 12;
            } else if lr > 0.35 && p < 1_500 {
                score -= 8;
            }
        }
        if let Some(rr) = m.repost_rate {
            if rr >= 0.005 {
                score += 8;
            } else if rr >= 0.002 {
                score += 4;
            }
        }
        if m.comment_rate.is_some_and(|cr| cr >= 0.001) {
            score += 5;
        }
        if let Some(l) = likes
            && l < 10
            && p < 1_500
        {
            score -= 14;
        }
    }

    // Basic anti-spam / duration hygiene
    if track.duration > 420_000 {
        score -= 16;
    } else if track.duration > 0 && track.duration < 75_000 {
        score -= 8;
    }
    let low = track.title.to_lowercase();
    if low.split_whitespace().any(|w| {
        w.len() >= 3 && w.starts_with('#') && w.chars().nth(1).is_some_and(|c| c.is_alphanumeric())
    }) {
        score -= 14;
    }

    score
}

/// Generates up to 3 diverse `(created_at_filter, query)` pairs for Freshmen time-filtered search,
/// tailored to the user's micro-genre tags, mood, and language preference.
fn build_freshmen_search_queries(
    profile: &WaveTasteProfile,
    filter: crate::WaveFilter,
    session_salt: usize,
) -> Vec<(&'static str, String)> {
    const GENERIC_TAGS: &[&str] = &[
        "music", "all", "audio", "sound", "soundcloud", "new", "song", "track", "mix", "beat",
        "beats", "type", "free", "prod", "rap", "hiphop", "hip-hop", "hip", "hop", "pop",
        "electronic", "underground", "2024", "2025", "2026", "2027",
    ];
    let mut ranked_tags: Vec<(&str, f32)> = profile
        .tag_affinity
        .iter()
        .filter(|(k, _)| {
            k.len() >= 3
                && !GENERIC_TAGS.contains(&k.as_str())
                && !k.chars().all(|c| c.is_ascii_digit())
        })
        .map(|(k, &w)| (k.as_str(), w))
        .collect();
    ranked_tags.sort_by(|a, b| b.1.total_cmp(&a.1));

    let prefer_ru = filter.language == crate::WaveLanguage::Russian
        || (filter.language == crate::WaveLanguage::All && profile.known_ru_artists.len() >= 3);
    let mut out: Vec<(&'static str, String)> = Vec::with_capacity(3);
    let push_unique = |list: &mut Vec<(&'static str, String)>, win: &'static str, q: String| {
        let q = q.trim().to_string();
        if !q.is_empty() && !list.iter().any(|(_, prev)| prev.eq_ignore_ascii_case(&q)) {
            list.push((win, q));
        }
    };

    // 1. User's top micro-genre tag (rotated across top 5) in `last_month`.
    if !ranked_tags.is_empty() {
        let pool = ranked_tags.len().min(5);
        let idx = session_salt % pool;
        let tag = ranked_tags[idx].0;
        let q = match filter.mood.search_hint(filter.language) {
            Some(hint) if !tag.contains(hint) => format!("{tag} {hint}"),
            _ => tag.to_string(),
        };
        push_unique(&mut out, "last_month", q);
    }

    // 2. Mood- or scene-specific fresh query in `last_year` (catches 1–9 mo breakout tracks).
    let mood_terms: &[&str] = match filter.mood {
        crate::WaveMood::Aggressive => {
            if prefer_ru {
                &["рейдж", "supertrap", "hoodtrap", "detroit"]
            } else {
                &["rage", "supertrap", "hoodtrap", "dark trap"]
            }
        }
        crate::WaveMood::Energetic => {
            if prefer_ru {
                &["hoodtrap", "new jazz", "detroit", "hyperpop"]
            } else {
                &["hoodtrap", "new jazz", "hypertrap", "hyperpop"]
            }
        }
        crate::WaveMood::Sad => {
            if prefer_ru {
                &["pluggnb", "грустный рэп", "cloud rap", "emo"]
            } else {
                &["pluggnb", "emo rap", "sad cloud", "ambient rap"]
            }
        }
        crate::WaveMood::Calm => {
            if prefer_ru {
                &["cloud rap", "ambient", "pluggnb", "chill"]
            } else {
                &["cloud rap", "ambient", "ethereal", "pluggnb"]
            }
        }
        crate::WaveMood::Happy => &["pluggnb", "melodic trap", "indie pop", "funk"],
        crate::WaveMood::Any => &["pluggnb", "rage", "hoodtrap", "new jazz"],
    };
    let m_term = mood_terms[(session_salt.wrapping_add(1)) % mood_terms.len()];
    push_unique(&mut out, "last_year", m_term.to_string());

    // 3. Secondary taste tag OR explicit RU underground freshman query in `last_month`.
    if prefer_ru && out.len() < 3 {
        let ru_terms = ["фрешмен", "ру рэп", "ру андеграунд", "soundcloud ru"];
        let ru_q = ru_terms[(session_salt.wrapping_add(2)) % ru_terms.len()];
        push_unique(&mut out, "last_month", ru_q.to_string());
    } else if ranked_tags.len() >= 2 && out.len() < 3 {
        let pool = ranked_tags.len().min(6);
        let idx = (session_salt + 2) % pool;
        push_unique(&mut out, "last_year", ranked_tags[idx].0.to_string());
    }

    out.truncate(3);
    out
}

/// Gentle recency adjustment based on `track.created_at` so older viral classics stop crowding out
/// fresh, relevant releases while still keeping timeless liked tracks unaffected.
fn wave_track_recency_score(track: &Track, is_liked: bool) -> i32 {
    let Some(age_days_f) = parse_track_age_days(track) else {
        return 0;
    };
    let age_days = age_days_f as i64;
    if age_days <= 180 {
        6
    } else if age_days <= 540 {
        4
    } else if age_days <= 1_095 {
        1
    } else if age_days <= 1_825 || is_liked {
        0
    } else if age_days <= 2_920 {
        -4
    } else {
        -7
    }
}

/// Personalization bonus applied during final mood-pool merging so "My Wave" stays anchored to
/// each specific user's library, WaveCharacter ("Любимое" / "Смешанное" / "Незнакомое"), and taste.
fn wave_final_personal_bonus(
    track: &Track,
    character: crate::WaveCharacter,
    is_liked: bool,
    in_library_artist: bool,
    in_graph: bool,
    in_user_artist: bool,
    profile: &WaveTasteProfile,
) -> i32 {
    let mut pts = 0i32;
    let clusters = track_artist_clusters(track);
    let max_artist_aff = clusters
        .iter()
        .filter_map(|c| profile.artist_affinity.get(c))
        .copied()
        .fold(0.0f32, f32::max);
    let min_artist_aff = clusters
        .iter()
        .filter_map(|c| profile.artist_affinity.get(c))
        .copied()
        .fold(0.0f32, f32::min);
    let artist_aff = if min_artist_aff < -0.5 {
        min_artist_aff
    } else {
        max_artist_aff
    };
    let mut tag_score = 0.0f32;
    for tok in extract_track_style_tokens(track) {
        if let Some(&w) = profile.tag_affinity.get(&tok) {
            tag_score += w.min(3.5);
        }
    }
    let tag_pts = tag_score.min(12.0).round() as i32;

    match character {
        crate::WaveCharacter::Favorite => {
            if is_liked {
                pts += 52;
            }
            if in_library_artist {
                pts += 34;
            }
            if in_graph {
                pts += 58;
            }
            if in_user_artist {
                pts += 24;
            }
            pts += (artist_aff * 3.0).clamp(-16.0, 22.0) as i32;
            pts += tag_pts;
        }
        crate::WaveCharacter::Balanced => {
            if is_liked {
                pts += 12;
            }
            if in_library_artist {
                pts += 14;
            }
            if in_graph {
                pts += 68;
            }
            if in_user_artist {
                pts += 36;
            }
            pts += (artist_aff * 1.5).clamp(-12.0, 12.0) as i32;
            pts += tag_pts;
        }
        crate::WaveCharacter::Discovery => {
            if is_liked {
                pts -= 120;
            }
            if in_graph {
                pts += 48;
            }
            if in_user_artist {
                pts += 24;
            }
            if artist_aff > 1.0 {
                pts -= (artist_aff * 2.5).min(20.0) as i32;
            }
            pts += tag_pts / 2;
        }
        crate::WaveCharacter::Freshmen => {
            if in_graph {
                pts += 18;
            }
            pts += tag_pts / 2;
            pts += freshmen_breakout_score(track, is_liked, in_library_artist, artist_aff) / 2;
        }
    }
    pts
}

/// Soft quality/trust score: rewards real tracks with healthy engagement, freshness, and verified
/// uploads; strongly penalizes zero-play spam, overly long mixes, and ancient unliked hits.
fn wave_track_quality_score(track: &Track, _mood: crate::WaveMood, is_liked: bool) -> i32 {
    let mut score = wave_track_recency_score(track, is_liked);
    if let Some(plays) = track.playback_count {
        if !is_liked {
            if plays < 500 {
                score -= 24;
            } else if plays < 2_000 {
                score -= 10;
            } else if plays >= 200_000 {
                score += 6;
            } else if plays >= 20_000 {
                score += 5;
            } else {
                score += 3;
            }
        } else if plays >= 200_000 {
            score += 5;
        } else if plays >= 20_000 {
            score += 4;
        }
        if let Some(likes) = track.likes_count
            && plays >= 1_000
            && likes.saturating_mul(100) >= plays.saturating_mul(2)
        {
            score += 4;
        }
    }
    if track.user.verified || track.publisher_metadata.is_some() {
        score += 5;
    }
    if track.duration > 420_000 && !is_liked {
        score -= 16;
    }
    // Penalize suspiciously short unverified reuploads (< 75s) unless liked.
    if track.duration > 0 && track.duration < 75_000 && !is_liked && !track.user.verified {
        score -= 8;
    }
    if !is_liked {
        let low = track.title.to_lowercase();
        // Gently push acoustic cover / alternate uploads below original releases.
        if low.contains("(acoustic)")
            || low.contains("[acoustic]")
            || low.contains("- acoustic")
            || low.contains("(акустика)")
            || low.contains("[акустика]")
        {
            score -= 18;
        }
        // Penalize SoundCloud title hashtag spam like "gethighlike420 #2k26".
        if low.split_whitespace().any(|w| {
            w.len() >= 3
                && w.starts_with('#')
                && w.chars().nth(1).is_some_and(|c| c.is_alphanumeric())
        }) {
            score -= 18;
        }
    }
    score
}

/// Universal script + metadata + artist-cluster + scene-context language check for My Wave.
/// Handles Cyrillic tracks, RU/CIS artists living abroad (e.g. Dusseldorf/Berlin/Barcelona) whose
/// track titles are in Latin (`VIP`, `Wushu`, `armani`), via bio/description Cyrillic, dynamic artist
/// clusters, or strong RU-scene bucket co-occurrence.
fn track_matches_language_with_context(
    track: &Track,
    lang: crate::WaveLanguage,
    known_ru_artists: &HashSet<String>,
) -> bool {
    track_matches_language_in_scene(track, lang, known_ru_artists, false)
}

fn track_matches_language_in_scene(
    track: &Track,
    lang: crate::WaveLanguage,
    known_ru_artists: &HashSet<String>,
    in_ru_scene_bucket: bool,
) -> bool {
    if lang == crate::WaveLanguage::All {
        return true;
    }
    let has_latin = |s: &str| s.chars().any(|c| c.is_ascii_alphabetic());
    let ru_direct = has_direct_ru_signal(track);
    let ru_by_cluster = !ru_direct
        && !known_ru_artists.is_empty()
        && track_artist_clusters(track)
            .iter()
            .any(|k| known_ru_artists.contains(k));
    match lang {
        crate::WaveLanguage::All => true,
        crate::WaveLanguage::Russian => {
            if ru_direct || ru_by_cluster {
                return true;
            }
            // Scene-graph fallback for RU artists abroad with Latin-only title & no Cyrillic bio:
            // allow if it sits inside a strongly RU-dominant related bucket and isn't clearly
            // an unrelated Anglo/global mainstream account (`US`/`GB`/`CA`/`AU`/`BR`/`JP`/`KR`).
            if in_ru_scene_bucket {
                let clearly_foreign_cc = track
                    .user
                    .country_code
                    .as_deref()
                    .map(|cc| cc.trim().to_ascii_uppercase())
                    .is_some_and(|up| {
                        matches!(up.as_str(), "US" | "GB" | "UK" | "CA" | "AU" | "BR" | "JP" | "KR")
                    });
                if !clearly_foreign_cc {
                    return true;
                }
            }
            false
        }
        crate::WaveLanguage::English => {
            if !has_non_ru_primary_signal(track) {
                return false;
            }
            has_latin(&track.title)
                || has_latin(track.user.display_name())
                || track.genre.as_deref().is_some_and(has_latin)
        }
    }
}

#[cfg(test)]
fn rank_and_interleave_wave(
    buckets: Vec<Vec<Track>>,
    excluded: &HashSet<u64>,
    likes: &HashSet<u64>,
    filter: crate::WaveFilter,
    skip_penalties: &HashMap<u64, u32>,
    target_len: usize,
) -> Vec<Track> {
    let wrapped: Vec<WaveBucket> = buckets
        .into_iter()
        .map(|tracks| WaveBucket {
            tracks,
            from_library: false,
            weight: 0,
        })
        .collect();
    let mut profile = WaveTasteProfile::default();
    for b in &wrapped {
        for t in &b.tracks {
            profile.observe_ru_signal(t);
        }
    }
    rank_and_interleave_wave_with_profile(
        &wrapped,
        excluded,
        likes,
        filter,
        skip_penalties,
        &profile,
        0,
        target_len,
        &|_| None,
        &|_| None,
        &HashMap::new(),
        0,
    )
}

/// Extracts normalized producer names from `prod.` / `prod by` / `produced by` in title.
fn extract_producer_tokens(track: &Track) -> HashSet<String> {
    let mut out = HashSet::new();
    let title = track.title.to_lowercase();
    for marker in ["prod. by ", "produced by ", "prod. ", "prod by ", "prod "] {
        if let Some((_, rest)) = title.split_once(marker) {
            let seg = rest
                .split([')', ']', '-', '–', '—', '|', '/'])
                .next()
                .unwrap_or("");
            for part in seg.split([',', '&', '+']).flat_map(|s| s.split(" x ")) {
                let clean = normalize_artist_token(part);
                if clean.len() >= 3 && clean.len() <= 24 {
                    out.insert(clean);
                }
            }
        }
    }
    out
}

/// Multi-signal similarity ranker: co-occurrence (2nd-hop), producer overlap, tags/genre,
/// language consistency, duration proximity, cached LUFS distance, reupload dedup, and artist caps.
fn rank_similar_candidates<F>(
    seed: &Track,
    hop1: &[Track],
    hop2_buckets: &[Vec<Track>],
    seed_lufs: Option<f32>,
    loudness_lookup: &F,
    target: usize,
) -> Vec<Track>
where
    F: Fn(u64) -> Option<f32>,
{
    let seed_artist = canonical_primary_artist(seed);
    let seed_prods = extract_producer_tokens(seed);
    let seed_tags: HashSet<String> = extract_track_style_tokens(seed).into_iter().collect();
    let seed_genre = seed.genre.as_deref().unwrap_or("").trim().to_lowercase();
    let seed_is_ru = has_direct_ru_signal(seed);
    let seed_title_toks = normalized_title_tokens(&seed.title);

    struct SimCand {
        track: Track,
        artist_key: String,
        title_toks: HashSet<String>,
        hits: usize,
        from_hop1: bool,
        best_rank: usize,
        score: i32,
    }

    let mut by_id: HashMap<u64, SimCand> = HashMap::new();
    for (rank, t) in hop1.iter().enumerate() {
        if t.id == 0 || t.id == seed.id || is_wave_junk_track(t, false) {
            continue;
        }
        by_id.insert(
            t.id,
            SimCand {
                artist_key: canonical_primary_artist(t),
                title_toks: normalized_title_tokens(&t.title),
                hits: 1,
                from_hop1: true,
                best_rank: rank,
                score: 0,
                track: t.clone(),
            },
        );
    }
    for bucket in hop2_buckets {
        let mut seen_in_bucket = HashSet::new();
        for (rank, t) in bucket.iter().enumerate() {
            if t.id == 0 || t.id == seed.id || is_wave_junk_track(t, false) {
                continue;
            }
            if !seen_in_bucket.insert(t.id) {
                continue;
            }
            if let Some(c) = by_id.get_mut(&t.id) {
                c.hits += 1;
                if rank < c.best_rank {
                    c.best_rank = rank;
                }
            } else {
                by_id.insert(
                    t.id,
                    SimCand {
                        artist_key: canonical_primary_artist(t),
                        title_toks: normalized_title_tokens(&t.title),
                        hits: 1,
                        from_hop1: false,
                        best_rank: rank,
                        score: 0,
                        track: t.clone(),
                    },
                );
            }
        }
    }

    let mut cands: Vec<SimCand> = by_id.into_values().collect();
    for c in &mut cands {
        let t = &c.track;
        let mut s = if c.from_hop1 { 12 } else { 0 };
        s += match c.hits {
            0 | 1 => 0,
            2 => 20,
            _ => 32,
        };
        if c.best_rank < 5 {
            s += 6;
        }
        if !seed_prods.is_empty() {
            let prods = extract_producer_tokens(t);
            let shared_p = prods.intersection(&seed_prods).count() as i32;
            s += shared_p.min(2) * 18;
        }
        let t_genre = t.genre.as_deref().unwrap_or("").trim().to_lowercase();
        if !seed_genre.is_empty() && t_genre == seed_genre {
            s += 4;
        }
        let t_tags: HashSet<String> = extract_track_style_tokens(t).into_iter().collect();
        let shared_t = t_tags.intersection(&seed_tags).count() as i32;
        s += shared_t.min(4) * 3;
        if seed_is_ru == has_direct_ru_signal(t) {
            s += 8;
        }
        if seed.duration > 30_000 && t.duration > 30_000 {
            let ratio = t.duration as f32 / seed.duration as f32;
            if (0.65..=1.35).contains(&ratio) {
                s += 5;
            }
        }
        if let (Some(a), Some(b)) = (seed_lufs, loudness_lookup(t.id)) {
            let diff = (a - b).abs();
            if diff <= 2.5 {
                s += 6;
            } else if diff > 5.5 {
                s -= 8;
            }
        }
        s += wave_track_quality_score(t, crate::WaveMood::Any, false);
        c.score = s;
    }

    cands.sort_by(|a, b| b.score.cmp(&a.score).then_with(|| a.track.id.cmp(&b.track.id)));

    let mut picked: Vec<Track> = Vec::with_capacity(target);
    let mut picked_titles: Vec<HashSet<String>> = Vec::new();
    let mut artist_counts: HashMap<String, usize> = HashMap::new();
    if !seed_title_toks.is_empty() {
        picked_titles.push(seed_title_toks);
    }

    for pass in 0..2 {
        for c in &cands {
            if picked.len() >= target {
                break;
            }
            if picked.iter().any(|p| p.id == c.track.id) {
                continue;
            }
            if !c.title_toks.is_empty()
                && picked_titles
                    .iter()
                    .any(|prev| is_near_duplicate_title(prev, &c.title_toks))
            {
                continue;
            }
            let art_count = artist_counts.get(&c.artist_key).copied().unwrap_or(0);
            let max_per_artist = if pass == 0 {
                if !seed_artist.is_empty() && c.artist_key == seed_artist {
                    0
                } else {
                    1
                }
            } else {
                2
            };
            if !c.artist_key.is_empty() && art_count >= max_per_artist {
                continue;
            }
            if !c.title_toks.is_empty() {
                picked_titles.push(c.title_toks.clone());
            }
            if !c.artist_key.is_empty() {
                *artist_counts.entry(c.artist_key.clone()).or_insert(0) += 1;
            }
            picked.push(c.track.clone());
        }
    }
    picked
}

/// Selects up to `max_seeds` representative, diverse-artist tracks from a playlist.
fn pick_playlist_rec_seeds(tracks: &[Track], max_seeds: usize) -> Vec<Track> {
    if tracks.is_empty() || max_seeds == 0 {
        return Vec::new();
    }
    let mut seeds: Vec<Track> = Vec::with_capacity(max_seeds);
    let mut seen_artists: HashSet<String> = HashSet::new();
    let mut seen_ids: HashSet<u64> = HashSet::new();

    // Sample evenly across the playlist (preferring newer/tail tracks on tie) with distinct artists.
    let step = if tracks.len() <= max_seeds {
        1
    } else {
        (tracks.len() - 1) / (max_seeds - 1).max(1)
    };
    let mut indices: Vec<usize> = (0..tracks.len()).rev().step_by(step.max(1)).collect();
    if indices.len() < tracks.len() {
        for i in (0..tracks.len()).rev() {
            if !indices.contains(&i) {
                indices.push(i);
            }
        }
    }

    for pass in 0..2 {
        for &idx in &indices {
            if seeds.len() >= max_seeds {
                break;
            }
            let t = &tracks[idx];
            if t.id == 0 || seen_ids.contains(&t.id) {
                continue;
            }
            let art = canonical_primary_artist(t);
            if pass == 0 && !art.is_empty() && !seen_artists.insert(art) {
                continue;
            }
            seen_ids.insert(t.id);
            seeds.push(t.clone());
        }
    }
    seeds
}

fn average_mood_scores(scores: &[crate::MoodScores]) -> Option<crate::MoodScores> {
    if scores.is_empty() {
        return None;
    }
    let n = scores.len() as f32;
    let mut sum = crate::MoodScores::default();
    for s in scores {
        sum.sad += s.sad;
        sum.calm += s.calm;
        sum.happy += s.happy;
        sum.energetic += s.energetic;
        sum.aggressive += s.aggressive;
    }
    Some(crate::MoodScores {
        sad: sum.sad / n,
        calm: sum.calm / n,
        happy: sum.happy / n,
        energetic: sum.energetic / n,
        aggressive: sum.aggressive / n,
    })
}

/// Returns a score bonus/penalty in `-42..=+34` measuring how closely a candidate's
/// 5-axis CLAP+E5 mood matches the playlist's average mood.
fn mood_alignment_score(a: crate::MoodScores, b: crate::MoodScores) -> i32 {
    let dist = ((a.sad - b.sad).abs()
        + (a.calm - b.calm).abs()
        + (a.happy - b.happy).abs()
        + (a.energetic - b.energetic).abs()
        + (a.aggressive - b.aggressive).abs())
        / 5.0;
    // dist ~0.0 => +34, dist ~0.30 => +9, dist >= 0.65 => strong penalty.
    ((1.0 - dist * 2.4) * 34.0).round().clamp(-42.0, 34.0) as i32
}

/// Multi-signal hybrid ranker for playlist recommendations:
/// cross-seed co-occurrence, 2nd-hop graph neighbors, CLAP+E5 playlist vibe centroids,
/// 5-axis mood alignment, user personal taste centroids, producer/style/genre overlap,
/// dominant language consistency, duration & LUFS proximity, and strict dedup/diversity.
#[allow(clippy::too_many_arguments)]
fn rank_playlist_recommendations<F>(
    seed_pool: &[Track],
    existing_playlist: &[Track],
    hop1_buckets: &[Vec<Track>],
    hop2_buckets: &[Vec<Track>],
    banned_ids: &HashSet<u64>,
    embs: &HashMap<u64, crate::CachedTrackEmbedding>,
    playlist_modes: &[Vec<f32>],
    playlist_mood: Option<crate::MoodScores>,
    user_taste_modes: &[Vec<f32>],
    playlist_lufs: Option<f32>,
    loudness_lookup: &F,
    target: usize,
) -> Vec<Track>
where
    F: Fn(u64) -> Option<f32>,
{
    // Aggregate playlist metadata signals.
    let mut pl_artist_counts: HashMap<String, usize> = HashMap::new();
    let mut pl_prods: HashSet<String> = HashSet::new();
    let mut pl_tag_counts: HashMap<String, usize> = HashMap::new();
    let mut pl_genre_counts: HashMap<String, usize> = HashMap::new();
    let mut ru_count: usize = 0;
    let mut durations: Vec<u64> = Vec::new();

    for t in seed_pool {
        let art = canonical_primary_artist(t);
        if !art.is_empty() {
            *pl_artist_counts.entry(art).or_insert(0) += 1;
        }
        pl_prods.extend(extract_producer_tokens(t));
        for tok in extract_track_style_tokens(t) {
            *pl_tag_counts.entry(tok).or_insert(0) += 1;
        }
        let g = t.genre.as_deref().unwrap_or("").trim().to_lowercase();
        if !g.is_empty() {
            *pl_genre_counts.entry(g).or_insert(0) += 1;
        }
        if has_direct_ru_signal(t) {
            ru_count += 1;
        }
        if t.duration > 30_000 {
            durations.push(t.duration);
        }
    }

    let seed_len = seed_pool.len().max(1) as f32;
    let ru_share = ru_count as f32 / seed_len;
    let dominant_genre = pl_genre_counts
        .into_iter()
        .max_by_key(|(_, c)| *c)
        .map(|(g, c)| (g, c as f32 / seed_len))
        .unwrap_or_default();
    let median_dur = if durations.is_empty() {
        0
    } else {
        durations.sort_unstable();
        durations[durations.len() / 2]
    };

    struct PlCand {
        track: Track,
        artist_key: String,
        title_toks: HashSet<String>,
        hop1_hits: usize,
        hop2_hits: usize,
        best_rank: usize,
        score: i32,
    }

    let mut by_id: HashMap<u64, PlCand> = HashMap::new();
    for bucket in hop1_buckets {
        let mut seen_b = HashSet::new();
        for (rank, t) in bucket.iter().enumerate() {
            if t.id == 0 || banned_ids.contains(&t.id) || is_wave_junk_track(t, false) {
                continue;
            }
            if !seen_b.insert(t.id) {
                continue;
            }
            let entry = by_id.entry(t.id).or_insert_with(|| PlCand {
                artist_key: canonical_primary_artist(t),
                title_toks: normalized_title_tokens(&t.title),
                hop1_hits: 0,
                hop2_hits: 0,
                best_rank: rank,
                score: 0,
                track: t.clone(),
            });
            entry.hop1_hits += 1;
            if rank < entry.best_rank {
                entry.best_rank = rank;
            }
        }
    }
    for bucket in hop2_buckets {
        let mut seen_b = HashSet::new();
        for (rank, t) in bucket.iter().enumerate() {
            if t.id == 0 || banned_ids.contains(&t.id) || is_wave_junk_track(t, false) {
                continue;
            }
            if !seen_b.insert(t.id) {
                continue;
            }
            let entry = by_id.entry(t.id).or_insert_with(|| PlCand {
                artist_key: canonical_primary_artist(t),
                title_toks: normalized_title_tokens(&t.title),
                hop1_hits: 0,
                hop2_hits: 0,
                best_rank: rank + 10,
                score: 0,
                track: t.clone(),
            });
            entry.hop2_hits += 1;
            if rank + 4 < entry.best_rank {
                entry.best_rank = rank + 4;
            }
        }
    }

    let mut cands: Vec<PlCand> = by_id.into_values().collect();
    for c in &mut cands {
        let t = &c.track;
        let mut s = 0i32;

        // 1) Cross-seed graph affinity & co-occurrence (balanced so vibe leads).
        if c.hop1_hits > 0 {
            s += 10 + ((c.hop1_hits.saturating_sub(1)).min(3) as i32) * 14;
        }
        if c.hop2_hits > 0 {
            s += (c.hop2_hits.min(2) as i32) * 8;
        }
        if c.best_rank < 5 {
            s += 5;
        }

        // 2) CLAP+E5 playlist vibe similarity calibrated to the real CLAP cone (0.70..0.95).
        if let Some(emb) = embs.get(&t.id).filter(|e| e.qvec.len() >= 256) {
            if !playlist_modes.is_empty() {
                let vibe_sim = max_taste_similarity(&emb.qvec, playlist_modes);
                if vibe_sim >= 0.80 {
                    s += ((vibe_sim - 0.80) / 0.16 * 56.0).round().clamp(0.0, 56.0) as i32;
                } else if vibe_sim >= 0.72 {
                    s += ((vibe_sim - 0.80) / 0.08 * 6.0).round().clamp(-6.0, 0.0) as i32;
                } else if vibe_sim >= 0.68 {
                    s -= 24;
                } else {
                    s -= 44;
                }
            }
            if let Some(pm) = playlist_mood {
                s += mood_alignment_score(emb.mood_scores, pm);
            }
            if !user_taste_modes.is_empty() {
                // Keep non-empty playlists faithful to THIS playlist's vibe (tiny tie-breaker only).
                let max_taste_bonus = if existing_playlist.is_empty() {
                    18.0
                } else {
                    6.0
                };
                let taste_sim = max_taste_similarity(&emb.qvec, user_taste_modes);
                if taste_sim >= 0.80 {
                    s += ((taste_sim - 0.80) / 0.16 * max_taste_bonus)
                        .round()
                        .clamp(0.0, max_taste_bonus) as i32;
                }
            }
        }

        // 3) Producer, genre, style/subgenre tags.
        if !pl_prods.is_empty() {
            let prods = extract_producer_tokens(t);
            let shared_p = prods.intersection(&pl_prods).count() as i32;
            s += shared_p.min(2) * 16;
        }
        let t_genre = t.genre.as_deref().unwrap_or("").trim().to_lowercase();
        if !dominant_genre.0.is_empty() {
            if t_genre == dominant_genre.0 {
                s += if dominant_genre.1 >= 0.45 { 10 } else { 6 };
            } else if !t_genre.is_empty() && dominant_genre.1 >= 0.55 {
                s -= 6;
            }
        }
        let mut tag_bonus = 0i32;
        for tok in extract_track_style_tokens(t) {
            if let Some(&cnt) = pl_tag_counts.get(&tok) {
                tag_bonus += if cnt >= 2 { 6 } else { 3 };
            }
        }
        s += tag_bonus.min(20);

        // 4) Dominant playlist language consistency.
        let t_is_ru = has_direct_ru_signal(t);
        if ru_share >= 0.65 {
            s += if t_is_ru { 12 } else { -14 };
        } else if ru_share <= 0.20 {
            s += if !t_is_ru { 8 } else { -12 };
        }

        // 5) Duration & cached LUFS proximity.
        if median_dur > 30_000 && t.duration > 30_000 {
            let ratio = t.duration as f32 / median_dur as f32;
            if (0.65..=1.35).contains(&ratio) {
                s += 4;
            }
        }
        if let (Some(a), Some(b)) = (playlist_lufs, loudness_lookup(t.id)) {
            let diff = (a - b).abs();
            if diff <= 2.5 {
                s += 5;
            } else if diff > 6.0 {
                s -= 7;
            }
        }

        // 6) Base quality & subtle freshness preference for artists not overly repeated.
        s += wave_track_quality_score(t, crate::WaveMood::Any, false);
        if !c.artist_key.is_empty() {
            let already = pl_artist_counts.get(&c.artist_key).copied().unwrap_or(0);
            if already >= 3 {
                s -= 12;
            } else if already >= 1 {
                s -= 3;
            }
        }

        c.score = s;
    }

    cands.sort_by(|a, b| b.score.cmp(&a.score).then_with(|| a.track.id.cmp(&b.track.id)));

    let mut picked: Vec<Track> = Vec::with_capacity(target);
    let mut picked_titles: Vec<HashSet<String>> = existing_playlist
        .iter()
        .map(|t| normalized_title_tokens(&t.title))
        .filter(|s| !s.is_empty())
        .collect();
    let mut artist_counts: HashMap<String, usize> = HashMap::new();

    for pass in 0..2 {
        for c in &cands {
            if picked.len() >= target {
                break;
            }
            if picked.iter().any(|p| p.id == c.track.id) {
                continue;
            }
            if !c.title_toks.is_empty()
                && picked_titles
                    .iter()
                    .any(|prev| is_near_duplicate_title(prev, &c.title_toks))
            {
                continue;
            }
            let art_count = artist_counts.get(&c.artist_key).copied().unwrap_or(0);
            let max_per_artist = if pass == 0 {
                let in_pl = pl_artist_counts.get(&c.artist_key).copied().unwrap_or(0);
                if !c.artist_key.is_empty() && in_pl >= 2 {
                    0
                } else {
                    1
                }
            } else {
                2
            };
            if !c.artist_key.is_empty() && art_count >= max_per_artist {
                continue;
            }
            if !c.title_toks.is_empty() {
                picked_titles.push(c.title_toks.clone());
            }
            if !c.artist_key.is_empty() {
                *artist_counts.entry(c.artist_key.clone()).or_insert(0) += 1;
            }
            picked.push(c.track.clone());
        }
    }
    picked
}

/// Re-applies artist cluster spacing after post-pick CLAP re-sorting so fan reuploads
/// of the same artist never cluster in the visible wave queue.
fn wave_track_sig(t: &Track) -> String {
    let art = canonical_primary_artist(t);
    let mut toks: Vec<String> = normalized_title_tokens(&t.title).into_iter().collect();
    toks.sort_unstable();
    format!("{art}|{}", toks.join(" "))
}

fn enforce_post_sort_artist_spacing(tracks: Vec<Track>, target_len: usize) -> Vec<Track> {
    enforce_post_sort_artist_spacing_cap(tracks, target_len, 2)
}

fn enforce_post_sort_artist_spacing_cap(
    tracks: Vec<Track>,
    target_len: usize,
    max_per_artist: usize,
) -> Vec<Track> {
    if tracks.len() <= 2 {
        return tracks;
    }
    let keys: Vec<String> = tracks
        .iter()
        .map(|t| {
            let primary = canonical_primary_artist(t);
            let skel = translit_skeleton(&primary);
            if skel.is_empty() {
                format!("u:{}", t.user.id)
            } else {
                skel
            }
        })
        .collect();
    let sigs: Vec<String> = tracks.iter().map(wave_track_sig).collect();
    let mut used = vec![false; tracks.len()];
    let mut out_idx: Vec<usize> = Vec::with_capacity(target_len.min(tracks.len()));
    let mut counts: HashMap<&str, usize> = HashMap::new();
    let mut seen_sigs: HashSet<&str> = HashSet::new();

    // Pass 1: dedup identical `(artist, title)` reuploads + max 1 per artist in first 8 slots, max `max_per_artist` overall.
    for _ in 0..tracks.len() {
        if out_idx.len() >= target_len {
            break;
        }
        let pos = out_idx.len();
        let last_key = out_idx.last().map(|&i| keys[i].as_str());
        let cap = if pos < 8 { 1 } else { max_per_artist };
        let pick = (0..tracks.len()).find(|&i| {
            if used[i] {
                return false;
            }
            let sig = sigs[i].as_str();
            if sig.len() > 2 && seen_sigs.contains(sig) {
                return false;
            }
            let k = keys[i].as_str();
            if last_key == Some(k) {
                return false;
            }
            counts.get(k).copied().unwrap_or(0) < cap
        });
        let Some(idx) = pick else {
            break;
        };
        used[idx] = true;
        if sigs[idx].len() > 2 {
            seen_sigs.insert(sigs[idx].as_str());
        }
        *counts.entry(keys[idx].as_str()).or_insert(0) += 1;
        out_idx.push(idx);
    }
    // Pass 2: fill remaining slots if strict cap left room (respecting `max_per_artist == 1` when requested).
    for i in 0..tracks.len() {
        if out_idx.len() >= target_len {
            break;
        }
        let sig = sigs[i].as_str();
        let k = keys[i].as_str();
        if max_per_artist == 1 && counts.get(k).copied().unwrap_or(0) >= 1 {
            continue;
        }
        if !used[i] && (sig.len() <= 2 || !seen_sigs.contains(sig)) {
            used[i] = true;
            if sig.len() > 2 {
                seen_sigs.insert(sig);
            }
            *counts.entry(k).or_insert(0) += 1;
            out_idx.push(i);
        }
    }
    let mut opts: Vec<Option<Track>> = tracks.into_iter().map(Some).collect();
    out_idx.into_iter().filter_map(|i| opts[i].take()).collect()
}

/// Returns true when the embedding was scored by the calibrated linear probe head (`:probe-v*`).
fn is_probe_embedding_model(model: &str) -> bool {
    model.contains(":probe-v")
}

/// Returns a verified ML mood score (`dim >= 256`), ignoring 64-d `nimbus-dsp-v2` heuristics.
fn verified_clap_mood_score(
    local_embs: &HashMap<u64, crate::CachedTrackEmbedding>,
    crowd_intel: &HashMap<u64, crate::CrowdTrackIntel>,
    track_id: u64,
    mood: crate::WaveMood,
) -> Option<f32> {
    local_embs
        .get(&track_id)
        .filter(|e| e.qvec.len() >= 256)
        .map(|e| effective_mood_score(e.mood_scores, mood))
        .or_else(|| {
            crowd_intel
                .get(&track_id)
                .filter(|c| c.emb_dim.is_some_and(|d| d >= 256))
                .and_then(|c| c.mood_scores)
                .map(|m| effective_mood_score(m, mood))
        })
}

/// Contrastive mood score derived from all 5 CLAP+E5 axes (no word dictionaries!).
/// Separates genuinely **Sad** tracks from chill/vibey/laid-back **Calm** tracks
/// (e.g. cloud-trap where `calm >> sad` or `happy > 0` routes cleanly to `Calm` instead of `Sad`).
fn effective_mood_score(ms: crate::MoodScores, mood: crate::WaveMood) -> f32 {
    let raw = match mood {
        crate::WaveMood::Sad => {
            let happy_pos = ms.happy.max(0.0);
            ms.sad
                - 0.40 * (ms.calm - ms.sad).max(0.0)
                - 0.85 * happy_pos
                - 0.55 * (ms.happy - ms.sad + 0.10).max(0.0)
                - 0.35 * (ms.energetic - ms.sad).max(0.0)
                - 0.55 * (ms.aggressive - ms.sad).max(0.0)
        }
        crate::WaveMood::Calm => {
            ms.calm + 0.12 * ms.happy.clamp(-0.2, 0.5) - 0.35 * ms.aggressive.max(0.0)
        }
        crate::WaveMood::Happy => ms.happy - 0.28 * ms.sad.max(0.0) - 0.25 * ms.aggressive.max(0.0),
        crate::WaveMood::Energetic => ms.energetic + 0.10 * ms.happy.max(0.0),
        crate::WaveMood::Aggressive => ms.aggressive - 0.25 * ms.happy.max(0.0),
        crate::WaveMood::Any => 0.0,
    };
    raw.clamp(-1.0, 1.0)
}

/// Computes exact cosine similarity between an INT8 quantized embedding and an L2-normalized f32 centroid.
fn cosine_i8_f32(qvec: &[i8], centroid: &[f32]) -> f32 {
    if qvec.is_empty() || qvec.len() != centroid.len() {
        return 0.0;
    }
    let mut dot = 0.0f32;
    let mut norm_q = 0.0f32;
    for (&q, &c) in qvec.iter().zip(centroid.iter()) {
        let qf = q as f32;
        dot += qf * c;
        norm_q += qf * qf;
    }
    if norm_q <= 1e-6 {
        return 0.0;
    }
    (dot / norm_q.sqrt()).clamp(-1.0, 1.0)
}

/// Clusters liked track INT8 embeddings into up to `max_modes` distinct L2-normalized taste centroids
/// (multi-modal `taste_modes`, avoiding one mushy average across contrasting genres).
fn build_taste_modes(liked_vecs: &[&[i8]], max_modes: usize) -> Vec<Vec<f32>> {
    if liked_vecs.is_empty() || max_modes == 0 {
        return Vec::new();
    }
    let dim = liked_vecs[0].len();
    if dim < 64 {
        return Vec::new();
    }
    // CLAP embeddings live in a tight cone (typical pairwise cos ~0.70-0.95);
    // 0.86 separates real sub-genres instead of collapsing every like into 1 average mode.
    const MERGE_THRESHOLD: f32 = 0.86;
    let mut sums: Vec<Vec<f32>> = Vec::with_capacity(max_modes);
    let mut centroids: Vec<Vec<f32>> = Vec::with_capacity(max_modes);

    for &vec in liked_vecs {
        if vec.len() != dim {
            continue;
        }
        let mut best_idx = None;
        let mut best_sim = MERGE_THRESHOLD;
        for (i, c) in centroids.iter().enumerate() {
            let s = cosine_i8_f32(vec, c);
            if s > best_sim {
                best_sim = s;
                best_idx = Some(i);
            }
        }
        let norm_v = vec
            .iter()
            .map(|&b| (b as f32) * (b as f32))
            .sum::<f32>()
            .sqrt()
            .max(1e-6);
        if let Some(idx) = best_idx {
            for (d, &b) in sums[idx].iter_mut().zip(vec.iter()) {
                *d += (b as f32) / norm_v;
            }
            let norm_c = sums[idx]
                .iter()
                .map(|x| x * x)
                .sum::<f32>()
                .sqrt()
                .max(1e-6);
            for (c, &s) in centroids[idx].iter_mut().zip(sums[idx].iter()) {
                *c = s / norm_c;
            }
        } else if centroids.len() < max_modes {
            let unit: Vec<f32> = vec.iter().map(|&b| (b as f32) / norm_v).collect();
            sums.push(unit.clone());
            centroids.push(unit);
        }
    }
    centroids
}

fn max_taste_similarity(qvec: &[i8], modes: &[Vec<f32>]) -> f32 {
    modes
        .iter()
        .map(|c| cosine_i8_f32(qvec, c))
        .fold(0.0f32, f32::max)
}

/// Scale-invariant waveform dynamics metrics derived from SoundCloud peaks.
/// Normalizes every track by its own `max_peak`, so modern loud mastering (`-6 LUFS` vs `-14 LUFS`)
/// does NOT skew quiet/dynamic vs brick-walled hype classification.
#[derive(Debug, Clone, Copy, Default)]
struct WaveformMoodMetrics {
    /// Fraction of bars below `55%` of track peak (higher = breathing room / calm / sad).
    quiet_ratio: f32,
    /// Mean absolute step between adjacent normalized bars (higher = choppy drums / aggressive).
    jump_density: f32,
    /// Composite shape energy in `0.0..=1.0` strictly invariant to overall track gain.
    energy_shape: f32,
}

fn analyze_waveform_dynamics(peaks: &[f32]) -> Option<WaveformMoodMetrics> {
    if peaks.len() < 16 {
        return None;
    }
    let max_p = peaks.iter().copied().fold(0.0f32, f32::max);
    if !max_p.is_finite() || max_p <= 1e-4 {
        return None;
    }
    let n = peaks.len() as f32;
    let mut sum = 0.0f32;
    let mut quiet = 0usize;
    let mut jump_sum = 0.0f32;
    let mut prev = (peaks[0] / max_p).clamp(0.0, 1.0);
    for &raw in peaks {
        let v = (raw / max_p).clamp(0.0, 1.0);
        sum += v;
        if v < 0.55 {
            quiet += 1;
        }
        jump_sum += (v - prev).abs();
        prev = v;
    }
    let mean = sum / n;
    let mut var_sum = 0.0f32;
    for &raw in peaks {
        let v = (raw / max_p).clamp(0.0, 1.0);
        let d = v - mean;
        var_sum += d * d;
    }
    let std_dev = (var_sum / n).sqrt();
    let quiet_ratio = quiet as f32 / n;
    let jump_density = jump_sum / (n - 1.0).max(1.0);
    // Brick-walled flat tracks: high mean, low std_dev, low quiet_ratio, choppy jumps.
    let flatness = (1.0 - (std_dev / 0.28)).clamp(0.0, 1.0);
    let density = (1.0 - quiet_ratio).clamp(0.0, 1.0);
    let choppiness = (jump_density / 0.24).clamp(0.0, 1.0);
    let energy_shape = (0.45 * density + 0.30 * flatness + 0.25 * choppiness).clamp(0.0, 1.0);
    Some(WaveformMoodMetrics {
        quiet_ratio,
        jump_density,
        energy_shape,
    })
}

/// Evaluates already-cached track lyrics against the selected mood's keywords and anti-keywords.
/// Uses bounded hit counts so one repeated chorus line helps accurately without overwhelming scoring.
fn lyrics_mood_score(raw_lyrics: &str, mood: crate::WaveMood) -> i32 {
    let kws = mood.keywords();
    let anti_kws = mood.anti_keywords();
    if (kws.is_empty() && anti_kws.is_empty()) || raw_lyrics.is_empty() {
        return 0;
    }
    let low = raw_lyrics.to_lowercase();
    let mut pos_hits = 0i32;
    let mut neg_hits = 0i32;
    for kw in kws {
        if kw.len() >= 4 && low.contains(kw) {
            pos_hits += 1;
            if pos_hits >= 5 {
                break;
            }
        }
    }
    for anti in anti_kws {
        if anti.len() >= 4 && low.contains(anti) {
            neg_hits += 1;
            if neg_hits >= 5 {
                break;
            }
        }
    }
    (pos_hits * 2) - (neg_hits * 3)
}

/// Global MMR (Maximal Marginal Relevance) ranker with collaborative co-occurrence scoring,
/// taste affinity, anti-junk quality scoring, cached lyrics & loudness mood alignment,
/// phonetic artist diversity, and near-duplicate removal.
#[allow(clippy::too_many_arguments)]
fn rank_and_interleave_wave_with_profile<F, L>(
    buckets: &[WaveBucket],
    excluded: &HashSet<u64>,
    likes: &HashSet<u64>,
    filter: crate::WaveFilter,
    skip_penalties: &HashMap<u64, u32>,
    profile: &WaveTasteProfile,
    session_salt: usize,
    target_len: usize,
    loudness_lookup: &F,
    lyrics_lookup: &L,
    growth_snapshots: &HashMap<u64, crate::TrackGrowthSnapshot>,
    growth_now_ts: i64,
) -> Vec<Track>
where
    F: Fn(u64) -> Option<f32>,
    L: Fn(u64) -> Option<String>,
{
    struct Candidate {
        track: Track,
        clusters: Vec<String>,
        title_tokens: HashSet<String>,
        non_lib_hits: usize,
        best_rank: usize,
        bucket_ids: Vec<usize>,
        bucket_weight: i32,
        from_library: bool,
        base_score: i32,
    }

    // Phase 1: Deduplicate across buckets while counting collaborative co-occurrence!
    let mut by_id: HashMap<u64, Candidate> = HashMap::new();
    for (b_idx, bucket) in buckets.iter().enumerate() {
        // Detect RU-dominant related buckets (e.g. >= 35% of tracks in this bucket have direct RU
        // signals or belong to known RU artist clusters) so RU artists abroad with Latin titles
        // (like Dusseldorf/Berlin/Barcelona) stay in the RU scene instead of getting dropped.
        let ru_scene_bucket = if filter.language == crate::WaveLanguage::Russian
            && !bucket.from_library
            && bucket.tracks.len() >= 3
        {
            let ru_hits = bucket
                .tracks
                .iter()
                .filter(|t| {
                    has_direct_ru_signal(t)
                        || track_artist_clusters(t)
                            .iter()
                            .any(|k| profile.known_ru_artists.contains(k))
                })
                .count();
            ru_hits * 100 >= bucket.tracks.len() * 35
        } else {
            false
        };
        for (rank, t) in bucket.tracks.iter().enumerate() {
            if t.id == 0 || excluded.contains(&t.id) {
                continue;
            }
            let liked = likes.contains(&t.id);
            if matches!(
                filter.character,
                crate::WaveCharacter::Discovery | crate::WaveCharacter::Freshmen
            ) && liked
            {
                continue;
            }
            if filter.character == crate::WaveCharacter::Freshmen
                && !is_freshmen_candidate_allowed(t, liked)
            {
                continue;
            }
            if filter.character == crate::WaveCharacter::Freshmen {
                let eff_aff = track_artist_clusters(t)
                    .iter()
                    .filter_map(|c| profile.artist_affinity.get(c))
                    .copied()
                    .fold(0.0f32, f32::max);
                if eff_aff > 1.2 {
                    continue;
                }
            }
            if is_wave_junk_track(t, liked) {
                continue;
            }
            if !track_matches_language_in_scene(
                t,
                filter.language,
                &profile.known_ru_artists,
                ru_scene_bucket,
            ) {
                continue;
            }
            if let Some(cand) = by_id.get_mut(&t.id) {
                if !cand.bucket_ids.contains(&b_idx) {
                    cand.bucket_ids.push(b_idx);
                    if !bucket.from_library {
                        cand.non_lib_hits += 1;
                    }
                }
                if rank < cand.best_rank {
                    cand.best_rank = rank;
                }
                cand.bucket_weight = cand.bucket_weight.max(bucket.weight);
                cand.from_library |= bucket.from_library;
            } else {
                by_id.insert(
                    t.id,
                    Candidate {
                        clusters: track_artist_clusters(t),
                        title_tokens: normalized_title_tokens(&t.title),
                        non_lib_hits: usize::from(!bucket.from_library),
                        best_rank: rank,
                        bucket_ids: vec![b_idx],
                        bucket_weight: bucket.weight,
                        from_library: bucket.from_library,
                        base_score: 0,
                        track: t.clone(),
                    },
                );
            }
        }
    }

    // Phase 2: Compute unified relevance score for every unique candidate.
    let mut candidates: Vec<Candidate> = by_id.into_values().collect();
    for cand in &mut candidates {
        let t = &cand.track;
        let liked = likes.contains(&t.id);
        let meta_mood = track_mood_score(t, filter.mood);
        let lyr_mood = if filter.mood != crate::WaveMood::Any {
            lyrics_lookup(t.id)
                .map(|txt| lyrics_mood_score(&txt, filter.mood))
                .unwrap_or(0)
        } else {
            0
        };
        let mood_raw = meta_mood + lyr_mood;
        let mut score = if filter.mood != crate::WaveMood::Any {
            if mood_raw > 0 {
                // Strong positive mood tier while staying inside the user's real scene/quality graph.
                40 + mood_raw * 7
            } else if mood_raw < 0 {
                // Hard-suppress tracks whose metadata or lyrics clash with the requested mood.
                -100 + mood_raw * 6
            } else {
                // Neutral trails confirmed matches without disappearing when mood tags are sparse.
                -10
            }
        } else {
            0
        };

        // Gentle loudness tie-breaker (softened so modern loud mastering at -8 LUFS
        // never unfairly buries a sad/calm ballad — shape/dynamics handle that better!).
        if let Some(lufs) = loudness_lookup(t.id) {
            match filter.mood {
                crate::WaveMood::Aggressive | crate::WaveMood::Energetic => {
                    if lufs > -9.0 {
                        score += 4;
                    } else if lufs < -16.0 {
                        score -= 6;
                    }
                }
                crate::WaveMood::Calm => {
                    if lufs < -13.5 {
                        score += 6;
                    } else if lufs > -6.5 {
                        score -= 6;
                    }
                }
                crate::WaveMood::Sad if lufs < -13.0 => {
                    score += 4;
                }
                _ => {}
            }
        }

        // Collaborative co-occurrence boost: appearing across multiple seeds is a gold relevance signal.
        score += match cand.non_lib_hits {
            0 | 1 => 0,
            2 => 14,
            3 => 26,
            _ => 34,
        };

        // Top positions in SoundCloud `/related` are markedly higher relevance than tail entries.
        if !cand.from_library {
            if cand.best_rank < 3 {
                score += 8;
            } else if cand.best_rank < 8 {
                score += 4;
            }
        }
        score += cand.bucket_weight;

        // User taste profile: genre/tag affinity + artist affinity shaped by WaveCharacter.
        let mut tag_score = 0.0f32;
        for tok in extract_track_style_tokens(t) {
            if let Some(&w) = profile.tag_affinity.get(&tok) {
                tag_score += w.min(3.5);
            }
        }
        score += tag_score.min(10.0) as i32;

        let max_artist_aff = cand
            .clusters
            .iter()
            .filter_map(|c| profile.artist_affinity.get(c))
            .copied()
            .fold(0.0f32, f32::max);
        let min_artist_aff = cand
            .clusters
            .iter()
            .filter_map(|c| profile.artist_affinity.get(c))
            .copied()
            .fold(0.0f32, f32::min);
        let eff_aff = if min_artist_aff < -0.5 {
            min_artist_aff
        } else {
            max_artist_aff
        };

        // Quality / engagement / anti-fan-edit score (Freshmen uses breakout/velocity + observed growth delta).
        if filter.character == crate::WaveCharacter::Freshmen {
            let known_artist = eff_aff > 1.2;
            score += freshmen_breakout_score_with_growth(
                t,
                liked,
                known_artist,
                eff_aff,
                growth_snapshots.get(&t.id),
                growth_now_ts,
            );
        } else {
            score += wave_track_quality_score(t, filter.mood, liked);
        }

        match filter.character {
            crate::WaveCharacter::Favorite => {
                // Keep Favorite strongly prioritized even when a mood filter is active,
                // so "Любимое · Грустное" plays the user's own tracks/artists instead of strangers.
                let fav_boost = if filter.mood == crate::WaveMood::Any {
                    30
                } else {
                    22
                };
                if liked {
                    score += fav_boost;
                }
                score += (eff_aff * 2.5).clamp(-12.0, 18.0) as i32;
            }
            crate::WaveCharacter::Balanced => {
                if liked {
                    score += 4;
                }
                score += (eff_aff * 1.1).clamp(-10.0, 8.0) as i32;
            }
            crate::WaveCharacter::Discovery => {
                if liked {
                    score -= 100;
                }
                if eff_aff > 1.0 {
                    // Gently deprioritize already-familiar artists so Discovery brings real new voices!
                    score -= (eff_aff * 2.2).min(16.0) as i32;
                } else if cand.non_lib_hits >= 2 {
                    // Unknown artist endorsed by multiple seeds = prime discovery!
                    score += 10;
                }
            }
            crate::WaveCharacter::Freshmen => {
                // Freshmen scoring is already applied above via `freshmen_breakout_score`;
                // reward multi-seed co-occurrence gently when an unknown artist is endorsed by >= 2 seeds.
                if cand.non_lib_hits >= 2 && eff_aff <= 1.0 {
                    score += 6;
                }
            }
        }

        // Skip penalties: apply both exact uploader ID and phonetic artist cluster penalties.
        let id_penalty = skip_penalties.get(&t.user.id).copied().unwrap_or(0) as i32;
        let cluster_penalty = cand
            .clusters
            .iter()
            .filter_map(|c| profile.skipped_artist_clusters.get(c))
            .copied()
            .max()
            .unwrap_or(0) as i32;
        score -= id_penalty * 12 + cluster_penalty * 10;

        // Freshness jitter (0..=11) mixes equal-tier candidates across waves so the exact
        // same top-10 tracks don't dominate every launch while preserving mood & quality tiers.
        let mix = (t.id as usize)
            .wrapping_mul(0x9E37_79B9)
            .wrapping_add(session_salt)
            ^ ((t.id as usize) >> 5);
        let jitter = (mix % 12) as i32;
        cand.base_score = score + jitter;
    }

    // Sort highest base_score first (deterministic tie-break by track id).
    candidates.sort_by(|a, b| b.base_score.cmp(&a.base_score).then_with(|| a.track.id.cmp(&b.track.id)));

    // Phase 3: Iterative MMR selection — always picks the best remaining track while enforcing
    // artist diversity, title deduplication, bucket variety, and balanced favorite pacing.
    let mut picked: Vec<Track> = Vec::with_capacity(target_len);
    let mut picked_clusters: Vec<Vec<String>> = Vec::with_capacity(target_len);
    let mut picked_titles: Vec<HashSet<String>> = Vec::with_capacity(target_len);
    let mut used = vec![false; candidates.len()];
    let mut last_primary_bucket: Option<usize> = None;
    let mut consecutive_liked: usize = 0;

    let select_pass = |allow_recent_artist: bool,
                           picked: &mut Vec<Track>,
                           picked_clusters: &mut Vec<Vec<String>>,
                           picked_titles: &mut Vec<HashSet<String>>,
                           used: &mut [bool],
                           last_primary_bucket: &mut Option<usize>,
                           consecutive_liked: &mut usize| {
        while picked.len() < target_len {
            let mut best_idx: Option<usize> = None;
            let mut best_eff = i32::MIN;
            for (idx, cand) in candidates.iter().enumerate() {
                if used[idx] {
                    continue;
                }
                // Near-duplicate title guard (catches slowed/reverb/fan reposts of the same song).
                if !cand.title_tokens.is_empty()
                    && picked_titles
                        .iter()
                        .any(|prev| is_near_duplicate_title(prev, &cand.title_tokens))
                {
                    used[idx] = true;
                    continue;
                }
                let max_per_artist = if filter.character == crate::WaveCharacter::Freshmen {
                    1
                } else {
                    2
                };
                let total_matches = picked_clusters
                    .iter()
                    .filter(|prev| clusters_overlap(prev, &cand.clusters))
                    .count();
                if total_matches >= max_per_artist {
                    used[idx] = true;
                    continue;
                }
                let adjacent_clash = picked_clusters
                    .last()
                    .is_some_and(|prev| clusters_overlap(prev, &cand.clusters));
                if adjacent_clash {
                    continue;
                }
                if !allow_recent_artist {
                    let recent_clash = picked_clusters
                        .iter()
                        .rev()
                        .take(6)
                        .any(|prev| clusters_overlap(prev, &cand.clusters));
                    if recent_clash {
                        continue;
                    }
                }

                let mut eff = cand.base_score;
                // Softly encourage alternating across different seed branches without sacrificing quality.
                if let Some(prev_b) = *last_primary_bucket
                    && cand.bucket_ids.len() == 1
                    && cand.bucket_ids[0] == prev_b
                {
                    eff -= 7;
                }
                // In Balanced mode, pace liked tracks so familiar & fresh tracks weave organically.
                let is_liked = likes.contains(&cand.track.id);
                if filter.character == crate::WaveCharacter::Balanced
                    && is_liked
                    && *consecutive_liked >= 2
                {
                    eff -= 14;
                }
                if eff > best_eff {
                    best_eff = eff;
                    best_idx = Some(idx);
                }
            }

            let Some(chosen) = best_idx else {
                break;
            };
            used[chosen] = true;
            let cand = &candidates[chosen];
            if likes.contains(&cand.track.id) {
                *consecutive_liked += 1;
            } else {
                *consecutive_liked = 0;
            }
            *last_primary_bucket = cand.bucket_ids.first().copied();
            picked_clusters.push(cand.clusters.clone());
            if !cand.title_tokens.is_empty() {
                picked_titles.push(cand.title_tokens.clone());
            }
            picked.push(cand.track.clone());
        }
    };

    select_pass(
        false,
        &mut picked,
        &mut picked_clusters,
        &mut picked_titles,
        &mut used,
        &mut last_primary_bucket,
        &mut consecutive_liked,
    );
    if picked.len() < target_len {
        select_pass(
            true,
            &mut picked,
            &mut picked_clusters,
            &mut picked_titles,
            &mut used,
            &mut last_primary_bucket,
            &mut consecutive_liked,
        );
    }
    picked
}

/// Typed outcome for confirmed vs rejected vs uncertain server mutations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MutationOutcome<T> {
    Confirmed(T),
    Rejected(String),
    Uncertain(String),
}

/// Checks whether a first-page likes snapshot can validly confirm a like/unlike after a network drop.
/// - For `desired_like == true`, presence on page 1 confirms the like succeeded (`Some(true)`).
/// - For `desired_like == false`, absence on a full page (`len >= page_limit`) returns `None` (uncertain!)
///   so an unconfirmed DELETE for the 31st+ like is NEVER falsely recorded as unliked.
pub fn can_confirm_like_from_first_page(
    first_page_ids: &[u64],
    page_limit: usize,
    track_id: u64,
    desired_like: bool,
) -> Option<bool> {
    let found = first_page_ids.contains(&track_id);
    if desired_like {
        found.then_some(true)
    } else if found {
        Some(false)
    } else if first_page_ids.len() < page_limit {
        Some(true)
    } else {
        None
    }
}
