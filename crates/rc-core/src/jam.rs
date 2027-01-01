//! Nimbus Server (`rc-jam-server`) unified WebSocket client:
//! - Live Friends Presence (who is listening right now, online/offline, Jam room badge)
//! - Nimbus Jam synchronized listening rooms (RTT/2 drift compensation, `< 350 ms` seek guard)
//! - Resilient auto-reconnect supporting both `ws://` and `wss://` endpoints.

use crate::models::{Track, UserProfile};
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::mpsc;
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

/// Production Nimbus Server WebSocket endpoint (behind Cloudflare).
pub const DEFAULT_JAM_WS_URL: &str = "wss://admin.nimbusmusic.online/ws";

/// Production Nimbus Server health-check endpoint.
pub const DEFAULT_JAM_HEALTH_URL: &str = "https://admin.nimbusmusic.online/health";

/// Optional environment variable override for local/staging development (e.g. `ws://127.0.0.1:8787/ws`).
pub const JAM_SERVER_URL_ENV: &str = "NIMBUS_JAM_SERVER_URL";

/// Maximum allowable playback drift before issuing a corrective `seek` in Jam mode.
pub const JAM_SEEK_DRIFT_THRESHOLD_MS: u64 = 500;

/// Tighter drift threshold used right after load, unpause, reconnect, or explicit host seek.
pub const JAM_SEEK_HARD_THRESHOLD_MS: u64 = 180;

/// Interval for periodic drift checks while playing in Jam mode (ms).
pub const JAM_DRIFT_CHECK_INTERVAL_MS: u64 = 1_000;

/// Maximum friend IDs sent in a single `Hello` / `UpdateFriends` payload so JSON stays well under 64 KiB.
const MAX_FRIEND_IDS: usize = 4_000;

/// Conservative outbound JSON frame ceiling (server enforces 64 KiB).
const MAX_OUTBOUND_FRAME_BYTES: usize = 60 * 1024;

/// Minimum time a session must remain healthy before resetting reconnect backoff.
const STABLE_SESSION_RESET_SECS: u64 = 10;

/// Ping interval while actively inside a Jam room (keeps clock offset tight).
const PING_INTERVAL_IN_JAM_SECS: u64 = 4;

/// Ping interval while idle (keeps Cloudflare's idle WebSocket proxy timeout alive).
const PING_INTERVAL_IDLE_SECS: u64 = 15;

/// Returns the default Nimbus Server WebSocket URL, honoring `NIMBUS_JAM_SERVER_URL` if set.
pub fn default_jam_ws_url() -> String {
    if let Ok(raw) = std::env::var(JAM_SERVER_URL_ENV)
        && let Some(norm) = normalize_ws_url(&raw)
    {
        return norm;
    }
    DEFAULT_JAM_WS_URL.to_string()
}

/// Returns `"portable"` if `portable.flag` sits next to the executable, otherwise `"setup"`.
pub fn detect_install_type() -> &'static str {
    let is_portable = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join("portable.flag").exists()))
        .unwrap_or(false);
    if is_portable { "portable" } else { "setup" }
}

/// Derives the corresponding HTTP(S) `/health` URL from a Nimbus Server WebSocket URL.
pub fn health_url_from_ws_url(ws_url: &str) -> Option<String> {
    let base = api_base_url_from_ws_url(ws_url)?;
    Some(format!("{base}/health"))
}

