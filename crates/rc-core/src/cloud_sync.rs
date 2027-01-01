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

/// Computes lowercase SHA-256 hex digest using the already-bundled `ring` crate.
pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = ring::digest::digest(&ring::digest::SHA256, bytes);
    let mut out = String::with_capacity(64);
    for b in digest.as_ref() {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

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
pub struct SharedThemePublishResponse {
    pub code: String,
    #[serde(default)]
    pub deduplicated: bool,
    #[serde(default)]
    pub created_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SharedThemePayload {
    pub code: String,
    pub name: String,
    #[serde(default)]
    pub author_name: String,
    #[serde(default)]
    pub schema_version: u32,
    pub theme_json: String,
    #[serde(default)]
    pub wallpaper_asset_id: Option<String>,
    #[serde(default)]
    pub downloads: u64,
    #[serde(default)]
    pub created_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UploadedThemeAsset {
    pub asset_id: String,
    pub ext: String,
    pub size_bytes: u64,
    #[serde(default)]
    pub deduplicated: bool,
}

#[derive(Debug, Clone, Serialize)]
struct PublishThemeBody<'a> {
    name: &'a str,
    theme_json: &'a str,
    schema_version: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    wallpaper_asset_id: Option<&'a str>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CrowdAudioProfile {
    pub integrated_lufs: f32,
    pub crest_factor: f32,
    pub bass_ratio: f32,
    pub spectral_centroid_hz: f32,
    pub energy: f32,
    #[serde(default)]
    pub samples: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CrowdMoodVotes {
    #[serde(default)]
    pub sad: i64,
    #[serde(default)]
    pub calm: i64,
    #[serde(default)]
    pub happy: i64,
    #[serde(default)]
    pub energetic: i64,
    #[serde(default)]
    pub aggressive: i64,
}

impl CrowdMoodVotes {
    pub fn score_for(&self, mood_tag: &str) -> i64 {
        match mood_tag {
            "sad" => self.sad,
            "calm" => self.calm,
            "happy" => self.happy,
            "energetic" => self.energetic,
            "aggressive" => self.aggressive,
            _ => 0,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct MoodPoolItem {
    pub track_id: u64,
    pub mood_scores: crate::storage::MoodScores,
    #[serde(default)]
    pub emb_model: String,
    #[serde(default)]
    pub emb_dim: u16,
    #[serde(default)]
    pub emb_i8_b64: Option<String>,
}

impl MoodPoolItem {
    pub fn decode_embedding_i8(&self) -> Option<Vec<i8>> {
        let b64 = self.emb_i8_b64.as_deref()?;
        use base64::Engine as _;
        let raw = base64::engine::general_purpose::STANDARD.decode(b64).ok()?;
        if raw.len() < 64 || (self.emb_dim > 0 && raw.len() != usize::from(self.emb_dim)) {
            return None;
        }
        Some(raw.into_iter().map(|b| b as i8).collect())
    }
}

#[derive(Debug, Clone, Deserialize)]
struct MoodPoolReply {
    #[serde(default)]
    items: Vec<MoodPoolItem>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct CrowdTrackIntel {
    #[serde(default)]
    pub profile: Option<CrowdAudioProfile>,
    #[serde(default)]
    pub moods: CrowdMoodVotes,
    #[serde(default)]
    pub mood_scores: Option<crate::storage::MoodScores>,
    #[serde(default)]
    pub emb_model: Option<String>,
    #[serde(default)]
    pub emb_dim: Option<u16>,
    #[serde(default)]
    pub emb_i8_b64: Option<String>,
}

impl CrowdTrackIntel {
    pub fn decode_embedding_i8(&self) -> Option<Vec<i8>> {
        use base64::Engine as _;
        let dim = self.emb_dim? as usize;
        let b64 = self.emb_i8_b64.as_deref()?;
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(b64.trim())
            .ok()?;
        if bytes.len() != dim || !(64..=1024).contains(&dim) {
            return None;
        }
        Some(bytes.into_iter().map(|b| b as i8).collect())
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct EmbeddingJobRequest {
    pub track_id: u64,
    pub title: String,
    pub artist: String,
    pub permalink_url: String,
}

#[derive(Debug, Clone, Serialize)]
struct RequestEmbeddingsPayload<'a> {
    tracks: &'a [EmbeddingJobRequest],
}

#[derive(Debug, Clone, Deserialize)]
struct RequestEmbeddingsReply {
    #[serde(default)]
    queued: usize,
}

#[derive(Debug, Clone, Serialize)]
struct SubmitAudioProfileBody {
    track_id: u64,
    lufs: f32,
    crest_factor: f32,
    bass_ratio: f32,
    spectral_centroid_hz: f32,
    energy: f32,
}

#[derive(Debug, Clone, Serialize)]
struct SubmitMoodVoteBody<'a> {
    track_id: u64,
    mood: &'a str,
    delta: i32,
}

#[derive(Debug, Clone, Serialize)]
struct BatchIntelBody<'a> {
    track_ids: &'a [u64],
    include_embeddings: bool,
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
    #[serde(skip_serializing_if = "Option::is_none")]
    install_type: Option<&'a str>,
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
    #[serde(skip_serializing_if = "Option::is_none")]
    install_type: Option<&'a str>,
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
            install_type: Some(crate::jam::detect_install_type()),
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
            install_type: Some(storage.install_type()),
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

    /// Publishes a sanitized theme JSON to Nimbus Server and returns its short `THM-XXXXXX` key.
    pub async fn publish_theme(
        &self,
        base_url: &str,
        sc_oauth_token: &str,
        name: &str,
        theme_json: &str,
        schema_version: u32,
        wallpaper_asset_id: Option<&str>,
    ) -> Result<SharedThemePublishResponse> {
        let body = serde_json::to_vec(&PublishThemeBody {
            name,
            theme_json,
            schema_version,
            wallpaper_asset_id,
        })?;
        let resp = self
            .authed_request(Method::POST, base_url, "/api/v1/themes", sc_oauth_token, Some(body))
            .await?;
        if !resp.status.is_success() {
            bail!("publish theme failed: HTTP {}", resp.status.as_u16());
        }
        resp.json().context("invalid publish theme JSON")
    }

    /// Fetches a shared theme by its short `THM-XXXXXX` key.
    pub async fn fetch_shared_theme(
        &self,
        base_url: &str,
        code: &str,
    ) -> Result<SharedThemePayload> {
        let encoded = url::form_urlencoded::byte_serialize(code.trim().as_bytes()).collect::<String>();
        let url = format!("{base_url}/api/v1/themes/{encoded}");
        let resp = tokio::time::timeout(
            Duration::from_secs(12),
            self.net.get_bytes(&url, &[("Accept", "application/json")]),
        )
        .await
        .context("theme fetch timed out")?
        .context("theme fetch failed")?;
        if !resp.status.is_success() {
            bail!("theme lookup returned HTTP {}", resp.status.as_u16());
        }
        resp.json().context("invalid shared theme JSON")
    }

    /// Uploads a wallpaper MP4 or image (<= 25 MiB) to Nimbus Server (deduplicated by SHA-256).
    pub async fn upload_theme_asset(
        &self,
        base_url: &str,
        sc_oauth_token: &str,
        raw_bytes: Vec<u8>,
    ) -> Result<UploadedThemeAsset> {
        const MAX_BYTES: usize = 25 * 1024 * 1024;
        if raw_bytes.is_empty() || raw_bytes.len() > MAX_BYTES {
            bail!("wallpaper file must be <= 25 MiB");
        }
        let token = self.ensure_session_token(base_url, sc_oauth_token).await?;
        let auth_hdr = format!("Bearer {token}");
        let url = format!("{base_url}/api/v1/themes/assets");
        let resp = tokio::time::timeout(
            Duration::from_secs(60),
            self.net.request(
                Method::POST,
                &url,
                &[
                    ("Authorization", auth_hdr.as_str()),
                    ("Content-Type", "application/octet-stream"),
                    ("Accept", "application/json"),
                ],
                Some(Bytes::from(raw_bytes)),
            ),
        )
        .await
        .context("asset upload timed out")?
        .context("asset upload failed")?;
        if !resp.status.is_success() {
            bail!("asset upload failed: HTTP {}", resp.status.as_u16());
        }
        resp.json().context("invalid asset upload JSON")
    }

    /// Downloads a hosted wallpaper asset into `dest_path` atomically (<= 25 MiB).
    pub async fn download_theme_asset_to_file(
        &self,
        base_url: &str,
        asset_id: &str,
        dest_path: &std::path::Path,
    ) -> Result<u64> {
        let id_clean = asset_id.trim().to_ascii_lowercase();
        if id_clean.len() != 64 || !id_clean.bytes().all(|b| b.is_ascii_hexdigit()) {
            bail!("invalid asset id");
        }
        let url = format!("{base_url}/api/v1/themes/assets/{id_clean}");
        let resp = tokio::time::timeout(
            Duration::from_secs(60),
            self.net.get_bytes(&url, &[]),
        )
        .await
        .context("asset download timed out")?
        .context("asset download failed")?;
        if !resp.status.is_success() {
            bail!("asset download returned HTTP {}", resp.status.as_u16());
        }
        const MAX_BYTES: usize = 25 * 1024 * 1024;
        if resp.body.len() > MAX_BYTES {
            bail!("downloaded asset exceeds 25 MiB limit");
        }
        if let Some(parent) = dest_path.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        let tmp = dest_path.with_extension("part");
        tokio::fs::write(&tmp, &resp.body).await?;
        if let Err(e) = tokio::fs::rename(&tmp, dest_path).await {
            let _ = tokio::fs::remove_file(&tmp).await;
            return Err(e.into());
        }
        Ok(resp.body.len() as u64)
    }

    /// Uploads a locally computed audio feature vector to Nimbus Server crowd DB.
    pub async fn submit_audio_profile(
        &self,
        base_url: &str,
        sc_oauth_token: &str,
        track_id: u64,
        profile: crate::storage::TrackAudioProfile,
    ) -> Result<()> {
        let body = serde_json::to_vec(&SubmitAudioProfileBody {
            track_id,
            lufs: profile.integrated_lufs,
            crest_factor: profile.crest_factor,
            bass_ratio: profile.bass_ratio,
            spectral_centroid_hz: profile.spectral_centroid_hz,
            energy: profile.energy,
        })?;
        let resp = self
            .authed_request(
                Method::POST,
                base_url,
                "/api/v1/intel/audio-profile",
                sc_oauth_token,
                Some(body),
            )
            .await?;
        if !resp.status.is_success() {
            bail!("audio profile submit failed: HTTP {}", resp.status.as_u16());
        }
        Ok(())
    }

    /// Submits a contextual mood vote (`+1` like/complete, `-1` dislike/early skip in mood).
    pub async fn submit_mood_vote(
        &self,
        base_url: &str,
        sc_oauth_token: &str,
        track_id: u64,
        mood_tag: &str,
        delta: i32,
    ) -> Result<()> {
        let body = serde_json::to_vec(&SubmitMoodVoteBody {
            track_id,
            mood: mood_tag,
            delta: delta.clamp(-2, 2),
        })?;
        let resp = self
            .authed_request(
                Method::POST,
                base_url,
                "/api/v1/intel/mood-vote",
                sc_oauth_token,
                Some(body),
            )
            .await?;
        if !resp.status.is_success() {
            bail!("mood vote submit failed: HTTP {}", resp.status.as_u16());
        }
        Ok(())
    }

    /// Fetches crowd-aggregated audio profiles, mood votes, zero-shot CLAP mood scores,
    /// and optionally INT8 quantized track embeddings for up to 100 tracks in one call.
    pub async fn batch_fetch_track_intel(
        &self,
        base_url: &str,
        track_ids: &[u64],
    ) -> Result<std::collections::HashMap<u64, CrowdTrackIntel>> {
        self.batch_fetch_track_intel_opts(base_url, track_ids, true).await
    }

    pub async fn batch_fetch_track_intel_opts(
        &self,
        base_url: &str,
        track_ids: &[u64],
        include_embeddings: bool,
    ) -> Result<std::collections::HashMap<u64, CrowdTrackIntel>> {
        if track_ids.is_empty() {
            return Ok(std::collections::HashMap::new());
        }
        let capped: Vec<u64> = track_ids.iter().copied().filter(|&id| id != 0).take(100).collect();
        let body = serde_json::to_vec(&BatchIntelBody {
            track_ids: &capped,
            include_embeddings,
        })?;
        let url = format!("{base_url}/api/v1/intel/batch-lookup");
        let resp = tokio::time::timeout(
            Duration::from_secs(6),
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
        .context("intel lookup timed out")?
        .context("intel lookup failed")?;
        if !resp.status.is_success() {
            bail!("intel lookup returned HTTP {}", resp.status.as_u16());
        }
        let raw: std::collections::HashMap<String, CrowdTrackIntel> =
            resp.json().context("invalid intel lookup JSON")?;
        Ok(raw
            .into_iter()
            .filter_map(|(k, v)| k.parse::<u64>().ok().map(|id| (id, v)))
            .collect())
    }

    /// Enqueues tracks missing CLAP embeddings so the external Python worker indexes them asynchronously.
    pub async fn request_track_embeddings(
        &self,
        base_url: &str,
        sc_oauth_token: &str,
        tracks: &[EmbeddingJobRequest],
    ) -> Result<usize> {
        if tracks.is_empty() {
            return Ok(0);
        }
        let capped = &tracks[..tracks.len().min(30)];
        let body = serde_json::to_vec(&RequestEmbeddingsPayload { tracks: capped })?;
        let resp = self
            .authed_request(
                Method::POST,
                base_url,
                "/api/v1/intel/embeddings/request",
                sc_oauth_token,
                Some(body),
            )
            .await?;
        if !resp.status.is_success() {
            bail!("embedding request failed: HTTP {}", resp.status.as_u16());
        }
        let parsed: RequestEmbeddingsReply = resp.json().unwrap_or(RequestEmbeddingsReply { queued: 0 });
        Ok(parsed.queued)
    }

    /// Fetches a randomized pool of verified high-dim (CLAP+E5) tracks matching `mood`
    /// so mood waves start immediately with verified tracks instead of unindexed `/related` guesses.
    pub async fn fetch_verified_mood_pool(
        &self,
        base_url: &str,
        mood: &str,
        limit: usize,
    ) -> Result<Vec<MoodPoolItem>> {
        let cap = limit.clamp(1, 200);
        let url = format!("{base_url}/api/v1/intel/embeddings/by-mood?mood={mood}&limit={cap}");
        let resp = tokio::time::timeout(
            Duration::from_secs(5),
            self.net.request(Method::GET, &url, &[("Accept", "application/json")], None),
        )
        .await
        .context("mood pool request timed out")?
        .context("mood pool request failed")?;
        if !resp.status.is_success() {
            bail!("mood pool returned HTTP {}", resp.status.as_u16());
        }
        let parsed: MoodPoolReply = resp.json().context("invalid mood pool JSON")?;
        Ok(parsed.items)
    }
}
