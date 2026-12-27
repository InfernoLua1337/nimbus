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

#[derive(Debug)]
pub struct SecurityChallenge {
    pub operation: MutationOp,
}

impl fmt::Display for SecurityChallenge {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "SoundCloud запросил проверку безопасности (CAPTCHA) при операции «{}»", self.operation.label_ru())
    }
}

impl std::error::Error for SecurityChallenge {}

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

fn is_confirmed_security_challenge(body_lower: &str) -> bool {
    body_lower.contains("captcha-delivery")
        || body_lower.contains("geo.captcha")
        || body_lower.contains("datadome")
        || body_lower.contains("challenge-platform")
        || body_lower.contains("cf-chl")
        || body_lower.contains("g-recaptcha")
        || body_lower.contains("hcaptcha")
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
    if (!resp.status.is_success() || looks_like_html(content_type, &resp.body))
        && is_confirmed_security_challenge(&String::from_utf8_lossy(&resp.body).to_ascii_lowercase())
    {
        return Err(SecurityChallenge { operation: op }.into());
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
                    "SoundCloud отклонил операцию «{label}» (HTTP 403 Forbidden — нет прав доступа или ограничение API, без подтверждённой CAPTCHA)."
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

/// Высокоуровневый клиент SoundCloud API v2 поверх анти-блок ядра `rc-net`
/// со встроенной вырезкой рекламы, промо-постов и локальным дисковым кэшированием.
pub struct SoundCloudApi {
    net: Arc<NetClient>,
    storage: Arc<Storage>,
    client_id: RwLock<String>,
    client_id_refresh: Mutex<Option<RecentClientIdRefresh>>,
    playlist_edits: [Mutex<()>; 32],
    session_epoch: parking_lot::Mutex<u64>,
    oauth_token: RwLock<Option<String>>,
    profile: RwLock<Option<UserProfile>>,
    refresh_session: RwLock<Option<crate::oauth::RefreshSession>>,
    refresh_gate: Mutex<()>,
}

impl SoundCloudApi {
    pub fn new(net: Arc<NetClient>, storage: Arc<Storage>) -> Arc<Self> {
        let cached_cid = storage.load_client_id().unwrap_or_default();
        let cached_token = storage.load_oauth_token();
        let cached_profile = cached_token
            .as_ref()
            .and_then(|_| storage.get_json::<UserProfile>("cached_profile"));

        let refresh_session = cached_token
            .as_ref()
            .and_then(|_| storage.load_refresh_session());
        Arc::new(Self {
            net,
            storage,
            client_id: RwLock::new(cached_cid),
            client_id_refresh: Mutex::new(None),
            playlist_edits: std::array::from_fn(|_| Mutex::new(())),
            session_epoch: parking_lot::Mutex::new(0),
            oauth_token: RwLock::new(cached_token),
            profile: RwLock::new(cached_profile),
            refresh_session: RwLock::new(refresh_session),
            refresh_gate: Mutex::new(()),
        })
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
                && recent.at.elapsed() < Duration::from_secs(5)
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
            let response = self.net.get_bytes(url.as_str(), &[
                ("Authorization", &authorization), ("Accept", "application/json"),
            ]).await?;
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
        let cid = self.ensure_client_id().await?;
        anyhow::ensure!(self.session_generation() == generation, "Аккаунт изменился");
        let url = with_client_id(full.clone(), &cid);
        let mut headers: Vec<(&str, &str)> = vec![
            ("Accept", "application/json, text/javascript, */*; q=0.01"),
            ("Origin", "https://soundcloud.com"),
            ("Referer", "https://soundcloud.com/"),
        ];
        if let Some(ref a) = auth {
            headers.push(("Authorization", a.as_str()));
        }

        let resp = self.net.get_bytes(url.as_str(), &headers).await?;
        anyhow::ensure!(self.session_generation() == generation, "Аккаунт изменился");
        if resp.status.as_u16() == 401 || resp.status.as_u16() == 403 {
            // Пробуем обновить client_id 1 раз
            if let Ok(new_cid) = self.refresh_client_id(Some(&cid)).await {
                anyhow::ensure!(self.session_generation() == generation, "Аккаунт изменился");
                let retry_url = with_client_id(full, &new_cid);
                let retry = self.net.get_bytes(retry_url.as_str(), &headers).await?;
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
            let cid = self.ensure_client_id().await?;
            anyhow::ensure!(*self.session_epoch.lock() == epoch, "Аккаунт изменился");
            with_client_id(full, &cid)
        };
        let body_bytes = match json_body {
            Some(v) => Some(Bytes::from(serde_json::to_vec(&v)?)),
            None => None,
        };
        let mut headers: Vec<(&str, &str)> = vec![
            ("Authorization", auth.as_str()),
            ("Accept", "application/json, text/javascript, */*; q=0.01"),
            ("Origin", "https://soundcloud.com"),
            ("Referer", "https://soundcloud.com/"),
            ("Sec-Fetch-Site", "same-site"),
            ("Sec-Fetch-Mode", "cors"),
            ("Sec-Fetch-Dest", "empty"),
        ];
        if body_bytes.is_some() {
            headers.push(("Content-Type", "application/json"));
        }

        // Never blindly retry POST/PUT/DELETE on network disconnect (unknown server outcome).
        let resp = self
            .net
            .request(method, url.as_str(), &headers, body_bytes)
            .await
            .map_err(|e| {
                let cat = rc_net::classify_network_error(&format!("{e:#}"));
                anyhow!("Сетевой сбой ({cat}) при операции «{}»: {e:#}", op.label_ru())
            })?;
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
        let cid = self
            .ensure_client_id()
            .await
            .map_err(|e| SessionVerifyError::Transient(e.to_string()))?;
        let full =
            official_api_url("/me").map_err(|e| SessionVerifyError::Transient(e.to_string()))?;
        let url = with_client_id(full.clone(), &cid);
        let headers = [
            ("Authorization", auth.as_str()),
            ("Accept", "application/json, text/javascript, */*; q=0.01"),
            ("Origin", "https://soundcloud.com"),
            ("Referer", "https://soundcloud.com/"),
        ];

        let resp = self
            .net
            .get_bytes(url.as_str(), &headers)
            .await
            .map_err(|e| SessionVerifyError::Transient(e.to_string()))?;

        let final_resp = if resp.status.as_u16() == 401 {
            match self.refresh_client_id(Some(&cid)).await {
                Ok(new_cid) => {
                    let retry_url = with_client_id(full, &new_cid);
                    let retry = self
                        .net
                        .get_bytes(retry_url.as_str(), &headers)
                        .await
                        .map_err(|e| SessionVerifyError::Transient(e.to_string()))?;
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

    /// Автоматически подхватывает активный аккаунт SoundCloud (`oauth_token`) из установленных
    /// браузеров Windows (Firefox/Zen/LibreWolf/Waterfox/Floorp, Chrome/Edge/Yandex/Opera/Brave/Vivaldi).
    pub async fn login_from_installed_browsers<S>(
        &self,
        mut on_stage: S,
    ) -> Result<(UserProfile, String)>
    where
        S: FnMut(auth::BrowserLoginStage),
    {
        let generation = *self.session_epoch.lock();
        on_stage(auth::BrowserLoginStage::ScanningBrowsers);
        let scan = tokio::task::spawn_blocking(auth::scan_browser_soundcloud_cookies)
            .await
            .context("Не удалось просканировать профили браузеров")?;
        anyhow::ensure!(*self.session_epoch.lock() == generation, "Вход отменён");

        let mut last_err: Option<anyhow::Error> = None;
        for cand in scan.candidates {
            anyhow::ensure!(*self.session_epoch.lock() == generation, "Вход отменён");
            on_stage(auth::BrowserLoginStage::ImportingFromBrowser(
                cand.browser.clone(),
            ));
            match tokio::time::timeout(
                std::time::Duration::from_secs(45),
                self.login_with_token(&cand.token),
            )
            .await
            {
                Ok(Ok(profile)) => return Ok((profile, cand.browser)),
                Ok(Err(err)) => {
                    last_err = Some(err);
                }
                Err(_) => {
                    last_err = Some(anyhow!(
                        "Таймаут проверки сессии из {} (45 с). Проверь настройки обхода/прокси.",
                        cand.browser
                    ));
                }
            }
        }

        if let Some(err) = last_err {
            return Err(err);
        }
        if !scan.app_bound_browsers.is_empty() {
            let list = scan.app_bound_browsers.join(", ");
            anyhow::bail!(
                "В {list} найдена сессия SoundCloud, но защищена системным шифрованием браузера (v20). Войди через кнопки Continue выше (откроется окно с обходом) или вставь cookie вручную."
            );
        }
        if !scan.locked_browsers.is_empty() {
            let list = scan.locked_browsers.join(", ");
            anyhow::bail!(
                "База cookie {list} заблокирована открытым браузером. Закрой {list} на секунду и нажми «Автоподхват» ещё раз, либо войди через кнопки выше."
            );
        }
        anyhow::bail!(
            "Активная сессия SoundCloud в браузерах не найдена. Войди через кнопки Continue выше или по cookie."
        )
    }

    /// Вход по введённому токену с локальной проверкой формата, проверкой на сервере и сохранением в Windows DPAPI.
    pub async fn login_with_token(&self, raw_input: &str) -> Result<UserProfile> {
        // Validate token format locally BEFORE hitting soundcloud.com for client_id.
        let parsed_token = auth::parse_oauth_token_input(raw_input).ok_or_else(|| {
            anyhow!("Введённая строка не похожа на токен SoundCloud (проверь формат токена)")
        })?;
        let generation = *self.session_epoch.lock();
        let cid = self.ensure_client_id().await?;
        let (token, profile) = auth::verify_token(
            &self.net,
            &parsed_token,
            &cid,
            self.refresh_client_id(Some(&cid)),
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

        if let Ok(val) = self
            .get_api_value("/mixed-selections?variant_ids=&limit=12")
            .await
            && let Some(collection) = val.get("collection").and_then(|c| c.as_array())
        {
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
                                && let Some(raw_id) = item_val.get("id").and_then(|v| v.as_str()).map(str::to_owned)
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

        // Добавляем полку актуальных трендов / чартов
        if let Ok(charts) = self
            .get_public_api_value(
                "/charts?kind=trending&genre=soundcloud%3Agenres%3Aall-music&limit=25",
            )
            .await
        {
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

        // Персональные подборки под стиль любимой музыки (из истории прослушиваний и лайков)
        let mut seed_ids: Vec<(u64, String)> = Vec::new();
        let history_rows = self.storage.list_play_history();
        let mut seen_seed = HashSet::new();
        for row in history_rows.iter().take(25) {
            if row.track_id != 0
                && (row.track_id & 0x8000_0000_0000_0000) == 0
                && seen_seed.insert(row.track_id)
            {
                seed_ids.push((row.track_id, format!("{} — {}", row.artist, row.title)));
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
        let mutation_result: Result<()> = if self.has_refresh_session() {
            let method = if like { Method::POST } else { Method::DELETE };
            self.mutate_api_json(op, method, &format!("/likes/tracks/soundcloud:tracks:{track_id}"), None, true)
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
        };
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
        self.resolve_stream_candidates_inner(track, use_data_saver, true).await
    }

    async fn resolve_stream_candidates_inner(
        &self,
        track: &Track,
        use_data_saver: bool,
        force_refresh: bool,
    ) -> Result<Vec<(String, bool, String)>> {
        self.refresh_if_needed(None).await?;
        let (generation, auth) = {
            let generation = self.session_epoch.lock();
            (*generation, self.auth_header_value())
        };
        if self.has_refresh_session() && track.id != 0 && !track.is_geo_blocked()
            && let Ok(streams_val) = tokio::time::timeout(
                std::time::Duration::from_secs(12),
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

        let cid = self.ensure_client_id().await?;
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
                let req_url = official_api_url(&transcoding.url).map(|url| {
                    let mut req_url = with_client_id(url, &cid);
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

    /// Загружает тайм-комментарии на звуковой волне трека (отсортированы по миллисекундам).
    pub async fn fetch_track_comments(
        &self,
        track_id: u64,
        limit: usize,
    ) -> Result<Vec<TrackComment>> {
        let val = self
            .get_api_value(&format!(
                "/tracks/{track_id}/comments?threaded=0&filter_replies=1&limit={limit}"
            ))
            .await?;
        let mut comments = Vec::new();
        if let Some(coll) = val.get("collection").and_then(|c| c.as_array()) {
            for item in coll {
                let id = item.get("id").and_then(|v| v.as_u64()).unwrap_or(0);
                let body = item
                    .get("body")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim()
                    .to_string();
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
                if !body.is_empty() {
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
        }
        comments.sort_by_key(|c| c.timestamp_ms);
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

    /// Fetches related tracks for endless Auto-Radio when queue finishes (ad/promo filtered).
    pub async fn get_related_tracks(&self, track_id: u64, limit: usize) -> Result<Vec<Track>> {
        let val = self
            .get_api_value(&format!(
                "/tracks/{track_id}/related?limit={}&linked_partitioning=1",
                limit.clamp(5, 30)
            ))
            .await?;
        let mut tracks = Vec::new();
        if let Some(arr) = val.get("collection").and_then(|v| v.as_array()) {
            for item in arr {
                if is_ad_or_promoted(item) {
                    continue;
                }
                if let Ok(tr) = serde_json::from_value::<Track>(item.clone())
                    && tr.id != track_id
                {
                    tracks.push(tr);
                }
            }
        }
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

    /// Загружает недавние лайки и треки друга (активность друзей).
    pub async fn get_friend_activity(&self, friend_id: u64) -> Result<Vec<Track>> {
        let u_likes = format!("/users/{friend_id}/track_likes?limit=15");
        let u_tracks = format!("/users/{friend_id}/tracks?limit=10");
        let (likes_v, tracks_v) =
            tokio::join!(self.get_api_value(&u_likes), self.get_api_value(&u_tracks));
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        for res in [likes_v, tracks_v] {
            if let Ok(v) = res
                && let Some(arr) = v.get("collection").and_then(|c| c.as_array())
            {
                for entry in arr {
                    let tr_val = entry.get("track").unwrap_or(entry);
                    if let Ok(t) = serde_json::from_value::<Track>(tr_val.clone())
                        && t.id != 0
                        && !t.title.is_empty()
                        && seen.insert(t.id)
                    {
                        out.push(t);
                    }
                }
            }
        }
        Ok(out)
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

    /// Smart Yandex-Music-style "Моя волна" generator:
    /// - parallel multi-seed fetch (`join_all`) from explicit seed + liked history + plays + spread likes
    /// - round-robin interleaving across seeds + artist diversity cap (max 1 per artist in rolling window)
    /// - mood scoring via SoundCloud genre/tags/title metadata
    /// - character modes (`Favorite`, `Balanced`, `Discovery`)
    /// - 2nd-hop related expansion before any chart fallback
    /// - downranks skipped artists (`skip_penalties`)
    pub async fn get_personal_wave_with_filter(
        &self,
        seed: Option<u64>,
        seen: &HashSet<u64>,
        filter: crate::WaveFilter,
        skip_penalties: &HashMap<u64, u32>,
    ) -> Result<Vec<Track>> {
        const TARGET_LEN: usize = 28;
        let mut excluded = seen.clone();
        let hidden: HashSet<u64> = self
            .storage
            .get_json("wave_hidden_tracks")
            .unwrap_or_default();
        excluded.extend(hidden.iter().copied());

        let history = self.storage.list_play_history();
        let likes = self.account_social_ids(SocialKind::Like);
        if filter.character == crate::WaveCharacter::Discovery {
            excluded.extend(likes.iter().copied());
        }

        let mut seeds = Vec::new();
        let mut seed_artist_seen: HashSet<String> = HashSet::new();
        let push_unique_seed = |id: u64, artist_key: &str, seeds: &mut Vec<u64>, seen_art: &mut HashSet<String>| {
            if id == 0 || (id & 0x8000_0000_0000_0000) != 0 || seeds.contains(&id) {
                return false;
            }
            if !artist_key.is_empty() && !seen_art.insert(artist_key.to_string()) {
                return false;
            }
            seeds.push(id);
            true
        };

        if let Some(id) = seed.filter(|&id| id != 0 && (id & 0x8000_0000_0000_0000) == 0) {
            seeds.push(id);
        }

        // 1. At most 2 recent listened tracks (different artists!) so recent loops NEVER hijack the wave.
        for row in history.iter().take(40) {
            if seeds.len() >= 2 + usize::from(seed.is_some()) {
                break;
            }
            if row.listened_ms >= 35_000 {
                let key = normalize_artist_token(&row.artist);
                push_unique_seed(row.track_id, &key, &mut seeds, &mut seed_artist_seen);
            }
        }

        // 2. Pull seeds spread across the user's PLAYLISTS (so deeper favorite artists like Fendiglock/Avgust appear!).
        if let Ok(playlists) = self.get_my_playlists(16).await {
            let salt = chrono::Utc::now().timestamp().unsigned_abs() as usize;
            let mut pl_tracks: Vec<(u64, String)> = Vec::new();
            for pl in &playlists {
                for t in &pl.tracks {
                    if t.id != 0 && !t.is_geo_blocked() && !t.is_snip() {
                        pl_tracks.push((t.id, canonical_primary_artist(t)));
                    }
                }
            }
            if !pl_tracks.is_empty() {
                let step = (pl_tracks.len() / 5).max(1);
                let mut added_pl = 0usize;
                for i in 0..pl_tracks.len() {
                    if added_pl >= 3 || seeds.len() >= 6 {
                        break;
                    }
                    let (id, ref key) = pl_tracks[(salt + i * step) % pl_tracks.len()];
                    if push_unique_seed(id, key, &mut seeds, &mut seed_artist_seen) {
                        added_pl += 1;
                    }
                }
            }
        }

        // 3. Spread remaining seeds uniformly across ALL saved likes (never only the newest 4!).
        if seeds.len() < 8 {
            let mut sorted_likes: Vec<u64> = likes
                .iter()
                .copied()
                .filter(|id| *id != 0 && (*id & 0x8000_0000_0000_0000) == 0)
                .collect();
            sorted_likes.sort_unstable();
            if !sorted_likes.is_empty() {
                let salt = (chrono::Utc::now().timestamp().unsigned_abs() as usize)
                    .wrapping_mul(37);
                let step = (sorted_likes.len() / 8).max(1);
                for i in 0..sorted_likes.len() {
                    if seeds.len() >= 8 {
                        break;
                    }
                    let id = sorted_likes[(salt + i * step) % sorted_likes.len()];
                    if !seeds.contains(&id) {
                        seeds.push(id);
                    }
                }
            }
        }

        // Fetch related tracks for all seeds in parallel (eliminates sequential waterfall lag).
        let seed_batches = futures_util::future::join_all(
            seeds.iter().map(|&sid| self.get_related_tracks(sid, 16)),
        )
        .await;

        let mut buckets: Vec<Vec<Track>> = seed_batches
            .into_iter()
            .filter_map(Result::ok)
            .map(|batch| {
                batch
                    .into_iter()
                    .filter(|t| !t.is_geo_blocked() && !t.is_snip() && t.id != 0)
                    .collect()
            })
            .filter(|b: &Vec<Track>| !b.is_empty())
            .collect();

        // 2nd-hop expansion: if 1st hop is thin, pull related from top unseen candidates
        // instead of blindly dumping unrelated global trending charts!
        let total_candidates: usize = buckets.iter().map(Vec::len).sum();
        if total_candidates < TARGET_LEN {
            let mut hop2_seeds = Vec::new();
            for b in &buckets {
                for t in b.iter().take(2) {
                    if !seeds.contains(&t.id)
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
                    hop2_seeds.iter().map(|&sid| self.get_related_tracks(sid, 12)),
                )
                .await;
                for batch in hop2.into_iter().flatten() {
                    let clean: Vec<Track> = batch
                        .into_iter()
                        .filter(|t| !t.is_geo_blocked() && !t.is_snip() && t.id != 0)
                        .collect();
                    if !clean.is_empty() {
                        buckets.push(clean);
                    }
                }
            }
        }

        // Only fall back to trending if the user has zero personal candidates at all.
        if buckets.is_empty() {
            return self
                .get_discovery_reels(&seeds, &excluded, TARGET_LEN)
                .await;
        }

        // Keep explicit seed excluded so it doesn't repeat right back in the queue.
        excluded.extend(seeds.iter().copied());
        let picked = rank_and_interleave_wave(
            buckets,
            &excluded,
            &likes,
            filter,
            skip_penalties,
            TARGET_LEN,
        );
        if picked.is_empty() {
            // If everything was filtered out by `seen` / mood, relax `seen` once while still respecting `hidden`.
            return self
                .get_discovery_reels(&seeds, &hidden, TARGET_LEN)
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

        for &sid in seed_track_ids.iter().take(6) {
            if sid == 0 || (sid & 0x8000_0000_0000_0000) != 0 {
                continue;
            }
            if let Ok(rel) = self.get_related_tracks(sid, 12).await {
                for t in rel {
                    if !t.is_geo_blocked() && !t.is_snip() && seen.insert(t.id) {
                        out.push(t);
                        if out.len() >= limit {
                            return Ok(out);
                        }
                    }
                }
            }
        }

        // Top up with trending tracks if needed
        if out.len() < limit
            && let Ok(charts) = self
                .get_public_api_value(
                    "/charts?kind=trending&genre=soundcloud%3Agenres%3Aall-music&limit=100",
                )
                .await
            && let Some(arr) = charts.get("collection").and_then(|c| c.as_array())
        {
            for entry in arr {
                let tr_val = entry.get("track").unwrap_or(entry);
                if !is_ad_or_promoted(tr_val)
                    && let Ok(t) = serde_json::from_value::<Track>(tr_val.clone())
                    && t.id != 0
                    && !t.is_geo_blocked()
                    && seen.insert(t.id)
                {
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

fn with_client_id(mut url: Url, cid: &str) -> Url {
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
        query
            .clear()
            .extend_pairs(other)
            .append_pair("client_id", cid);
        if !has_version {
            query.append_pair("app_version", "1770000000");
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
            "rustsound-refresh-test-{}-{tick}",
            std::process::id()
        ));
        std::fs::create_dir(&root).unwrap();
        let paths = crate::AppPaths {
            db_path: root.join("rustsound.db"),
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

        let e_429 = parse_mutation_response(
            MutationOp::CreatePlaylist,
            &make_resp(http::StatusCode::TOO_MANY_REQUESTS, "application/json", b"{}"),
        )
        .unwrap_err()
        .to_string();
        assert!(e_429.contains("429") && e_429.contains("создание плейлиста"));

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
            "rustsound-token-local-test-{}-{tick}",
            std::process::id()
        ));
        std::fs::create_dir(&root).unwrap();
        let paths = crate::AppPaths {
            db_path: root.join("rustsound.db"),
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
            "rustsound-relay-empty-cid-{}-{tick}",
            std::process::id()
        ));
        std::fs::create_dir(&root).unwrap();
        let paths = crate::AppPaths {
            db_path: root.join("rustsound.db"),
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
}

/// Scores how well a SoundCloud track matches the requested "My Wave" mood using genre/tags/title.
fn track_mood_score(track: &Track, mood: crate::WaveMood) -> i32 {
    let kws = mood.keywords();
    if kws.is_empty() {
        return 0;
    }
    let genre = track.genre.as_deref().unwrap_or("").to_ascii_lowercase();
    let tags = track.tag_list.as_deref().unwrap_or("").to_ascii_lowercase();
    let title = track.title.to_ascii_lowercase();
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

/// Universal script-based language check for My Wave (`All` / `Russian` / `English`).
/// Zero hardcoded artist names — inspects Cyrillic vs Latin letters in title (fallback: uploader/genre).
fn track_matches_language(track: &Track, lang: crate::WaveLanguage) -> bool {
    if lang == crate::WaveLanguage::All {
        return true;
    }
    let has_cyrillic = |s: &str| s.chars().any(|c| ('\u{0400}'..='\u{04FF}').contains(&c));
    let has_latin = |s: &str| s.chars().any(|c| c.is_ascii_alphabetic());

    let title_cyr = has_cyrillic(&track.title);
    let title_lat = has_latin(&track.title);
    let (cyr, lat) = if title_cyr || title_lat {
        (title_cyr, title_lat)
    } else {
        let meta = format!("{} {}", track.user.display_name(), track.genre.as_deref().unwrap_or(""));
        (has_cyrillic(&meta), has_latin(&meta))
    };
    match lang {
        crate::WaveLanguage::All => true,
        crate::WaveLanguage::Russian => cyr,
        crate::WaveLanguage::English => lat && !cyr,
    }
}

/// Round-robin interleaves tracks across seed buckets using universal phonetic artist clustering,
/// Jaccard title deduplication, mood ranking, character shaping, language filtering, and early-skip penalties.
fn rank_and_interleave_wave(
    buckets: Vec<Vec<Track>>,
    excluded: &HashSet<u64>,
    likes: &HashSet<u64>,
    filter: crate::WaveFilter,
    skip_penalties: &HashMap<u64, u32>,
    target_len: usize,
) -> Vec<Track> {
    let mut seen = excluded.clone();
    let mut seen_token_sets: Vec<HashSet<String>> = Vec::new();
    let mut scored_buckets: Vec<Vec<(i32, Track)>> = Vec::with_capacity(buckets.len());
    for bucket in buckets {
        let mut items = Vec::new();
        for t in bucket {
            if t.id == 0 || !seen.insert(t.id) {
                continue;
            }
            if !track_matches_language(&t, filter.language) {
                continue;
            }
            let toks = normalized_title_tokens(&t.title);
            if !toks.is_empty()
                && seen_token_sets
                    .iter()
                    .any(|prev| is_near_duplicate_title(prev, &toks))
            {
                continue;
            }
            seen_token_sets.push(toks);
            let liked = likes.contains(&t.id);
            let mut score = track_mood_score(&t, filter.mood) * 5;
            match filter.character {
                crate::WaveCharacter::Favorite => {
                    if liked {
                        score += 20;
                    }
                }
                crate::WaveCharacter::Balanced => {
                    if liked {
                        score += 2;
                    }
                }
                crate::WaveCharacter::Discovery => {
                    if liked {
                        score -= 100;
                    }
                }
            }
            let penalty = skip_penalties.get(&t.user.id).copied().unwrap_or(0) as i32;
            score -= penalty * 8;
            items.push((score, t));
        }
        items.sort_by(|a, b| b.0.cmp(&a.0));
        if !items.is_empty() {
            scored_buckets.push(items);
        }
    }

    // Round-robin flatten so we never dump 12 tracks from seed #1 before touching seed #2.
    let mut interleaved: Vec<(i32, Track)> = Vec::new();
    let max_bucket = scored_buckets.iter().map(Vec::len).max().unwrap_or(0);
    for round in 0..max_bucket {
        for b in &scored_buckets {
            if let Some(entry) = b.get(round) {
                interleaved.push(entry.clone());
            }
        }
    }

    // Generic artist diversity cap: max 2 tracks per phonetic cluster & at least 6 tracks apart.
    let mut picked: Vec<Track> = Vec::with_capacity(target_len);
    let mut picked_clusters: Vec<Vec<String>> = Vec::with_capacity(target_len);
    let mut deferred: Vec<(Track, Vec<String>)> = Vec::new();

    for (_score, track) in interleaved {
        if picked.len() >= target_len {
            break;
        }
        let clusters = track_artist_clusters(&track);
        let total_matches = picked_clusters
            .iter()
            .filter(|prev| clusters_overlap(prev, &clusters))
            .count();
        let recent_clash = picked_clusters
            .iter()
            .rev()
            .take(6)
            .any(|prev| clusters_overlap(prev, &clusters));
        if total_matches >= 2 || recent_clash {
            deferred.push((track, clusters));
        } else {
            picked_clusters.push(clusters);
            picked.push(track);
        }
    }

    for (track, clusters) in deferred {
        if picked.len() >= target_len {
            break;
        }
        let total_matches = picked_clusters
            .iter()
            .filter(|prev| clusters_overlap(prev, &clusters))
            .count();
        if total_matches >= 2 {
            continue;
        }
        picked_clusters.push(clusters);
        picked.push(track);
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