/// Derives the corresponding HTTP(S) API base URL (without trailing slash) from a WebSocket URL.
pub fn api_base_url_from_ws_url(ws_url: &str) -> Option<String> {
    let norm = normalize_ws_url(ws_url)?;
    let mut parsed = url::Url::parse(&norm).ok()?;
    let http_scheme = match parsed.scheme() {
        "wss" => "https",
        "ws" => "http",
        _ => return None,
    };
    parsed.set_scheme(http_scheme).ok()?;
    parsed.set_path("");
    parsed.set_query(None);
    parsed.set_fragment(None);
    Some(parsed.to_string().trim_end_matches('/').to_string())
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct JamTrack {
    pub id: u64,
    #[serde(default)]
    pub urn: Option<String>,
    pub title: String,
    pub artist: String,
    #[serde(default)]
    pub artwork_url: Option<String>,
    #[serde(default)]
    pub permalink_url: Option<String>,
    #[serde(default)]
    pub duration_ms: u64,
    #[serde(default)]
    pub added_by_id: Option<u64>,
    #[serde(default)]
    pub added_by_name: Option<String>,
}

impl JamTrack {
    pub fn from_track(t: &Track) -> Self {
        Self {
            id: t.id,
            urn: Some(format!("soundcloud:tracks:{}", t.id)),
            title: t.title.clone(),
            artist: t.user.display_name().to_string(),
            artwork_url: t.best_artwork_url(),
            permalink_url: t.permalink_url.clone(),
            duration_ms: t.duration_ms(),
            added_by_id: None,
            added_by_name: None,
        }
    }

    pub fn to_stub_track(&self) -> Track {
        Track {
            id: self.id,
            title: self.title.clone(),
            user: UserProfile {
                username: self.artist.clone(),
                ..UserProfile::default()
            },
            artwork_url: self.artwork_url.clone(),
            permalink_url: self.permalink_url.clone(),
            duration: self.duration_ms,
            ..Track::default()
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FriendPresence {
    pub sc_user_id: u64,
    pub username: String,
    #[serde(default)]
    pub avatar_url: Option<String>,
    #[serde(default)]
    pub track_id: Option<u64>,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub artist: String,
    #[serde(default)]
    pub artwork_url: Option<String>,
    #[serde(default)]
    pub permalink_url: Option<String>,
    #[serde(default)]
    pub is_playing: bool,
    #[serde(default)]
    pub position_ms: u64,
    #[serde(default)]
    pub duration_ms: u64,
    #[serde(default)]
    pub updated_at_ms: u64,
    #[serde(default)]
    pub jam_code: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct JamMember {
    pub sc_user_id: u64,
    pub username: String,
    #[serde(default)]
    pub avatar_url: Option<String>,
    pub is_host: bool,
    #[serde(default)]
    pub role: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct JamRoomState {
    pub code: String,
    #[serde(default)]
    pub revision: u64,
    #[serde(default)]
    pub playback_epoch: u64,
    pub host_user_id: u64,
    #[serde(alias = "allow_guest_queue")]
    pub guests_can_add_to_queue: bool,
    #[serde(default)]
    pub current_track: Option<JamTrack>,
    pub is_playing: bool,
    pub position_ms: u64,
    pub updated_at_ms: u64,
    #[serde(default)]
    pub server_now_ms: u64,
    #[serde(default)]
    pub queue: Vec<JamTrack>,
    #[serde(default)]
    pub members: Vec<JamMember>,
}

impl JamRoomState {
    /// Returns the host's display name if present in the participant list.
    pub fn host_name(&self) -> Option<&str> {
        self.members
            .iter()
            .find(|m| m.sc_user_id == self.host_user_id || m.is_host)
            .map(|m| m.username.as_str())
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum JamEventKind {
    MemberJoined,
    MemberLeft,
    TrackAdded,
    TrackPlayNext,
    QueueUpdated,
    HostChanged,
    PermissionsChanged,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientMsg {
    Hello {
        sc_user_id: u64,
        username: String,
        #[serde(default)]
        avatar_url: Option<String>,
        #[serde(default)]
        friend_ids: Vec<u64>,
        #[serde(default = "default_true")]
        share_presence: bool,
        #[serde(default)]
        app_version: Option<String>,
        #[serde(default)]
        install_type: Option<String>,
    },
    UpdateFriends {
        friend_ids: Vec<u64>,
    },
    SetSharePresence {
        share_presence: bool,
    },
    PresenceUpdate {
        #[serde(default)]
        track_id: Option<u64>,
        title: String,
        artist: String,
        #[serde(default)]
        artwork_url: Option<String>,
        #[serde(default)]
        permalink_url: Option<String>,
        is_playing: bool,
        position_ms: u64,
        #[serde(default)]
        duration_ms: u64,
        updated_at_ms: u64,
        #[serde(default)]
        jam_code: Option<String>,
    },
    ClearPresence,
    JamCreate {
        #[serde(default)]
        track: Option<JamTrack>,
        #[serde(default)]
        is_playing: bool,
        #[serde(default)]
        position_ms: u64,
        #[serde(default)]
        queue: Vec<JamTrack>,
        #[serde(default = "default_true")]
        guests_can_add_to_queue: bool,
    },
    JamJoin {
        code: String,
    },
    JamLeave,
    JamEnd,
    JamSync {
        #[serde(default)]
        track: Option<JamTrack>,
        is_playing: bool,
        position_ms: u64,
        updated_at_ms: u64,
    },
    JamPlayTrack {
        track: JamTrack,
        #[serde(default)]
        position_ms: u64,
        #[serde(default = "default_true")]
        is_playing: bool,
    },
    JamSetPlaying {
        is_playing: bool,
        position_ms: u64,
    },
    JamSeek {
        position_ms: u64,
    },
    JamAdvanceQueue,
    JamQueueAdd {
        track: JamTrack,
    },
    JamQueuePlayNext {
        track: JamTrack,
    },
    JamQueueRemove {
        index: usize,
        #[serde(default)]
        track_id: Option<u64>,
    },
    JamQueueMove {
        from: usize,
        to: usize,
    },
    JamQueueJump {
        index: usize,
        #[serde(default)]
        track_id: Option<u64>,
    },
    JamQueueClear,
    JamQueueSet {
        queue: Vec<JamTrack>,
    },
    JamSetPermissions {
        guests_can_add_to_queue: bool,
    },
    JamRequestSnapshot,
    Ping {
        client_ts_ms: u64,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerMsg {
    Welcome {
        session_id: String,
        server_ts_ms: u64,
    },
    FriendsSnapshot {
        presences: Vec<FriendPresence>,
    },
    FriendPresenceChanged {
        presence: FriendPresence,
    },
    FriendPresenceRemoved {
        sc_user_id: u64,
    },
    JamState {
        room: JamRoomState,
    },
    JamEvent {
        code: String,
        kind: JamEventKind,
        username: String,
        #[serde(default)]
        detail: Option<String>,
    },
    JamLeft {
        #[serde(default)]
        reason: Option<String>,
    },
    RoomClosed {
        code: String,
        reason: String,
    },
    Error {
        message: String,
    },
    Pong {
        client_ts_ms: u64,
        server_ts_ms: u64,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum JamConnectionStatus {
    #[default]
    Disconnected,
    Connecting,
    Connected,
}

#[derive(Debug, Clone)]
pub enum JamIncoming {
    StatusChanged {
        status: JamConnectionStatus,
        error: Option<String>,
    },
    FriendsSnapshot(Vec<FriendPresence>),
    FriendPresenceChanged(FriendPresence),
    FriendPresenceRemoved(u64),
    RoomState(JamRoomState),
    RoomEvent {
        code: String,
        kind: JamEventKind,
        username: String,
        detail: Option<String>,
    },
    RoomLeft {
        reason: Option<String>,
    },
    RoomClosed {
        code: String,
        reason: String,
    },
    PingUpdated {
        ping_ms: u64,
        server_offset_ms: i64,
    },
    ServerError(String),
}

#[derive(Debug, Clone)]
pub struct PresencePayload {
    pub track_id: Option<u64>,
    pub title: String,
    pub artist: String,
    pub artwork_url: Option<String>,
    pub permalink_url: Option<String>,
    pub is_playing: bool,
    pub position_ms: u64,
    pub duration_ms: u64,
    pub jam_code: Option<String>,
}

#[derive(Debug, Clone)]
enum WorkerCmd {
    SetUrl(String),
    Reconnect,
    Identify {
        sc_user_id: u64,
        username: String,
        avatar_url: Option<String>,
        friend_ids: Vec<u64>,
        share_presence: bool,
    },
    UpdateFriends(Vec<u64>),
    SetSharePresence(bool),
    SendPresence(PresencePayload),
    ClearPresence,
    SendMsg(ClientMsg),
}

/// Callback invoked whenever the background worker enqueues a [`JamIncoming`] event
/// so the host UI wakes up immediately instead of waiting for the next idle timer tick.
pub type JamWakeFn = std::sync::Arc<dyn Fn() + Send + Sync>;

/// Handle to the resilient background Nimbus Server WebSocket worker.
#[derive(Clone)]
pub struct JamClient {
    tx: mpsc::UnboundedSender<WorkerCmd>,
}

impl JamClient {
    /// Spawns the background WebSocket worker on `rt`.
    pub fn spawn(
        rt: &tokio::runtime::Handle,
        initial_url: String,
    ) -> (Self, mpsc::UnboundedReceiver<JamIncoming>) {
        Self::spawn_with_wake(rt, initial_url, None)
    }

    /// Spawns the background WebSocket worker on `rt` with an optional UI wake callback.
    pub fn spawn_with_wake(
        rt: &tokio::runtime::Handle,
        initial_url: String,
        on_event: Option<JamWakeFn>,
    ) -> (Self, mpsc::UnboundedReceiver<JamIncoming>) {
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let (evt_tx, evt_rx) = mpsc::unbounded_channel();
        rt.spawn(worker_loop(initial_url, cmd_rx, evt_tx, on_event));
        (Self { tx: cmd_tx }, evt_rx)
    }

    pub fn set_server_url(&self, url: String) {
        let _ = self.tx.send(WorkerCmd::SetUrl(url));
    }

    pub fn reconnect(&self) {
        let _ = self.tx.send(WorkerCmd::Reconnect);
    }

    pub fn identify(
        &self,
        sc_user_id: u64,
        username: String,
        avatar_url: Option<String>,
        friend_ids: Vec<u64>,
        share_presence: bool,
    ) {
        let _ = self.tx.send(WorkerCmd::Identify {
            sc_user_id,
            username,
            avatar_url,
            friend_ids,
            share_presence,
        });
    }

    pub fn update_friends(&self, friend_ids: Vec<u64>) {
        let _ = self.tx.send(WorkerCmd::UpdateFriends(friend_ids));
    }

    pub fn set_share_presence(&self, share: bool) {
        let _ = self.tx.send(WorkerCmd::SetSharePresence(share));
    }

    pub fn send_presence(&self, payload: PresencePayload) {
        let _ = self.tx.send(WorkerCmd::SendPresence(payload));
    }

    pub fn clear_presence(&self) {
        let _ = self.tx.send(WorkerCmd::ClearPresence);
    }

    pub fn create_room(
        &self,
        track: Option<JamTrack>,
        is_playing: bool,
        position_ms: u64,
        queue: Vec<JamTrack>,
        guests_can_add_to_queue: bool,
    ) {
        let _ = self.tx.send(WorkerCmd::SendMsg(ClientMsg::JamCreate {
            track,
            is_playing,
            position_ms,
            queue,
            guests_can_add_to_queue,
        }));
    }

    pub fn join_room(&self, code: String) {
        let _ = self
            .tx
            .send(WorkerCmd::SendMsg(ClientMsg::JamJoin { code }));
    }

    pub fn leave_room(&self) {
        let _ = self.tx.send(WorkerCmd::SendMsg(ClientMsg::JamLeave));
    }

    pub fn end_room(&self) {
        let _ = self.tx.send(WorkerCmd::SendMsg(ClientMsg::JamEnd));
    }

    pub fn request_snapshot(&self) {
        let _ = self
            .tx
            .send(WorkerCmd::SendMsg(ClientMsg::JamRequestSnapshot));
    }

    pub fn sync_room(&self, track: Option<JamTrack>, is_playing: bool, position_ms: u64) {
        let _ = self.tx.send(WorkerCmd::SendMsg(ClientMsg::JamSync {
            track,
            is_playing,
            position_ms,
            updated_at_ms: now_unix_ms(),
        }));
    }

    pub fn play_track(&self, track: JamTrack, position_ms: u64, is_playing: bool) {
        let _ = self.tx.send(WorkerCmd::SendMsg(ClientMsg::JamPlayTrack {
            track,
            position_ms,
            is_playing,
        }));
    }

    pub fn set_playing(&self, is_playing: bool, position_ms: u64) {
        let _ = self.tx.send(WorkerCmd::SendMsg(ClientMsg::JamSetPlaying {
            is_playing,
            position_ms,
        }));
    }

    pub fn seek(&self, position_ms: u64) {
        let _ = self
            .tx
            .send(WorkerCmd::SendMsg(ClientMsg::JamSeek { position_ms }));
    }

    pub fn advance_queue(&self) {
        let _ = self.tx.send(WorkerCmd::SendMsg(ClientMsg::JamAdvanceQueue));
    }

    pub fn add_to_queue(&self, track: JamTrack) {
        let _ = self
            .tx
            .send(WorkerCmd::SendMsg(ClientMsg::JamQueueAdd { track }));
    }

    pub fn play_next(&self, track: JamTrack) {
        let _ = self
            .tx
            .send(WorkerCmd::SendMsg(ClientMsg::JamQueuePlayNext { track }));
    }

    pub fn remove_from_queue(&self, index: usize, track_id: Option<u64>) {
        let _ = self.tx.send(WorkerCmd::SendMsg(ClientMsg::JamQueueRemove {
            index,
            track_id,
        }));
    }

    pub fn move_queue_item(&self, from: usize, to: usize) {
        let _ = self
            .tx
            .send(WorkerCmd::SendMsg(ClientMsg::JamQueueMove { from, to }));
    }

    pub fn jump_to_queue(&self, index: usize, track_id: Option<u64>) {
        let _ = self.tx.send(WorkerCmd::SendMsg(ClientMsg::JamQueueJump {
            index,
            track_id,
        }));
    }

    pub fn clear_queue(&self) {
        let _ = self.tx.send(WorkerCmd::SendMsg(ClientMsg::JamQueueClear));
    }

    pub fn set_queue(&self, queue: Vec<JamTrack>) {
        let _ = self
            .tx
            .send(WorkerCmd::SendMsg(ClientMsg::JamQueueSet { queue }));
    }

    pub fn set_permissions(&self, guests_can_add_to_queue: bool) {
        let _ = self
            .tx
            .send(WorkerCmd::SendMsg(ClientMsg::JamSetPermissions {
                guests_can_add_to_queue,
            }));
    }
}

/// Returns current UNIX epoch timestamp in milliseconds.
#[inline]
pub fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

/// Normalizes a user-entered Nimbus Server address into a valid `ws://` or `wss://` endpoint.
pub fn normalize_ws_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let with_scheme = if trimmed.starts_with("ws://") || trimmed.starts_with("wss://") {
        trimmed.to_string()
    } else if let Some(rest) = trimmed.strip_prefix("http://") {
        format!("ws://{rest}")
    } else if let Some(rest) = trimmed.strip_prefix("https://") {
        format!("wss://{rest}")
    } else {
        format!("ws://{trimmed}")
    };
    let mut parsed = url::Url::parse(&with_scheme).ok()?;
    if !matches!(parsed.scheme(), "ws" | "wss") || parsed.host_str().is_none() {
        return None;
    }
    if parsed.path().is_empty() || parsed.path() == "/" {
        parsed.set_path("/ws");
    }
    Some(parsed.to_string())
}

/// Computes `(rtt_ms, server_offset_ms)` from a Ping/Pong round-trip.
/// `server_offset_ms` represents `server_ts_ms - local_ts_ms` at the midpoint of the round-trip.
pub fn compute_rtt_and_offset(
    client_send_ms: u64,
    client_recv_ms: u64,
    server_ts_ms: u64,
) -> (u64, i64) {
    let rtt = client_recv_ms.saturating_sub(client_send_ms);
    let midpoint_local = client_send_ms.saturating_add(rtt / 2);
    let offset = (server_ts_ms as i128 - midpoint_local as i128)
        .clamp(i64::MIN as i128, i64::MAX as i128) as i64;
    (rtt, offset)
}

/// Sliding-window clock estimator that averages the lowest-RTT samples from the last few pings
/// to produce a jitter-resistant `clock_offset_ms` (`server_now ≈ local_now + clock_offset_ms`).
#[derive(Debug, Clone, Default)]
pub struct ClockEstimator {
    samples: std::collections::VecDeque<(u64, i64)>,
}

impl ClockEstimator {
    const MAX_SAMPLES: usize = 8;
    const BEST_SAMPLES: usize = 4;

    pub fn record(&mut self, rtt_ms: u64, offset_ms: i64) -> (u64, i64) {
        if self.samples.len() >= Self::MAX_SAMPLES {
            self.samples.pop_front();
        }
        self.samples.push_back((rtt_ms, offset_ms));
        self.estimate().unwrap_or((rtt_ms, offset_ms))
    }

    pub fn estimate(&self) -> Option<(u64, i64)> {
        if self.samples.is_empty() {
            return None;
        }
        let mut sorted: Vec<(u64, i64)> = self.samples.iter().copied().collect();
        sorted.sort_by_key(|(rtt, _)| *rtt);
        let take = sorted.len().min(Self::BEST_SAMPLES);
        let rtt_sum: u128 = sorted[..take].iter().map(|(r, _)| *r as u128).sum();
        let off_sum: i128 = sorted[..take].iter().map(|(_, o)| *o as i128).sum();
        Some(((rtt_sum / take as u128) as u64, (off_sum / take as i128) as i64))
    }

    pub fn reset(&mut self) {
        self.samples.clear();
    }
}

/// Computes the expected synchronized playback position (in ms) for a Jam room using
/// the server-side timestamp delta (`server_now_ms - updated_at_ms`) plus local monotonic
/// `elapsed_since_recv_ms` and one-way transit delay (`rtt_ms / 2`).
///
/// This completely eliminates local system clock skew as long as the server provides `server_now_ms`.
/// When `server_now_ms == 0` (older servers), falls back to NTP `server_offset_ms`.
pub fn compute_jam_sync_position_from_instant_ms(
    room: &JamRoomState,
    elapsed_since_recv_ms: u64,
    local_now_ms: u64,
    rtt_ms: u64,
    server_offset_ms: i64,
) -> u64 {
    let base = room.position_ms;
    if !room.is_playing {
        return base;
    }
    let elapsed_ms = if room.server_now_ms > 0 && room.updated_at_ms > 0 {
        let server_age_ms = room.server_now_ms.saturating_sub(room.updated_at_ms);
        let one_way_ms = rtt_ms.min(2_000) / 2;
        server_age_ms
            .saturating_add(one_way_ms)
            .saturating_add(elapsed_since_recv_ms)
    } else if room.updated_at_ms > 0 {
        let est_server_now = (local_now_ms as i128 + server_offset_ms as i128).max(0) as u64;
        est_server_now.saturating_sub(room.updated_at_ms)
    } else {
        elapsed_since_recv_ms
    };
    let projected = base.saturating_add(elapsed_ms);
    if let Some(ref tr) = room.current_track
        && tr.duration_ms > 0
    {
        projected.min(tr.duration_ms)
    } else {
        projected
    }
}

/// Computes the expected synchronized playback position (in ms) for a Jam room:
/// - if playing: `position_ms + max(0, server_now - updated_at_ms)` clamped to `duration_ms`
/// - if paused:  `position_ms`
///
/// `server_offset_ms` already accounts for RTT/2 via NTP midpoint estimation, so we do NOT
/// add `rtt_ms / 2` a second time.
pub fn compute_jam_sync_position_ms(
    room: &JamRoomState,
    local_now_ms: u64,
    _rtt_ms: u64,
    server_offset_ms: i64,
) -> u64 {
    let base = room.position_ms;
    if !room.is_playing {
        return base;
    }
    let est_server_now = (local_now_ms as i128 + server_offset_ms as i128).max(0) as u64;
    let elapsed_ms = if room.updated_at_ms > 0 {
        est_server_now.saturating_sub(room.updated_at_ms)
    } else {
        0
    };
    let projected = base.saturating_add(elapsed_ms);
    if let Some(ref tr) = room.current_track
        && tr.duration_ms > 0
    {
        projected.min(tr.duration_ms)
    } else {
        projected
    }
}

/// Returns `true` only if drift exceeds `JAM_SEEK_DRIFT_THRESHOLD_MS` (`> 500 ms`)
/// so micro-jitter never causes audible seek stutters.
#[inline]
pub fn should_seek_jam(local_pos_ms: u64, target_pos_ms: u64) -> bool {
    local_pos_ms.abs_diff(target_pos_ms) > JAM_SEEK_DRIFT_THRESHOLD_MS
}

/// Computes jittered exponential backoff (`1s -> 2s -> 4s -> 8s -> 16s -> 30s` + `0..=30%` jitter)
/// to avoid thundering-herd reconnect storms after edge/server restarts.
pub fn compute_backoff_delay(attempt: u32, jitter_seed: u64) -> Duration {
    let shift = attempt.min(5);
    let base_secs = (1u64 << shift).min(30);
    let base_ms = base_secs.saturating_mul(1_000);
    // Mix seed with SplitMix64 finalizer for uniform 0..=30% positive jitter.
    let mut z = jitter_seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^= z >> 31;
    let max_jitter_ms = (base_ms * 30) / 100;
    let jitter_ms = if max_jitter_ms > 0 {
        z % (max_jitter_ms + 1)
    } else {
        0
    };
    Duration::from_millis(base_ms.saturating_add(jitter_ms))
}

fn clamp_friend_ids(mut ids: Vec<u64>) -> Vec<u64> {
    if ids.len() > MAX_FRIEND_IDS {
        ids.truncate(MAX_FRIEND_IDS);
    }
    ids
}

fn build_ws_request(
    ws_url: &str,
) -> Result<tokio_tungstenite::tungstenite::handshake::client::Request, String> {
    let mut req = ws_url
        .into_client_request()
        .map_err(|e| format!("invalid WebSocket URL: {e}"))?;
    let ua = format!("Nimbus/{}", env!("CARGO_PKG_VERSION"));
    if let Ok(val) = http::HeaderValue::from_str(&ua) {
        req.headers_mut().insert(http::header::USER_AGENT, val);
    }
    Ok(req)
}

#[derive(Default, Clone)]
struct SavedIdentity {
    sc_user_id: u64,
    username: String,
    avatar_url: Option<String>,
    friend_ids: Vec<u64>,
    share_presence: bool,
}

#[inline]
fn emit_event(
    evt_tx: &mpsc::UnboundedSender<JamIncoming>,
    on_event: Option<&JamWakeFn>,
    event: JamIncoming,
) {
    if evt_tx.send(event).is_ok()
        && let Some(wake) = on_event
    {
        wake();
    }
}

async fn worker_loop(
    initial_url: String,
    mut cmd_rx: mpsc::UnboundedReceiver<WorkerCmd>,
    evt_tx: mpsc::UnboundedSender<JamIncoming>,
    on_event: Option<JamWakeFn>,
) {
    // Ensure rustls ring crypto provider is installed for wss:// connections.
    #[expect(
        deprecated,
        reason = "workspace uses rustls ring crypto provider without aws-lc-rs"
    )]
    let _ = rustls::crypto::ring::default_provider().install_default();

    let mut raw_url = initial_url;
    let mut identity: Option<SavedIdentity> = None;
    let mut last_presence: Option<PresencePayload> = None;
    let mut active_room_code: Option<String> = None;
    let mut pending_room_cmd: Option<ClientMsg> = None;
    // Set to `true` when joining/creating/reconnecting to a room; cleared on leave/end/close
    // so an in-flight `ServerMsg::JamState` arriving right after `JamLeave` never resurrects the room.
    let mut expecting_room_state = false;
    let mut clock_est = ClockEstimator::default();
    let mut backoff_attempt: u32 = 0;

    loop {
        let Some(ws_url) = normalize_ws_url(&raw_url) else {
            emit_event(
                &evt_tx,
                on_event.as_ref(),
                JamIncoming::StatusChanged {
                    status: JamConnectionStatus::Disconnected,
                    error: None,
                },
            );
            match cmd_rx.recv().await {
                Some(cmd) => {
                    apply_cached_cmd(
                        cmd,
                        &mut raw_url,
                        &mut identity,
                        &mut last_presence,
                        &mut active_room_code,
                        &mut pending_room_cmd,
                        &mut expecting_room_state,
                    );
                    backoff_attempt = 0;
                    continue;
                }
                None => return,
            }
        };

        // Wait until we have a SoundCloud user identity before connecting so we don't hold
        // anonymous sockets while the user is still on the login screen.
        if identity.is_none() {
            match cmd_rx.recv().await {
                Some(cmd) => {
                    apply_cached_cmd(
                        cmd,
                        &mut raw_url,
                        &mut identity,
                        &mut last_presence,
                        &mut active_room_code,
                        &mut pending_room_cmd,
                        &mut expecting_room_state,
                    );
                    backoff_attempt = 0;
                    continue;
                }
                None => return,
            }
        }

        emit_event(
            &evt_tx,
            on_event.as_ref(),
            JamIncoming::StatusChanged {
                status: JamConnectionStatus::Connecting,
                error: None,
            },
        );

        let ws_req = match build_ws_request(&ws_url) {
            Ok(req) => req,
            Err(err) => {
                emit_event(
                    &evt_tx,
                    on_event.as_ref(),
                    JamIncoming::StatusChanged {
                        status: JamConnectionStatus::Disconnected,
                        error: Some(err),
                    },
                );
                let delay = compute_backoff_delay(backoff_attempt, now_unix_ms());
                if !wait_backoff_or_cmd(
                    delay,
                    &mut cmd_rx,
                    &mut raw_url,
                    &mut identity,
                    &mut last_presence,
                    &mut active_room_code,
                    &mut pending_room_cmd,
                    &mut expecting_room_state,
                )
                .await
                {
                    return;
                }
                backoff_attempt = backoff_attempt.saturating_add(1);
                continue;
            }
        };

        let connect_res =
            tokio::time::timeout(Duration::from_secs(10), connect_async(ws_req)).await;
        let ws_stream = match connect_res {
            Ok(Ok((stream, _))) => stream,
            Ok(Err(err)) => {
                emit_event(
                    &evt_tx,
                    on_event.as_ref(),
                    JamIncoming::StatusChanged {
                        status: JamConnectionStatus::Disconnected,
                        error: Some(err.to_string()),
                    },
                );
                let delay = compute_backoff_delay(backoff_attempt, now_unix_ms());
                if !wait_backoff_or_cmd(
                    delay,
                    &mut cmd_rx,
                    &mut raw_url,
                    &mut identity,
                    &mut last_presence,
                    &mut active_room_code,
                    &mut pending_room_cmd,
                    &mut expecting_room_state,
                )
                .await
                {
                    return;
                }
                backoff_attempt = backoff_attempt.saturating_add(1);
                continue;
            }
            Err(_) => {
                emit_event(
                    &evt_tx,
                    on_event.as_ref(),
                    JamIncoming::StatusChanged {
                        status: JamConnectionStatus::Disconnected,
                        error: Some("Connection timed out".to_string()),
                    },
                );
                let delay = compute_backoff_delay(backoff_attempt, now_unix_ms());
                if !wait_backoff_or_cmd(
                    delay,
                    &mut cmd_rx,
                    &mut raw_url,
                    &mut identity,
                    &mut last_presence,
                    &mut active_room_code,
                    &mut pending_room_cmd,
                    &mut expecting_room_state,
                )
                .await
                {
                    return;
                }
                backoff_attempt = backoff_attempt.saturating_add(1);
                continue;
            }
        };

        let connected_at = Instant::now();
        let mut received_welcome = false;
        let mut in_jam_room = active_room_code.is_some();
        let mut fast_pings_remaining: u8 = 3;
        clock_est.reset();

        emit_event(
            &evt_tx,
            on_event.as_ref(),
            JamIncoming::StatusChanged {
                status: JamConnectionStatus::Connected,
                error: None,
            },
        );

        let (mut sink, mut stream) = ws_stream.split();

        // Immediately send Hello + Ping + cached presence (+ pending room cmd or auto-rejoin).
        let mut handshake_ok = true;
        if let Some(ref id) = identity {
            let hello = ClientMsg::Hello {
                sc_user_id: id.sc_user_id,
                username: id.username.clone(),
                avatar_url: id.avatar_url.clone(),
                friend_ids: clamp_friend_ids(id.friend_ids.clone()),
                share_presence: id.share_presence,
                app_version: Some(env!("CARGO_PKG_VERSION").to_string()),
                install_type: Some(detect_install_type().to_string()),
            };
            if send_json(&mut sink, &hello).await.is_err() {
                handshake_ok = false;
            } else {
                if id.share_presence
                    && let Some(ref p) = last_presence
                {
                    let msg = presence_to_msg(p);
                    let _ = send_json(&mut sink, &msg).await;
                }
                if let Some(pending) = pending_room_cmd.take() {
                    expecting_room_state = true;
                    if send_json(&mut sink, &pending).await.is_err() {
                        pending_room_cmd = Some(pending);
                        handshake_ok = false;
                    }
                } else if let Some(ref code) = active_room_code {
                    expecting_room_state = true;
                    if send_json(
                        &mut sink,
                        &ClientMsg::JamJoin { code: code.clone() },
                    )
                    .await
                    .is_err()
                    {
                        handshake_ok = false;
                    }
                }
            }
        }
        if handshake_ok {
            let _ = send_json(
                &mut sink,
                &ClientMsg::Ping {
                    client_ts_ms: now_unix_ms(),
                },
            )
            .await;
        }

        let mut last_ping_sent = Instant::now();
        let mut last_pong = Instant::now();
        let mut reconnect_now = false;

        if handshake_ok {
            loop {
                let desired_cadence = if fast_pings_remaining > 0 {
                    Duration::from_millis(500)
                } else if in_jam_room {
                    Duration::from_secs(PING_INTERVAL_IN_JAM_SECS)
                } else {
                    Duration::from_secs(PING_INTERVAL_IDLE_SECS)
                };
                let pong_timeout = Duration::from_secs(30);
                let next_ping_wait = desired_cadence.saturating_sub(last_ping_sent.elapsed());
                let next_timeout_wait = pong_timeout.saturating_sub(last_pong.elapsed());
                let sleep_dur = next_ping_wait.min(next_timeout_wait).max(Duration::from_millis(50));

                tokio::select! {
                    _ = tokio::time::sleep(sleep_dur) => {
                        if last_pong.elapsed() > pong_timeout {
                            tracing::warn!("nimbus jam websocket pong timeout; reconnecting");
                            break;
                        }
                        if last_ping_sent.elapsed() >= desired_cadence {
                            last_ping_sent = Instant::now();
                            fast_pings_remaining = fast_pings_remaining.saturating_sub(1);
                            if send_json(&mut sink, &ClientMsg::Ping { client_ts_ms: now_unix_ms() }).await.is_err() {
                                break;
                            }
                        }
                    }
                    maybe_cmd = cmd_rx.recv() => {
                        let Some(cmd) = maybe_cmd else {
                            let _ = sink.close().await;
                            return;
                        };
                        match cmd {
                            WorkerCmd::SetUrl(next_url) => {
                                if raw_url.trim() != next_url.trim() {
                                    raw_url = next_url;
                                    backoff_attempt = 0;
                                    reconnect_now = true;
                                    break;
                                }
                            }
                            WorkerCmd::Reconnect => {
                                backoff_attempt = 0;
                                reconnect_now = true;
                                break;
                            }
                            WorkerCmd::Identify { sc_user_id, username, avatar_url, friend_ids, share_presence } => {
                                let friend_ids = clamp_friend_ids(friend_ids);
                                identity = Some(SavedIdentity {
                                    sc_user_id,
                                    username: username.clone(),
                                    avatar_url: avatar_url.clone(),
                                    friend_ids: friend_ids.clone(),
                                    share_presence,
                                });
                                let msg = ClientMsg::Hello {
                                    sc_user_id,
                                    username,
                                    avatar_url,
                                    friend_ids,
                                    share_presence,
                                    app_version: Some(env!("CARGO_PKG_VERSION").to_string()),
                                    install_type: Some(detect_install_type().to_string()),
                                };
                                if send_json(&mut sink, &msg).await.is_err() {
                                    break;
                                }
                            }
                            WorkerCmd::UpdateFriends(friend_ids) => {
                                let friend_ids = clamp_friend_ids(friend_ids);
                                if let Some(ref mut id) = identity {
                                    id.friend_ids = friend_ids.clone();
                                }
                                if send_json(&mut sink, &ClientMsg::UpdateFriends { friend_ids }).await.is_err() {
                                    break;
                                }
                            }
                            WorkerCmd::SetSharePresence(share) => {
                                if let Some(ref mut id) = identity {
                                    id.share_presence = share;
                                }
                                if send_json(&mut sink, &ClientMsg::SetSharePresence { share_presence: share }).await.is_err() {
                                    break;
                                }
                                if share
                                    && let Some(ref p) = last_presence
                                {
                                    let _ = send_json(&mut sink, &presence_to_msg(p)).await;
                                }
                            }
                            WorkerCmd::SendPresence(p) => {
                                last_presence = Some(p.clone());
                                if identity.as_ref().is_none_or(|id| id.share_presence)
                                    && send_json(&mut sink, &presence_to_msg(&p)).await.is_err()
                                {
                                    break;
                                }
                            }
                            WorkerCmd::ClearPresence => {
                                last_presence = None;
                                if send_json(&mut sink, &ClientMsg::ClearPresence).await.is_err() {
                                    break;
                                }
                            }
                            WorkerCmd::SendMsg(msg) => {
                                match msg {
                                    ClientMsg::JamLeave | ClientMsg::JamEnd => {
                                        active_room_code = None;
                                        in_jam_room = false;
                                        pending_room_cmd = None;
                                        expecting_room_state = false;
                                    }
                                    ClientMsg::JamJoin { .. }
                                    | ClientMsg::JamCreate { .. }
                                    | ClientMsg::JamRequestSnapshot => {
                                        expecting_room_state = true;
                                    }
                                    _ => {}
                                }
                                if send_json(&mut sink, &msg).await.is_err() {
                                    if matches!(msg, ClientMsg::JamJoin { .. } | ClientMsg::JamCreate { .. }) {
                                        pending_room_cmd = Some(msg);
                                    }
                                    break;
                                }
                            }
                        }
                    }
                    maybe_ws = stream.next() => {
                        match maybe_ws {
                            Some(Ok(Message::Text(txt))) => {
                                last_pong = Instant::now();
                                if let Ok(srv) = serde_json::from_str::<ServerMsg>(&txt) {
                                    match srv {
                                        ServerMsg::Welcome { .. } => {
                                            received_welcome = true;
                                        }
                                        ServerMsg::Pong { client_ts_ms, server_ts_ms } => {
                                            let recv_ms = now_unix_ms();
                                            let (raw_rtt, raw_offset) =
                                                compute_rtt_and_offset(client_ts_ms, recv_ms, server_ts_ms);
                                            let (ping_ms, server_offset_ms) =
                                                clock_est.record(raw_rtt, raw_offset);
                                            // Avoid waking the GPUI loop on idle background pongs when not in a Jam room.
                                            let notify = if in_jam_room { on_event.as_ref() } else { None };
                                            emit_event(
                                                &evt_tx,
                                                notify,
                                                JamIncoming::PingUpdated {
                                                    ping_ms,
                                                    server_offset_ms,
                                                },
                                            );
                                        }
                                        ServerMsg::FriendsSnapshot { presences } => {
                                            emit_event(
                                                &evt_tx,
                                                on_event.as_ref(),
                                                JamIncoming::FriendsSnapshot(presences),
                                            );
                                        }
                                        ServerMsg::FriendPresenceChanged { presence } => {
                                            emit_event(
                                                &evt_tx,
                                                on_event.as_ref(),
                                                JamIncoming::FriendPresenceChanged(presence),
                                            );
                                        }
                                        ServerMsg::FriendPresenceRemoved { sc_user_id } => {
                                            emit_event(
                                                &evt_tx,
                                                on_event.as_ref(),
                                                JamIncoming::FriendPresenceRemoved(sc_user_id),
                                            );
                                        }
                                        ServerMsg::JamState { room } => {
                                            if !expecting_room_state && !in_jam_room {
                                                // Drop stale in-flight snapshot arriving after JamLeave/JamEnd.
                                                continue;
                                            }
                                            in_jam_room = true;
                                            expecting_room_state = true;
                                            active_room_code = Some(room.code.clone());
                                            emit_event(
                                                &evt_tx,
                                                on_event.as_ref(),
                                                JamIncoming::RoomState(room),
                                            );
                                        }
                                        ServerMsg::JamEvent { code, kind, username, detail } => {
                                            if !in_jam_room && !expecting_room_state {
                                                continue;
                                            }
                                            emit_event(
                                                &evt_tx,
                                                on_event.as_ref(),
                                                JamIncoming::RoomEvent {
                                                    code,
                                                    kind,
                                                    username,
                                                    detail,
                                                },
                                            );
                                        }
                                        ServerMsg::JamLeft { reason } => {
                                            in_jam_room = false;
                                            active_room_code = None;
                                            expecting_room_state = false;
                                            emit_event(
                                                &evt_tx,
                                                on_event.as_ref(),
                                                JamIncoming::RoomLeft { reason },
                                            );
                                        }
                                        ServerMsg::RoomClosed { code, reason } => {
                                            in_jam_room = false;
                                            active_room_code = None;
                                            expecting_room_state = false;
                                            emit_event(
                                                &evt_tx,
                                                on_event.as_ref(),
                                                JamIncoming::RoomClosed { code, reason },
                                            );
                                        }
                                        ServerMsg::Error { message } => {
                                            let lower = message.to_ascii_lowercase();
                                            if lower.contains("jam room not found")
                                                || lower.contains("invalid room code")
                                                || lower.contains("not in a jam room")
                                            {
                                                in_jam_room = false;
                                                active_room_code = None;
                                                expecting_room_state = false;
                                            }
                                            emit_event(
                                                &evt_tx,
                                                on_event.as_ref(),
                                                JamIncoming::ServerError(message),
                                            );
                                        }
                                    }
                                }
                            }
                            Some(Ok(Message::Ping(payload))) => {
                                last_pong = Instant::now();
                                let _ = sink.send(Message::Pong(payload)).await;
                            }
                            Some(Ok(Message::Pong(_))) => {
                                last_pong = Instant::now();
                            }
                            Some(Ok(Message::Close(_))) | Some(Err(_)) | None => {
                                break;
                            }
                            Some(Ok(_)) => {}
                        }
                    }
                }
            }
        }

        let _ = sink.close().await;
        emit_event(
            &evt_tx,
            on_event.as_ref(),
            JamIncoming::StatusChanged {
                status: JamConnectionStatus::Disconnected,
                error: None,
            },
        );
        if received_welcome && connected_at.elapsed() >= Duration::from_secs(STABLE_SESSION_RESET_SECS) {
            backoff_attempt = 0;
        }
        if !reconnect_now {
            let delay = compute_backoff_delay(backoff_attempt, now_unix_ms());
            if !wait_backoff_or_cmd(
                delay,
                &mut cmd_rx,
                &mut raw_url,
                &mut identity,
                &mut last_presence,
                &mut active_room_code,
                &mut pending_room_cmd,
                &mut expecting_room_state,
            )
            .await
            {
                return;
            }
            backoff_attempt = backoff_attempt.saturating_add(1);
        }
    }
}

fn presence_to_msg(p: &PresencePayload) -> ClientMsg {
    ClientMsg::PresenceUpdate {
        track_id: p.track_id,
        title: p.title.clone(),
        artist: p.artist.clone(),
        artwork_url: p.artwork_url.clone(),
        permalink_url: p.permalink_url.clone(),
        is_playing: p.is_playing,
        position_ms: p.position_ms,
        duration_ms: p.duration_ms,
        updated_at_ms: now_unix_ms(),
        jam_code: p.jam_code.clone(),
    }
}

async fn send_json<S>(sink: &mut S, msg: &ClientMsg) -> Result<(), ()>
where
    S: SinkExt<Message> + Unpin,
{
    let mut text = serde_json::to_string(msg).map_err(|_| ())?;
    if text.len() > MAX_OUTBOUND_FRAME_BYTES
        && let ClientMsg::JamCreate {
            track,
            is_playing,
            position_ms,
            guests_can_add_to_queue,
            ..
        } = msg
    {
        // Never silently drop room creation because of a large initial queue.
        let compact = ClientMsg::JamCreate {
            track: track.clone(),
            is_playing: *is_playing,
            position_ms: *position_ms,
            queue: Vec::new(),
            guests_can_add_to_queue: *guests_can_add_to_queue,
        };
        text = serde_json::to_string(&compact).map_err(|_| ())?;
    }
    if text.len() > MAX_OUTBOUND_FRAME_BYTES {
        tracing::warn!(
            bytes = text.len(),
            limit = MAX_OUTBOUND_FRAME_BYTES,
            "dropping oversized Nimbus Jam frame"
        );
        return Ok(());
    }
    sink.send(Message::text(text)).await.map_err(|_| ())
}

fn apply_cached_cmd(
    cmd: WorkerCmd,
    raw_url: &mut String,
    identity: &mut Option<SavedIdentity>,
    last_presence: &mut Option<PresencePayload>,
    active_room_code: &mut Option<String>,
    pending_room_cmd: &mut Option<ClientMsg>,
    expecting_room_state: &mut bool,
) -> bool {
    match cmd {
        WorkerCmd::SetUrl(u) => {
            *raw_url = u;
            true
        }
        WorkerCmd::Reconnect => true,
        WorkerCmd::Identify {
            sc_user_id,
            username,
            avatar_url,
            friend_ids,
            share_presence,
        } => {
            *identity = Some(SavedIdentity {
                sc_user_id,
                username,
                avatar_url,
                friend_ids: clamp_friend_ids(friend_ids),
                share_presence,
            });
            true
        }
        WorkerCmd::UpdateFriends(friend_ids) => {
            if let Some(id) = identity {
                id.friend_ids = clamp_friend_ids(friend_ids);
            }
            false
        }
        WorkerCmd::SetSharePresence(share) => {
            if let Some(id) = identity {
                id.share_presence = share;
            }
            false
        }
        WorkerCmd::SendPresence(p) => {
            *last_presence = Some(p);
            false
        }
        WorkerCmd::ClearPresence => {
            *last_presence = None;
            false
        }
        WorkerCmd::SendMsg(msg) => match msg {
            ClientMsg::JamLeave | ClientMsg::JamEnd => {
                *active_room_code = None;
                *pending_room_cmd = None;
                *expecting_room_state = false;
                false
            }
            ClientMsg::JamJoin { .. } | ClientMsg::JamCreate { .. } => {
                *pending_room_cmd = Some(msg);
                *expecting_room_state = true;
                true
            }
            _ => false,
        },
    }
}

#[allow(clippy::too_many_arguments)]
async fn wait_backoff_or_cmd(
    delay: Duration,
    cmd_rx: &mut mpsc::UnboundedReceiver<WorkerCmd>,
    raw_url: &mut String,
    identity: &mut Option<SavedIdentity>,
    last_presence: &mut Option<PresencePayload>,
    active_room_code: &mut Option<String>,
    pending_room_cmd: &mut Option<ClientMsg>,
    expecting_room_state: &mut bool,
) -> bool {
    let sleep = tokio::time::sleep(delay);
    tokio::pin!(sleep);
    loop {
        tokio::select! {
            _ = &mut sleep => return true,
            maybe_cmd = cmd_rx.recv() => {
                let Some(cmd) = maybe_cmd else {
                    return false;
                };
                if apply_cached_cmd(
                    cmd,
                    raw_url,
                    identity,
                    last_presence,
                    active_room_code,
                    pending_room_cmd,
                    expecting_room_state,
                ) {
                    return true;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_ws_and_wss_urls() {
        assert_eq!(
            normalize_ws_url("wss://admin.nimbusmusic.online"),
            Some("wss://admin.nimbusmusic.online/ws".to_string())
        );
        assert_eq!(
            normalize_ws_url(DEFAULT_JAM_WS_URL),
            Some("wss://admin.nimbusmusic.online/ws".to_string())
        );
        assert_eq!(
            health_url_from_ws_url(DEFAULT_JAM_WS_URL),
            Some(DEFAULT_JAM_HEALTH_URL.to_string())
        );
        assert_eq!(
            normalize_ws_url("https://admin.nimbusmusic.online/custom"),
            Some("wss://admin.nimbusmusic.online/custom".to_string())
        );
        assert_eq!(normalize_ws_url("   "), None);
    }

    #[test]
    fn backoff_is_exponential_bounded_and_jittered() {
        let d0 = compute_backoff_delay(0, 42);
        assert!(d0 >= Duration::from_millis(1_000) && d0 <= Duration::from_millis(1_300));
        let d3 = compute_backoff_delay(3, 99);
        assert!(d3 >= Duration::from_millis(8_000) && d3 <= Duration::from_millis(10_400));
        let d_cap = compute_backoff_delay(12, 12345);
        assert!(d_cap >= Duration::from_millis(30_000) && d_cap <= Duration::from_millis(39_000));
        // Distinct seeds produce distinct jittered delays within bounds
        let a = compute_backoff_delay(4, 1);
        let b = compute_backoff_delay(4, 2);
        assert_ne!(a, b);
    }

    #[test]
    fn friend_ids_clamped_below_frame_limit() {
        let big: Vec<u64> = (1..=6_500).collect();
        let clamped = clamp_friend_ids(big);
        assert_eq!(clamped.len(), MAX_FRIEND_IDS);
        let msg = ClientMsg::Hello {
            sc_user_id: 1,
            username: "tester".into(),
            avatar_url: None,
            friend_ids: clamped,
            share_presence: true,
            app_version: Some("1.0.0".into()),
            install_type: Some("setup".into()),
        };
        let encoded = serde_json::to_string(&msg).expect("serialize hello");
        assert!(encoded.len() < MAX_OUTBOUND_FRAME_BYTES);
    }

    #[test]
    fn clock_sync_and_drift_guard() {
        let (rtt, offset) = compute_rtt_and_offset(1_000, 1_060, 2_030);
        assert_eq!(rtt, 60);
        assert_eq!(offset, 1_000);

        let mut est = ClockEstimator::default();
        assert_eq!(est.record(100, 1_040), (100, 1_040));
        assert_eq!(est.record(40, 1_000), (70, 1_020));
        assert_eq!(est.record(42, 1_002), (60, 1_014));
        assert_eq!(est.record(38, 998), (55, 1_010));
        // A huge outlier spike with high RTT gets excluded from the best-4 average!
        let (est_rtt, est_off) = est.record(900, 2_500);
        assert_eq!(est_rtt, 55);
        assert_eq!(est_off, 1_010);

        let room = JamRoomState {
            code: "NMB-4K9".into(),
            revision: 1,
            playback_epoch: 1,
            host_user_id: 1,
            guests_can_add_to_queue: true,
            current_track: Some(JamTrack {
                id: 10,
                urn: Some("soundcloud:tracks:10".into()),
                title: "Song".into(),
                artist: "Artist".into(),
                artwork_url: None,
                permalink_url: None,
                duration_ms: 180_000,
                added_by_id: None,
                added_by_name: None,
            }),
            is_playing: true,
            position_ms: 10_000,
            updated_at_ms: 2_000,
            server_now_ms: 2_000,
            queue: Vec::new(),
            members: Vec::new(),
        };
        // local_now = 1_500 -> est_server_now = 2_500 -> elapsed = 500ms (no double RTT/2!)
        let expected = compute_jam_sync_position_ms(&room, 1_500, rtt, offset);
        assert_eq!(expected, 10_500);

        // Zero-skew monotonic projection using server_now_ms (immune to wildly wrong local clock!).
        let skewed_room = JamRoomState {
            updated_at_ms: 50_000,
            server_now_ms: 50_400, // 400ms old on server
            ..room.clone()
        };
        let proj = compute_jam_sync_position_from_instant_ms(
            &skewed_room,
            250,       // 250ms elapsed since arrival (monotonic)
            9_999_999, // completely bogus local wall clock
            60,        // rtt=60 -> one-way=30ms
            -999_999,  // completely bogus offset
        );
        assert_eq!(proj, 10_000 + 400 + 30 + 250);

        // Drift <= 500ms must NOT seek
        assert!(!should_seek_jam(10_500, 11_000));
        assert!(!should_seek_jam(10_500, 10_000));
        // Drift > 500ms MUST seek
        assert!(should_seek_jam(10_000, 10_501));
    }
}
