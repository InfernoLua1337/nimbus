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
                seed_ids.iter().zip(related_batches.into_iter()).enumerate()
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
        if filter.character == crate::WaveCharacter::Discovery {
            excluded.extend(likes.iter().copied());
        }

        let blocklist = self.storage.load_blocklist();
        let my_id = self.current_profile().map(|p| p.id).unwrap_or(0);
        let session_salt = (chrono::Utc::now().timestamp().unsigned_abs() as usize)
            .wrapping_mul(2_654_435_761);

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
            } else {
                self.get_user_likes(my_id, 60).await.unwrap_or_default()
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
                hop1_ranked.sort_by(|a, b| b.0.cmp(&a.0));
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
            // plus artist affinity + fresh session rotation.
            let mut scored_lib_seeds: Vec<(i32, &Track)> = library_tracks
                .iter()
                .filter(|t| !hidden.contains(&t.id))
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
                    // Controlled rotation jitter so consecutive wave starts pick fresh seeds from the top tier.
                    let jitter =
                        ((t.id as usize).wrapping_mul(31).wrapping_add(session_salt) % 13) as i32;
                    (s + jitter, t)
                })
                .collect();
            scored_lib_seeds.sort_by(|a, b| b.0.cmp(&a.0));

            // 1. Up to 5 filter-aligned seeds from likes & playlists (different artists).
            for (_, t) in &scored_lib_seeds {
                if used_seeds.len() >= 5 {
                    break;
                }
                let key = canonical_primary_artist(t);
                push_unique_seed(t.id, &key, &mut used_seeds, &mut seed_artist_seen);
            }

            // 2. Up to 2 well-listened recent tracks from history (different artists).
            let hist_target = (used_seeds.len() + 2).min(7);
            for row in history.iter().take(60) {
                if used_seeds.len() >= hist_target {
                    break;
                }
                if row.listened_ms >= 45_000 && !hidden.contains(&row.track_id) {
                    let key = normalize_artist_token(&row.artist);
                    if profile.skipped_artist_clusters.get(&key).copied().unwrap_or(0) == 0 {
                        push_unique_seed(row.track_id, &key, &mut used_seeds, &mut seed_artist_seen);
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
                if !clean.is_empty() {
                    buckets.push(WaveBucket {
                        tracks: clean,
                        from_library: false,
                        weight: 0,
                    });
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
                        36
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

        let loudness = |track_id: u64| {
            self.storage
                .get_track_loudness(track_id)
                .map(|l| l.integrated_lufs)
        };

        let mut picked = rank_and_interleave_wave_with_profile(
            &buckets,
            &excluded,
            &likes,
            filter,
            skip_penalties,
            &profile,
            session_salt,
            TARGET_LEN,
            &loudness,
        );

        // If strict `seen` history starved the wave, relax `seen` (keep `hidden` + explicit seed)
        // instead of dumping unrelated global trending charts!
        if picked.len() < 8 {
            let mut relaxed_excluded = hidden.clone();
            if let Some(sid) = explicit_seed {
                relaxed_excluded.insert(sid);
            }
            if filter.character == crate::WaveCharacter::Discovery {
                relaxed_excluded.extend(likes.iter().copied());
            }
            for t in &picked {
                relaxed_excluded.insert(t.id);
            }
            let extra = rank_and_interleave_wave_with_profile(
                &buckets,
                &relaxed_excluded,
                &likes,
                filter,
                skip_penalties,
                &profile,
                session_salt.wrapping_add(7),
                TARGET_LEN.saturating_sub(picked.len()),
                &loudness,
            );
            picked.extend(extra);
        }

        if picked.is_empty() {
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
                    if t.id != 0 && !t.is_geo_blocked() && !blocklist.is_track_blocked(&t) {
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
    if has_long_run && (outside_meaningful_count < 4 || outside_meaningful_distinct.len() < 3) {
        return true;
    }

    false
}

#[cfg(test)]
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
            mk(1, 10, "ambient", "sleep calm", "Midnight Rain (slowed + reverb)", 600_000),
            mk(2, 20, "lofi", "study chill piano", "Soft Coffee Beats", 210_000),
            mk(3, 30, "rage", "opium heavy distorted", "DESTROY IT (BASS BOOSTED)", 145_000),
            mk(4, 40, "phonk", "hard bass", "Дрилл мясо (sped up)", 130_000),
            mk(5, 50, "acoustic", "ballad sad", "Спокойный медляк", 240_000),
            mk(6, 60, "drill", "mosh banger", "RAGE MODE", 110_000),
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
            6,
        );
        let top_ids: Vec<u64> = out.iter().take(3).map(|t| t.id).collect();
        assert!(
            top_ids.iter().all(|id| matches!(id, 3 | 4 | 6)),
            "expected rage/phonk/drill in top 3, got {top_ids:?}"
        );
        let bottom_ids: Vec<u64> = out.iter().skip(3).map(|t| t.id).collect();
        assert!(
            bottom_ids.iter().all(|id| matches!(id, 1 | 2 | 5)),
            "expected slowed/lofi/ambient in bottom 3, got {bottom_ids:?}"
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
        let anti_mood = mk(103, 13, "ChillGuy", "Rainy Sleep (slowed + reverb)", "ambient");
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

/// Filters out obvious SoundCloud spam/junk (beat leases, podcasts, snippets, full-album rips)
/// while always sparing tracks the user explicitly liked.
fn is_wave_junk_track(track: &Track, is_liked: bool) -> bool {
    if is_liked {
        return false;
    }
    if track.duration > 0 && (track.duration < 45_000 || track.duration > 720_000) {
        return true;
    }
    let title = track.title.to_lowercase();
    let genre = track.genre.as_deref().unwrap_or("").to_lowercase();
    for junk in [
        "type beat",
        "free beat",
        "free for profit",
        "buy 1 get",
        "[free]",
        "(free)",
        "karaoke",
        "8d audio",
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
    ] {
        if title.contains(junk) || genre.contains(junk) {
            return true;
        }
    }
    false
}

/// Soft quality/trust score: rewards real tracks with healthy engagement and verified/official uploads,
/// gently penalizes zero-play spam, overly long mixes, and unsolicited fan edits (`sped up` / `nightcore`).
fn wave_track_quality_score(track: &Track, mood: crate::WaveMood, is_liked: bool) -> i32 {
    let mut score = 0i32;
    if let Some(plays) = track.playback_count {
        if plays < 300 && !is_liked {
            score -= 10;
        } else if plays >= 200_000 {
            score += 8;
        } else if plays >= 20_000 {
            score += 6;
        } else if plays >= 2_000 {
            score += 3;
        }
        if let Some(likes) = track.likes_count
            && plays >= 1_000
            && likes.saturating_mul(100) >= plays.saturating_mul(2)
        {
            score += 4;
        }
    }
    if track.user.verified || track.publisher_metadata.is_some() {
        score += 3;
    }
    if track.duration > 420_000 && !is_liked {
        score -= 14;
    }
    let title = track.title.to_lowercase();
    if !is_liked {
        for edit in ["nightcore", "bass boosted", "8d ", "sped up", "speed up"] {
            if title.contains(edit) {
                score -= 6;
                break;
            }
        }
        if mood != crate::WaveMood::Sad && (title.contains("slowed") || title.contains("reverb")) {
            score -= 6;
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
    )
}

/// Global MMR (Maximal Marginal Relevance) ranker with collaborative co-occurrence scoring,
/// taste affinity, anti-junk quality scoring, phonetic artist diversity, and near-duplicate removal.
#[allow(clippy::too_many_arguments)]
fn rank_and_interleave_wave_with_profile<F>(
    buckets: &[WaveBucket],
    excluded: &HashSet<u64>,
    likes: &HashSet<u64>,
    filter: crate::WaveFilter,
    skip_penalties: &HashMap<u64, u32>,
    profile: &WaveTasteProfile,
    session_salt: usize,
    target_len: usize,
    loudness_lookup: &F,
) -> Vec<Track>
where
    F: Fn(u64) -> Option<f32>,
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
            if filter.character == crate::WaveCharacter::Discovery && liked {
                continue;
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
        let mood_raw = track_mood_score(t, filter.mood);
        let mut score = mood_raw * 6;
        if filter.mood != crate::WaveMood::Any && mood_raw < 0 {
            // Strongly push anti-mood tracks to the very bottom so they never sneak into the top.
            score -= 24;
        }

        // Loudness alignment when local LUFS measurement is cached.
        if let Some(lufs) = loudness_lookup(t.id) {
            match filter.mood {
                crate::WaveMood::Aggressive => {
                    if lufs > -9.5 {
                        score += 4;
                    } else if lufs < -14.5 {
                        score -= 4;
                    }
                }
                crate::WaveMood::Calm => {
                    if lufs < -13.5 {
                        score += 4;
                    } else if lufs > -8.0 {
                        score -= 4;
                    }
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

        // Quality / engagement / anti-fan-edit score.
        score += wave_track_quality_score(t, filter.mood, liked);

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

        match filter.character {
            crate::WaveCharacter::Favorite => {
                if liked {
                    score += 26;
                }
                score += (eff_aff * 2.0).clamp(-12.0, 12.0) as i32;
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

        // Subtle deterministic freshness tie-breaker (0..=3) so equal tracks stay lively across refreshes.
        let jitter =
            ((t.id as usize).wrapping_mul(17).wrapping_add(session_salt) % 4) as i32;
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
                let total_matches = picked_clusters
                    .iter()
                    .filter(|prev| clusters_overlap(prev, &cand.clusters))
                    .count();
                if total_matches >= 2 {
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
