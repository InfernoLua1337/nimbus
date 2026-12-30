//! Nimbus Server REST client for authenticated play-history sync, leaderboards,
//! global charts, yearly recap archives, and cloud-synced blocklist/playlists.

use anyhow::{Context, Result, bail};
use bytes::Bytes;
use http::Method;
use parking_lot::Mutex;
use rc_net::NetClient;
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use std::time::Duration;

use crate::stats::SyncPlayRecord;
use crate::storage::{ContentBlocklist, Storage};

/// Maximum records sent per `/api/v1/plays/sync` batch (matches server limit).
pub const SYNC_BATCH_SIZE: usize = 200;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeaderboardEntry {
    pub rank: u64,
    pub sc_user_id: u64,
    pub username: String,
    #[serde(default)]
    pub avatar_url: Option<String>,
    pub plays: u64,
    pub total_minutes: u64,
    pub last_active_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GlobalTrackEntry {
    pub rank: u64,
    pub track_id: u64,
    pub title: String,
    pub artist: String,
    #[serde(default)]
    pub artwork_url: Option<String>,
    pub plays: u64,
    pub unique_listeners: u64,
    pub total_minutes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppReleaseInfo {
    pub version: String,
    #[serde(default)]
    pub title_ru: String,
    #[serde(default)]
    pub title_en: String,
    #[serde(default)]
    pub notes_ru: Vec<String>,
    #[serde(default)]
    pub notes_en: Vec<String>,
    #[serde(default)]
    pub download_url: String,
    #[serde(default)]
    pub is_mandatory: bool,
    #[serde(default)]
    pub published_at: i64,
}

impl AppReleaseInfo {
    pub fn localized_title(&self, is_ru: bool) -> &str {
        let primary = if is_ru { &self.title_ru } else { &self.title_en };
        let fallback = if is_ru { &self.title_en } else { &self.title_ru };
        if !primary.trim().is_empty() {
            primary.trim()
        } else {
            fallback.trim()
        }
    }

    pub fn localized_notes(&self, is_ru: bool) -> &[String] {
        let primary = if is_ru { &self.notes_ru } else { &self.notes_en };
        let fallback = if is_ru { &self.notes_en } else { &self.notes_ru };
        if !primary.is_empty() {
            primary
        } else {
            fallback
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerUpdateCheck {
    pub current_version: String,
    pub update_available: bool,
    #[serde(default)]
    pub latest: Option<AppReleaseInfo>,
    #[serde(default)]
    pub current_release: Option<AppReleaseInfo>,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublicServerConfig {
    #[serde(default)]
    pub yearly_recap_enabled: bool,
    #[serde(default = "default_true")]
    pub relay_enabled: bool,
}

impl Default for PublicServerConfig {
    fn default() -> Self {
        Self {
            yearly_recap_enabled: false,
            relay_enabled: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct UserNimbusStatus {
    pub sc_user_id: u64,
    pub registered: bool,
    pub share_presence: bool,
    pub is_online: bool,
    #[serde(default)]
    pub last_active_at: Option<i64>,
    pub is_playing: bool,
    #[serde(default)]
    pub track_title: Option<String>,
    #[serde(default)]
    pub track_artist: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlaySyncResponse {
    pub accepted: usize,
    pub duplicates: usize,
    pub skipped: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LeaderboardPeriod {
    Days7,
    Days30,
    #[default]
    AllTime,
}

impl LeaderboardPeriod {
    pub fn as_query(self) -> &'static str {
        match self {
            Self::Days7 => "7d",
            Self::Days30 => "30d",
            Self::AllTime => "all",
        }
    }
}

#[derive(Debug, Clone, Serialize)]
struct AuthSessionRequest<'a> {
    oauth_token: &'a str,
    app_version: &'static str,
}

#[derive(Debug, Clone, Deserialize)]
struct AuthSessionResponse {
    session_token: String,
    expires_at: i64,
}

#[derive(Debug, Clone, Serialize)]
struct PlaySyncPayload<'a> {
    sc_user_id: u64,
    username: Option<&'a str>,
    avatar_url: Option<&'a str>,
    app_version: &'static str,
    records: &'a [SyncPlayRecord],
}

#[derive(Debug, Clone, Serialize)]
struct PrivacyPayload {
    #[serde(skip_serializing_if = "Option::is_none")]
    share_presence: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    show_in_leaderboard: Option<bool>,
}

#[derive(Debug, Clone)]
struct CachedSession {
    token: String,
    expires_at: i64,
    base_url: String,
}

/// Lightweight async client for Nimbus Server REST endpoints.
/// Keeps the signed Nimbus session token strictly in RAM (never written to disk).
#[derive(Clone)]
pub struct CloudSyncClient {
    net: Arc<NetClient>,
    session: Arc<Mutex<Option<CachedSession>>>,
}

impl CloudSyncClient {
    pub fn new(net: Arc<NetClient>) -> Self {
        Self {
            net,
            session: Arc::new(Mutex::new(None)),
        }
    }

    pub fn clear_session(&self) {
        *self.session.lock() = None;
    }

    async fn ensure_session_token(&self, base_url: &str, sc_oauth_token: &str) -> Result<String> {
        let now = chrono::Utc::now().timestamp();
        {
            let guard = self.session.lock();
            if let Some(ref cached) = *guard
                && cached.base_url == base_url
                && cached.expires_at > now + 60
            {
                return Ok(cached.token.clone());
            }
        }

        let url = format!("{base_url}/api/v1/auth/session");
        let body = serde_json::to_vec(&AuthSessionRequest {
            oauth_token: sc_oauth_token,
            app_version: env!("CARGO_PKG_VERSION"),
        })?;
        let resp = tokio::time::timeout(
            Duration::from_secs(12),
            self.net.request(
                Method::POST,
                &url,
                &[
                    ("Content-Type", "application/json"),
                    ("Accept", "application/json"),
                ],
                Some(Bytes::from(body)),
            ),
        )
        .await
        .context("auth session request timed out")?
        .context("auth session request failed")?;

        if !resp.status.is_success() {
            bail!("Nimbus Server auth failed: HTTP {}", resp.status.as_u16());
        }
        let parsed: AuthSessionResponse = resp.json().context("invalid auth session JSON")?;
        *self.session.lock() = Some(CachedSession {
            token: parsed.session_token.clone(),
            expires_at: parsed.expires_at,
            base_url: base_url.to_string(),
        });
        Ok(parsed.session_token)
    }

    async fn authed_request(
        &self,
        method: Method,
        base_url: &str,
        path: &str,
        sc_oauth_token: &str,
        body: Option<Vec<u8>>,
    ) -> Result<rc_net::HttpResponse> {
        let token = self.ensure_session_token(base_url, sc_oauth_token).await?;
        let url = format!("{base_url}{path}");
        let mut attempt = 0;
        let mut cur_token = token;
        loop {
            let auth_hdr = format!("Bearer {cur_token}");
            let mut headers = vec![
                ("Authorization", auth_hdr.as_str()),
                ("Accept", "application/json"),
            ];
            if body.is_some() {
                headers.push(("Content-Type", "application/json"));
            }
            let bytes = body.clone().map(Bytes::from);
            let resp = tokio::time::timeout(
                Duration::from_secs(15),
                self.net.request(method.clone(), &url, &headers, bytes),
            )
            .await
            .context("cloud sync request timed out")?
            .context("cloud sync request failed")?;

            if resp.status.as_u16() == 401 && attempt == 0 {
                attempt += 1;
                self.clear_session();
                cur_token = self.ensure_session_token(base_url, sc_oauth_token).await?;
                continue;
            }
            return Ok(resp);
        }
    }

    /// Drains up to `SYNC_BATCH_SIZE` unsynced play history rows from local SQLite and uploads
    /// them to `/api/v1/plays/sync`, marking rows synced only after HTTP 2xx.
    pub async fn flush_unsynced_plays(
        &self,
        base_url: &str,
        sc_oauth_token: &str,
        sc_user_id: u64,
        username: &str,
        avatar_url: Option<&str>,
        storage: &Storage,
    ) -> Result<PlaySyncResponse> {
        let pending = storage.list_unsynced_play_records(SYNC_BATCH_SIZE);
        if pending.is_empty() {
            return Ok(PlaySyncResponse {
                accepted: 0,
                duplicates: 0,
                skipped: 0,
            });
        }
        let ids: Vec<i64> = pending.iter().map(|(id, _)| *id).collect();
        let records: Vec<SyncPlayRecord> = pending.into_iter().map(|(_, r)| r).collect();
        let payload = serde_json::to_vec(&PlaySyncPayload {
            sc_user_id,
            username: Some(username),
            avatar_url,
            app_version: env!("CARGO_PKG_VERSION"),
            records: &records,
        })?;
        let resp = self
            .authed_request(
                Method::POST,
                base_url,
                "/api/v1/plays/sync",
                sc_oauth_token,
                Some(payload),
            )
            .await?;
        if !resp.status.is_success() {
            bail!("play sync failed: HTTP {}", resp.status.as_u16());
        }
        let parsed: PlaySyncResponse = resp.json().context("invalid play sync response JSON")?;
        let _ = storage.mark_play_records_synced(&ids);
        Ok(parsed)
    }

    /// Updates user privacy flags on the server (`share_presence`, `show_in_leaderboard`).
    pub async fn update_privacy(
        &self,
        base_url: &str,
        sc_oauth_token: &str,
        sc_user_id: u64,
        share_presence: Option<bool>,
        show_in_leaderboard: Option<bool>,
    ) -> Result<()> {
        let payload = serde_json::to_vec(&PrivacyPayload {
            share_presence,
            show_in_leaderboard,
        })?;
        let path = format!("/api/v1/users/{sc_user_id}/privacy");
        let resp = self
            .authed_request(Method::PUT, base_url, &path, sc_oauth_token, Some(payload))
            .await?;
        if !resp.status.is_success() {
            bail!("privacy update failed: HTTP {}", resp.status.as_u16());
        }
        Ok(())
    }

    /// Uploads the user's current content blocklist (hidden channels + blocked tags).
    pub async fn push_blocklist(
        &self,
        base_url: &str,
        sc_oauth_token: &str,
        blocklist: &ContentBlocklist,
    ) -> Result<()> {
        let payload = serde_json::to_vec(blocklist)?;
        let resp = self
            .authed_request(
                Method::PUT,
                base_url,
                "/api/v1/sync/blocklist",
                sc_oauth_token,
                Some(payload),
            )
            .await?;
        if !resp.status.is_success() {
            bail!("blocklist sync failed: HTTP {}", resp.status.as_u16());
        }
        Ok(())
    }

    /// Fetches server-controlled feature flags (e.g. `yearly_recap_enabled`).
    pub async fn fetch_public_config(&self, base_url: &str) -> Result<PublicServerConfig> {
        let url = format!("{base_url}/api/v1/config");
        let resp = tokio::time::timeout(
            Duration::from_secs(8),
            self.net.get_bytes(&url, &[("Accept", "application/json")]),
        )
        .await
        .context("config request timed out")?
        .context("config request failed")?;
        if !resp.status.is_success() {
            bail!("config returned HTTP {}", resp.status.as_u16());
        }
        resp.json().context("invalid public config JSON")
    }

    /// Fetches the public top-listeners leaderboard.
    pub async fn fetch_leaderboard(
        &self,
        base_url: &str,
        period: LeaderboardPeriod,
        limit: usize,
    ) -> Result<Vec<LeaderboardEntry>> {
        let url = format!(
            "{base_url}/api/v1/leaderboard?period={}&limit={}",
            period.as_query(),
            limit.clamp(1, 100)
        );
        let resp = tokio::time::timeout(
            Duration::from_secs(10),
            self.net.get_bytes(&url, &[("Accept", "application/json")]),
        )
        .await
        .context("leaderboard request timed out")?
        .context("leaderboard request failed")?;
        if !resp.status.is_success() {
            bail!("leaderboard returned HTTP {}", resp.status.as_u16());
        }
        resp.json().context("invalid leaderboard JSON")
    }

    /// Fetches the public global top tracks chart.
    pub async fn fetch_top_tracks(
        &self,
        base_url: &str,
        period: LeaderboardPeriod,
        limit: usize,
    ) -> Result<Vec<GlobalTrackEntry>> {
        let url = format!(
            "{base_url}/api/v1/charts/tracks?period={}&limit={}",
            period.as_query(),
            limit.clamp(1, 100)
        );
        let resp = tokio::time::timeout(
            Duration::from_secs(10),
            self.net.get_bytes(&url, &[("Accept", "application/json")]),
        )
        .await
        .context("top tracks request timed out")?
        .context("top tracks request failed")?;
        if !resp.status.is_success() {
            bail!("top tracks returned HTTP {}", resp.status.as_u16());
        }
        resp.json().context("invalid top tracks JSON")
    }

    /// Queries Nimbus Server for the latest published app version and release notes.
    /// Informational only — never downloads or executes binaries from the server.
    pub async fn check_server_update(
        &self,
        base_url: &str,
        current_version: &str,
    ) -> Result<ServerUpdateCheck> {
        let encoded_ver = url::form_urlencoded::byte_serialize(current_version.trim().as_bytes())
            .collect::<String>();
        let url = format!("{base_url}/api/v1/updates/latest?current={encoded_ver}");
        let resp = tokio::time::timeout(
            Duration::from_secs(10),
            self.net.get_bytes(&url, &[("Accept", "application/json")]),
        )
        .await
        .context("update check timed out")?
        .context("update check failed")?;
        if !resp.status.is_success() {
            bail!("update check returned HTTP {}", resp.status.as_u16());
        }
        let mut parsed: ServerUpdateCheck = resp.json().context("invalid update check JSON")?;
        if let Some(ref mut r) = parsed.latest
            && !crate::updater::is_safe_release_url(&r.download_url)
        {
            r.download_url = crate::updater::DEFAULT_RELEASES_URL.to_string();
        }
        if let Some(ref mut r) = parsed.current_release
            && !crate::updater::is_safe_release_url(&r.download_url)
        {
            r.download_url = crate::updater::DEFAULT_RELEASES_URL.to_string();
        }
        Ok(parsed)
    }

    /// Queries whether a SoundCloud user is registered in Nimbus and (if visible) online / last seen.
    pub async fn fetch_user_nimbus_status(
        &self,
        base_url: &str,
        sc_user_id: u64,
    ) -> Result<UserNimbusStatus> {
        let url = format!("{base_url}/api/v1/users/{sc_user_id}/presence");
        let resp = tokio::time::timeout(
            Duration::from_secs(8),
            self.net.get_bytes(&url, &[("Accept", "application/json")]),
        )
        .await
        .context("user presence request timed out")?
        .context("user presence request failed")?;
        if !resp.status.is_success() {
            bail!("user presence returned HTTP {}", resp.status.as_u16());
        }
        resp.json().context("invalid user presence JSON")
    }
}
