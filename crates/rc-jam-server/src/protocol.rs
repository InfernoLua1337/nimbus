//! Wire protocol types shared between Nimbus Server and desktop clients.

use serde::{Deserialize, Serialize};

fn default_true() -> bool {
    true
}

/// A track inside a Nimbus Jam room (currently playing or queued).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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

/// Live playback presence broadcast to connected friends.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FriendPresence {
    pub sc_user_id: u64,
    pub username: String,
    #[serde(default)]
    pub avatar_url: Option<String>,
    #[serde(default)]
    pub track_id: Option<u64>,
    pub title: String,
    pub artist: String,
    #[serde(default)]
    pub artwork_url: Option<String>,
    #[serde(default)]
    pub permalink_url: Option<String>,
    pub is_playing: bool,
    pub position_ms: u64,
    pub duration_ms: u64,
    pub updated_at_ms: u64,
    #[serde(default)]
    pub jam_code: Option<String>,
}

/// A participant inside a Nimbus Jam room.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JamMember {
    pub sc_user_id: u64,
    pub username: String,
    #[serde(default)]
    pub avatar_url: Option<String>,
    pub is_host: bool,
    #[serde(default)]
    pub role: String,
}

/// Authoritative snapshot of a Nimbus Jam room.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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
    pub queue: Vec<JamTrack>,
    pub members: Vec<JamMember>,
}

/// Event kinds emitted to Jam room participants for toast/activity notifications.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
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

/// Inbound JSON messages sent from clients to the server over WebSocket.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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

/// Outbound JSON messages sent from the server to clients over WebSocket.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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
