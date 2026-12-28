//! Pure in-RAM state hub for Friends Live Presence and Nimbus Jam Rooms.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use rand::Rng;
use tokio::sync::mpsc::UnboundedSender;

use crate::protocol::{
    ClientMsg, FriendPresence, JamEventKind, JamMember, JamRoomState, JamTrack, ServerMsg,
};

/// Shared thread-safe handle to [`HubState`]. Always drop lock guards before `.await`.
pub type SharedHub = Arc<Mutex<HubState>>;

/// Maximum number of friend user IDs stored per session.
pub const MAX_FRIEND_IDS: usize = 5_000;

/// Maximum number of queued tracks per Jam room.
pub const MAX_QUEUE_LEN: usize = 200;

/// Default TTL before an empty Jam room is reaped (5 minutes).
pub const DEFAULT_ROOM_TTL: Duration = Duration::from_secs(300);

/// Grace period for a disconnected Jam host to reconnect before closing the room.
pub const HOST_DISCONNECT_GRACE: Duration = Duration::from_secs(10);

const ROOM_PREFIX: &str = "NMB-";
const CODE_ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";

/// Returns current Unix epoch time in milliseconds.
#[must_use]
pub fn server_now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

/// Normalizes a user-supplied room code to `NMB-XXX` format.
///
/// Accepts `NMB-4K9`, `nmb-4k9`, `NMB4K9`, `NMB 4K9`, or bare 3-character suffix `4K9`.
#[must_use]
pub fn normalize_room_code(input: &str) -> Option<String> {
    let cleaned: String = input
        .trim()
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-')
        .map(|c| c.to_ascii_uppercase())
        .collect();

    if cleaned.len() == 3 && cleaned.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return Some(format!("{ROOM_PREFIX}{cleaned}"));
    }

    if cleaned.len() == 6
        && let Some(suffix) = cleaned.strip_prefix("NMB")
        && suffix.bytes().all(|b| b.is_ascii_alphanumeric())
    {
        return Some(format!("{ROOM_PREFIX}{suffix}"));
    }

    None
}

/// Runtime counters exposed by `GET /health`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HubStats {
    pub connections: usize,
    pub online_users: usize,
    pub active_rooms: usize,
    pub uptime_secs: u64,
}

#[derive(Debug, Clone)]
struct SessionUser {
    sc_user_id: u64,
    username: String,
    avatar_url: Option<String>,
    friend_ids: HashSet<u64>,
    share_presence: bool,
}

struct Session {
    tx: UnboundedSender<String>,
    user: Option<SessionUser>,
    room_code: Option<String>,
}

struct PresencePayload {
    track_id: Option<u64>,
    title: String,
    artist: String,
    artwork_url: Option<String>,
    permalink_url: Option<String>,
    is_playing: bool,
    position_ms: u64,
    duration_ms: u64,
    updated_at_ms: u64,
    jam_code: Option<String>,
}

#[derive(Debug, Clone)]
struct RoomMember {
    session_id: u64,
    sc_user_id: u64,
    username: String,
    avatar_url: Option<String>,
}

struct JamRoom {
    code: String,
    revision: u64,
    playback_epoch: u64,
    host_user_id: u64,
    guests_can_add_to_queue: bool,
    current_track: Option<JamTrack>,
    is_playing: bool,
    position_ms: u64,
    updated_at_ms: u64,
    queue: Vec<JamTrack>,
    members: Vec<RoomMember>,
    empty_since: Option<Instant>,
    host_disconnected_at: Option<Instant>,
}

impl JamRoom {
    fn bump_revision(&mut self) {
        self.revision = self.revision.saturating_add(1);
    }

    fn bump_playback_epoch(&mut self) {
        self.playback_epoch = self.playback_epoch.saturating_add(1);
    }

    fn to_wire(&self) -> JamRoomState {
        let members = self
            .members
            .iter()
            .map(|m| {
                let is_host = m.sc_user_id == self.host_user_id;
                JamMember {
                    sc_user_id: m.sc_user_id,
                    username: m.username.clone(),
                    avatar_url: m.avatar_url.clone(),
                    is_host,
                    role: if is_host {
                        "host".to_string()
                    } else {
                        "guest".to_string()
                    },
                }
            })
            .collect();

        JamRoomState {
            code: self.code.clone(),
            revision: self.revision,
            playback_epoch: self.playback_epoch,
            host_user_id: self.host_user_id,
            guests_can_add_to_queue: self.guests_can_add_to_queue,
            current_track: self.current_track.clone(),
            is_playing: self.is_playing,
            position_ms: self.position_ms,
            updated_at_ms: self.updated_at_ms,
            server_now_ms: server_now_ms(),
            queue: self.queue.clone(),
            members,
        }
    }
}

/// Pure in-RAM coordinator for connected sessions, friend presence, and Jam rooms.
pub struct HubState {
    started_at: Instant,
    next_session_id: u64,
    sessions: HashMap<u64, Session>,
    user_sessions: HashMap<u64, HashSet<u64>>,
    presences: HashMap<u64, FriendPresence>,
    rooms: HashMap<String, JamRoom>,
}

impl Default for HubState {
    fn default() -> Self {
        Self::new()
    }
}

impl HubState {
    /// Creates an empty in-RAM hub.
    #[must_use]
    pub fn new() -> Self {
        Self {
            started_at: Instant::now(),
            next_session_id: 1,
            sessions: HashMap::new(),
            user_sessions: HashMap::new(),
            presences: HashMap::new(),
            rooms: HashMap::new(),
        }
    }

    /// Creates an empty hub wrapped in `Arc<Mutex<_>>`.
    #[must_use]
    pub fn new_shared() -> SharedHub {
        Arc::new(Mutex::new(Self::new()))
    }

    /// Returns current server metrics for health checks.
    #[must_use]
    pub fn stats(&self) -> HubStats {
        HubStats {
            connections: self.sessions.len(),
            online_users: self.user_sessions.len(),
            active_rooms: self.rooms.len(),
            uptime_secs: self.started_at.elapsed().as_secs(),
        }
    }

    /// Registers a newly accepted WebSocket connection and returns its session ID.
    pub fn register_session(&mut self, tx: UnboundedSender<String>) -> u64 {
        let session_id = self.next_session_id;
        self.next_session_id = self.next_session_id.saturating_add(1);
        self.sessions.insert(
            session_id,
            Session {
                tx,
                user: None,
                room_code: None,
            },
        );
        session_id
    }

    /// Dispatches a parsed inbound [`ClientMsg`] for `session_id`.
    pub fn handle_message(&mut self, session_id: u64, msg: ClientMsg) {
        if !self.sessions.contains_key(&session_id) {
            return;
        }

        match msg {
            ClientMsg::Ping { client_ts_ms } => {
                self.send_to_session(
                    session_id,
                    &ServerMsg::Pong {
                        client_ts_ms,
                        server_ts_ms: server_now_ms(),
                    },
                );
            }
            ClientMsg::Hello {
                sc_user_id,
                username,
                avatar_url,
                friend_ids,
                share_presence,
            } => {
                self.handle_hello(
                    session_id,
                    sc_user_id,
                    username,
                    avatar_url,
                    friend_ids,
                    share_presence,
                );
            }
            ClientMsg::UpdateFriends { friend_ids } => {
                self.handle_update_friends(session_id, friend_ids);
            }
            ClientMsg::SetSharePresence { share_presence } => {
                self.handle_set_share_presence(session_id, share_presence);
            }
            ClientMsg::PresenceUpdate {
                track_id,
                title,
                artist,
                artwork_url,
                permalink_url,
                is_playing,
                position_ms,
                duration_ms,
                updated_at_ms,
                jam_code,
            } => {
                self.handle_presence_update(
                    session_id,
                    PresencePayload {
                        track_id,
                        title,
                        artist,
                        artwork_url,
                        permalink_url,
                        is_playing,
                        position_ms,
                        duration_ms,
                        updated_at_ms,
                        jam_code,
                    },
                );
            }
            ClientMsg::ClearPresence => {
                self.handle_clear_presence(session_id);
            }
            ClientMsg::JamCreate {
                track,
                is_playing,
                position_ms,
                queue,
                guests_can_add_to_queue,
            } => {
                self.handle_jam_create(
                    session_id,
                    track,
                    is_playing,
                    position_ms,
                    queue,
                    guests_can_add_to_queue,
                );
            }
            ClientMsg::JamJoin { code } => {
                self.handle_jam_join(session_id, &code);
            }
            ClientMsg::JamLeave => {
                self.handle_jam_leave(session_id);
            }
            ClientMsg::JamEnd => {
                self.handle_jam_end(session_id);
            }
            ClientMsg::JamSync {
                track,
                is_playing,
                position_ms,
                updated_at_ms: _,
            } => {
                self.handle_jam_sync(session_id, track, is_playing, position_ms);
            }
            ClientMsg::JamPlayTrack {
                track,
                position_ms,
                is_playing,
            } => {
                self.handle_jam_play_track(session_id, track, position_ms, is_playing);
            }
            ClientMsg::JamSetPlaying {
                is_playing,
                position_ms,
            } => {
                self.handle_jam_set_playing(session_id, is_playing, position_ms);
            }
            ClientMsg::JamSeek { position_ms } => {
                self.handle_jam_seek(session_id, position_ms);
            }
            ClientMsg::JamAdvanceQueue => {
                self.handle_jam_advance_queue(session_id);
            }
            ClientMsg::JamQueueAdd { track } => {
                self.handle_jam_queue_add(session_id, track);
            }
            ClientMsg::JamQueuePlayNext { track } => {
                self.handle_jam_queue_play_next(session_id, track);
            }
            ClientMsg::JamQueueRemove { index, track_id } => {
                self.handle_jam_queue_remove(session_id, index, track_id);
            }
            ClientMsg::JamQueueMove { from, to } => {
                self.handle_jam_queue_move(session_id, from, to);
            }
            ClientMsg::JamQueueJump { index, track_id } => {
                self.handle_jam_queue_jump(session_id, index, track_id);
            }
            ClientMsg::JamQueueClear => {
                self.handle_jam_queue_clear(session_id);
            }
            ClientMsg::JamQueueSet { queue } => {
                self.handle_jam_queue_set(session_id, queue);
            }
            ClientMsg::JamSetPermissions {
                guests_can_add_to_queue,
            } => {
                self.handle_jam_set_permissions(session_id, guests_can_add_to_queue);
            }
            ClientMsg::JamRequestSnapshot => {
                self.handle_jam_request_snapshot(session_id);
            }
        }
    }

    /// Cleans up a disconnected session, removing its presence if it was the user's last
    /// active connection and removing it from any Jam room (giving a disconnected host
    /// `HOST_DISCONNECT_GRACE` to reconnect before closing the room).
    pub fn disconnect(&mut self, session_id: u64) {
        self.leave_current_room(session_id, false, false);

        let Some(session) = self.sessions.remove(&session_id) else {
            return;
        };

        if let Some(user) = session.user {
            self.detach_user_session(user.sc_user_id, session_id);
        }
    }

    /// Closes any Jam room whose host has been disconnected for at least `grace`.
    pub fn expire_disconnected_hosts(&mut self, grace: Duration) -> usize {
        self.expire_disconnected_hosts_at(Instant::now(), grace)
    }

    /// Closes any Jam room whose host has been disconnected for at least `grace` relative to `now`.
    pub fn expire_disconnected_hosts_at(&mut self, now: Instant, grace: Duration) -> usize {
        let expired: Vec<String> = self
            .rooms
            .iter()
            .filter(|(_, room)| {
                room.host_disconnected_at
                    .is_some_and(|since| now.saturating_duration_since(since) >= grace)
            })
            .map(|(code, _)| code.clone())
            .collect();

        let count = expired.len();
        for code in expired {
            self.close_room(&code, "host_disconnected", None);
        }
        count
    }

    /// Removes Jam rooms that have remained empty for at least `ttl`.
    pub fn reap_empty_rooms(&mut self, ttl: Duration) -> usize {
        self.reap_empty_rooms_at(Instant::now(), ttl)
    }

    /// Removes Jam rooms empty for at least `ttl` relative to `now`.
    pub fn reap_empty_rooms_at(&mut self, now: Instant, ttl: Duration) -> usize {
        let before = self.rooms.len();
        self.rooms.retain(|_, room| {
            room.empty_since
                .is_none_or(|since| now.saturating_duration_since(since) < ttl)
        });
        before.saturating_sub(self.rooms.len())
    }

    /// Generates an unused room code in `NMB-XXX` format.
    #[must_use]
    pub fn generate_room_code(&self) -> String {
        let mut rng = rand::rng();
        for _ in 0..64 {
            let mut code = String::with_capacity(ROOM_PREFIX.len() + 3);
            code.push_str(ROOM_PREFIX);
            for _ in 0..3 {
                let idx = rng.random_range(0..CODE_ALPHABET.len());
                code.push(CODE_ALPHABET[idx] as char);
            }
            if !self.rooms.contains_key(&code) {
                return code;
            }
        }

        for &a in CODE_ALPHABET {
            for &b in CODE_ALPHABET {
                for &c in CODE_ALPHABET {
                    let mut code = String::with_capacity(ROOM_PREFIX.len() + 3);
                    code.push_str(ROOM_PREFIX);
                    code.push(a as char);
                    code.push(b as char);
                    code.push(c as char);
                    if !self.rooms.contains_key(&code) {
                        return code;
                    }
                }
            }
        }

        // Fallback if the entire 32^3 code space is somehow simultaneously occupied.
        format!("{ROOM_PREFIX}{:06X}", rng.random::<u32>() & 0x00FF_FFFF)
    }

    fn handle_hello(
        &mut self,
        session_id: u64,
        sc_user_id: u64,
        username: String,
        avatar_url: Option<String>,
        friend_ids: Vec<u64>,
        share_presence: bool,
    ) {
        let previous_user_id = self
            .sessions
            .get(&session_id)
            .and_then(|s| s.user.as_ref().map(|u| u.sc_user_id));

        if let Some(old_uid) = previous_user_id
            && old_uid != sc_user_id
        {
            self.detach_user_session(old_uid, session_id);
        }

        let friend_set: HashSet<u64> = friend_ids.into_iter().take(MAX_FRIEND_IDS).collect();

        if let Some(session) = self.sessions.get_mut(&session_id) {
            session.user = Some(SessionUser {
                sc_user_id,
                username,
                avatar_url,
                friend_ids: friend_set,
                share_presence,
            });
        } else {
            return;
        }

        self.user_sessions
            .entry(sc_user_id)
            .or_default()
            .insert(session_id);

        if !share_presence {
            self.remove_presence_and_notify(sc_user_id);
        }

        self.send_to_session(
            session_id,
            &ServerMsg::Welcome {
                session_id: format!("s-{session_id}"),
                server_ts_ms: server_now_ms(),
            },
        );
        self.send_friends_snapshot(session_id);

        // If this user owns a room currently inside the host-disconnect grace period,
        // seamlessly reattach them so brief network blips never kill the Jam.
        self.try_reattach_grace_host(session_id);
    }

    fn handle_update_friends(&mut self, session_id: u64, friend_ids: Vec<u64>) {
        let Some(session) = self.sessions.get_mut(&session_id) else {
            return;
        };
        let Some(user) = session.user.as_mut() else {
            self.send_error(session_id, "must send hello first");
            return;
        };
        user.friend_ids = friend_ids.into_iter().take(MAX_FRIEND_IDS).collect();
        self.send_friends_snapshot(session_id);
    }

    fn handle_set_share_presence(&mut self, session_id: u64, share_presence: bool) {
        let sc_user_id = {
            let Some(session) = self.sessions.get_mut(&session_id) else {
                return;
            };
            let Some(user) = session.user.as_mut() else {
                self.send_error(session_id, "must send hello first");
                return;
            };
            user.share_presence = share_presence;
            user.sc_user_id
        };

        if !share_presence {
            self.remove_presence_and_notify(sc_user_id);
        }
    }

    fn handle_presence_update(&mut self, session_id: u64, payload: PresencePayload) {
        let (sc_user_id, username, avatar_url, share_presence, room_code) = {
            let Some(session) = self.sessions.get(&session_id) else {
                return;
            };
            let Some(user) = session.user.as_ref() else {
                self.send_error(session_id, "must send hello first");
                return;
            };
            (
                user.sc_user_id,
                user.username.clone(),
                user.avatar_url.clone(),
                user.share_presence,
                session.room_code.clone(),
            )
        };

        if !share_presence {
            return;
        }

        let presence = FriendPresence {
            sc_user_id,
            username,
            avatar_url,
            track_id: payload.track_id,
            title: payload.title,
            artist: payload.artist,
            artwork_url: payload.artwork_url,
            permalink_url: payload.permalink_url,
            is_playing: payload.is_playing,
            position_ms: payload.position_ms,
            duration_ms: payload.duration_ms,
            updated_at_ms: if payload.updated_at_ms == 0 {
                server_now_ms()
            } else {
                payload.updated_at_ms
            },
            jam_code: payload.jam_code.or(room_code),
        };

        self.presences.insert(sc_user_id, presence.clone());
        self.broadcast_to_friend_subscribers(
            sc_user_id,
            &ServerMsg::FriendPresenceChanged { presence },
        );
    }

    fn handle_clear_presence(&mut self, session_id: u64) {
        let Some(sc_user_id) = self.authenticated_user_id(session_id) else {
            self.send_error(session_id, "must send hello first");
            return;
        };
        self.remove_presence_and_notify(sc_user_id);
    }

    fn handle_jam_create(
        &mut self,
        session_id: u64,
        track: Option<JamTrack>,
        is_playing: bool,
        position_ms: u64,
        mut queue: Vec<JamTrack>,
        guests_can_add_to_queue: bool,
    ) {
        let Some((sc_user_id, username, avatar_url)) = self.authenticated_member_info(session_id)
        else {
            self.send_error(session_id, "must send hello first");
            return;
        };

        self.leave_current_room(session_id, false, true);
        queue.truncate(MAX_QUEUE_LEN);

        let code = self.generate_room_code();
        let room = JamRoom {
            code: code.clone(),
            revision: 1,
            playback_epoch: 1,
            host_user_id: sc_user_id,
            guests_can_add_to_queue,
            current_track: track,
            is_playing,
            position_ms,
            updated_at_ms: server_now_ms(),
            queue,
            members: vec![RoomMember {
                session_id,
                sc_user_id,
                username,
                avatar_url,
            }],
            empty_since: None,
            host_disconnected_at: None,
        };

        let wire = room.to_wire();
        self.rooms.insert(code.clone(), room);
        if let Some(session) = self.sessions.get_mut(&session_id) {
            session.room_code = Some(code);
        }

        self.send_to_session(session_id, &ServerMsg::JamState { room: wire });
    }

    fn handle_jam_join(&mut self, session_id: u64, raw_code: &str) {
        let Some((sc_user_id, username, avatar_url)) = self.authenticated_member_info(session_id)
        else {
            self.send_error(session_id, "must send hello first");
            return;
        };

        let Some(code) = normalize_room_code(raw_code) else {
            self.send_error(session_id, "invalid room code format");
            return;
        };

        if !self.rooms.contains_key(&code) {
            self.send_error(session_id, "jam room not found");
            return;
        }

        let already_in_same_room = self
            .sessions
            .get(&session_id)
            .and_then(|s| s.room_code.as_deref())
            == Some(code.as_str());

        if already_in_same_room {
            if let Some(room) = self.rooms.get(&code) {
                let wire = room.to_wire();
                self.send_to_session(session_id, &ServerMsg::JamState { room: wire });
            }
            return;
        }

        self.leave_current_room(session_id, false, true);

        let Some(room) = self.rooms.get_mut(&code) else {
            self.send_error(session_id, "jam room not found");
            return;
        };

        let existing_sessions: Vec<u64> = room.members.iter().map(|m| m.session_id).collect();
        let was_empty = room.members.is_empty();
        room.empty_since = None;
        let is_returning_host = sc_user_id == room.host_user_id && room.host_disconnected_at.is_some();
        if is_returning_host {
            room.host_disconnected_at = None;
        } else if was_empty {
            room.host_user_id = sc_user_id;
            room.host_disconnected_at = None;
        }

        if !room.members.iter().any(|m| m.session_id == session_id) {
            room.members.push(RoomMember {
                session_id,
                sc_user_id,
                username: username.clone(),
                avatar_url,
            });
        }
        room.bump_revision();

        let wire = room.to_wire();
        let all_sessions: Vec<u64> = room.members.iter().map(|m| m.session_id).collect();

        if let Some(session) = self.sessions.get_mut(&session_id) {
            session.room_code = Some(code.clone());
        }

        if !existing_sessions.is_empty() && !is_returning_host {
            self.broadcast_to_sessions(
                &existing_sessions,
                &ServerMsg::JamEvent {
                    code,
                    kind: JamEventKind::MemberJoined,
                    username,
                    detail: None,
                },
            );
        }
        self.broadcast_to_sessions(&all_sessions, &ServerMsg::JamState { room: wire });
    }

    fn handle_jam_leave(&mut self, session_id: u64) {
        if self.authenticated_user_id(session_id).is_none() {
            self.send_error(session_id, "must send hello first");
            return;
        }
        self.leave_current_room(session_id, true, true);
    }

    fn handle_jam_end(&mut self, session_id: u64) {
        let Some((sc_user_id, code)) = self.authenticated_room_context(session_id) else {
            return;
        };
        let is_host = self
            .rooms
            .get(&code)
            .is_some_and(|r| r.host_user_id == sc_user_id);
        if !is_host {
            self.send_error(session_id, "only the host can end the jam");
            return;
        }
        self.close_room(&code, "host_ended", Some(session_id));
    }

    fn handle_jam_request_snapshot(&mut self, session_id: u64) {
        let Some((_, code)) = self.authenticated_room_context(session_id) else {
            return;
        };
        if let Some(room) = self.rooms.get(&code) {
            let wire = room.to_wire();
            self.send_to_session(session_id, &ServerMsg::JamState { room: wire });
        }
    }

    fn handle_jam_sync(
        &mut self,
        session_id: u64,
        track: Option<JamTrack>,
        is_playing: bool,
        position_ms: u64,
    ) {
        let Some((sc_user_id, code)) = self.authenticated_room_context(session_id) else {
            return;
        };

        let Some(room) = self.rooms.get_mut(&code) else {
            self.send_error(session_id, "jam room not found");
            return;
        };

        if room.host_user_id != sc_user_id {
            self.send_error(session_id, "only the host can sync playback");
            return;
        }

        let now = server_now_ms();
        let prev_tid = room.current_track.as_ref().map(|t| t.id);
        let next_tid = track.as_ref().map(|t| t.id);
        let expected_pos = if room.is_playing && room.updated_at_ms > 0 {
            room.position_ms
                .saturating_add(now.saturating_sub(room.updated_at_ms))
        } else {
            room.position_ms
        };
        let major_change = prev_tid != next_tid
            || room.is_playing != is_playing
            || position_ms.abs_diff(expected_pos) > 1_200;

        room.current_track = track;
        room.is_playing = is_playing;
        room.position_ms = position_ms;
        room.updated_at_ms = now;
        room.bump_revision();
        if major_change {
            room.bump_playback_epoch();
        }

        let wire = room.to_wire();
        let recipients: Vec<u64> = room.members.iter().map(|m| m.session_id).collect();
        self.broadcast_to_sessions(&recipients, &ServerMsg::JamState { room: wire });
    }

    fn handle_jam_play_track(
        &mut self,
        session_id: u64,
        track: JamTrack,
        position_ms: u64,
        is_playing: bool,
    ) {
        let Some((sc_user_id, code)) = self.authenticated_room_context(session_id) else {
            return;
        };

        let Some(room) = self.rooms.get_mut(&code) else {
            self.send_error(session_id, "jam room not found");
            return;
        };

        if room.host_user_id != sc_user_id {
            self.send_error(session_id, "only the host can change tracks");
            return;
        }

        let clamped_pos = if track.duration_ms > 0 {
            position_ms.min(track.duration_ms)
        } else {
            position_ms
        };
        room.current_track = Some(track);
        room.position_ms = clamped_pos;
        room.is_playing = is_playing;
        room.updated_at_ms = server_now_ms();
        room.bump_revision();
        room.bump_playback_epoch();

        let wire = room.to_wire();
        let recipients: Vec<u64> = room.members.iter().map(|m| m.session_id).collect();
        self.broadcast_to_sessions(&recipients, &ServerMsg::JamState { room: wire });
    }

    fn handle_jam_set_playing(&mut self, session_id: u64, is_playing: bool, position_ms: u64) {
        let Some((sc_user_id, code)) = self.authenticated_room_context(session_id) else {
            return;
        };

        let Some(room) = self.rooms.get_mut(&code) else {
            self.send_error(session_id, "jam room not found");
            return;
        };

        if room.host_user_id != sc_user_id {
            self.send_error(session_id, "only the host can control playback");
            return;
        }

        let clamped_pos = room
            .current_track
            .as_ref()
            .filter(|t| t.duration_ms > 0)
            .map_or(position_ms, |t| position_ms.min(t.duration_ms));
        room.is_playing = is_playing;
        room.position_ms = clamped_pos;
        room.updated_at_ms = server_now_ms();
        room.bump_revision();
        room.bump_playback_epoch();

        let wire = room.to_wire();
        let recipients: Vec<u64> = room.members.iter().map(|m| m.session_id).collect();
        self.broadcast_to_sessions(&recipients, &ServerMsg::JamState { room: wire });
    }

    fn handle_jam_seek(&mut self, session_id: u64, position_ms: u64) {
        let Some((sc_user_id, code)) = self.authenticated_room_context(session_id) else {
            return;
        };

        let Some(room) = self.rooms.get_mut(&code) else {
            self.send_error(session_id, "jam room not found");
            return;
        };

        if room.host_user_id != sc_user_id {
            self.send_error(session_id, "only the host can seek playback");
            return;
        }

        let clamped_pos = room
            .current_track
            .as_ref()
            .filter(|t| t.duration_ms > 0)
            .map_or(position_ms, |t| position_ms.min(t.duration_ms));
        room.position_ms = clamped_pos;
        room.updated_at_ms = server_now_ms();
        room.bump_revision();
        room.bump_playback_epoch();

        let wire = room.to_wire();
        let recipients: Vec<u64> = room.members.iter().map(|m| m.session_id).collect();
        self.broadcast_to_sessions(&recipients, &ServerMsg::JamState { room: wire });
    }

    fn handle_jam_advance_queue(&mut self, session_id: u64) {
        let Some((sc_user_id, code)) = self.authenticated_room_context(session_id) else {
            return;
        };

        let Some(room) = self.rooms.get_mut(&code) else {
            self.send_error(session_id, "jam room not found");
            return;
        };

        if room.host_user_id != sc_user_id {
            self.send_error(session_id, "only the host can advance the queue");
            return;
        }

        if room.queue.is_empty() {
            room.is_playing = false;
            room.position_ms = room
                .current_track
                .as_ref()
                .map_or(0, |t| t.duration_ms);
        } else {
            let next = room.queue.remove(0);
            room.current_track = Some(next);
            room.position_ms = 0;
            room.is_playing = true;
        }
        room.updated_at_ms = server_now_ms();
        room.bump_revision();
        room.bump_playback_epoch();

        let wire = room.to_wire();
        let recipients: Vec<u64> = room.members.iter().map(|m| m.session_id).collect();
        self.broadcast_to_sessions(&recipients, &ServerMsg::JamState { room: wire });
    }

    fn handle_jam_queue_add(&mut self, session_id: u64, mut track: JamTrack) {
        let Some((sc_user_id, username, code)) = self.authenticated_room_user(session_id) else {
            return;
        };

        let Some(room) = self.rooms.get_mut(&code) else {
            self.send_error(session_id, "jam room not found");
            return;
        };

        let is_host = room.host_user_id == sc_user_id;
        if !is_host && !room.guests_can_add_to_queue {
            self.send_error(session_id, "guests are not allowed to add to queue");
            return;
        }

        if room.queue.len() >= MAX_QUEUE_LEN {
            self.send_error(session_id, "queue limit reached");
            return;
        }

        track.added_by_id = Some(sc_user_id);
        track.added_by_name = Some(username.clone());
        let track_title = track.title.clone();
        room.queue.push(track);
        room.bump_revision();

        let wire = room.to_wire();
        let recipients: Vec<u64> = room.members.iter().map(|m| m.session_id).collect();
        self.broadcast_to_sessions(&recipients, &ServerMsg::JamState { room: wire });
        self.broadcast_to_sessions(
            &recipients,
            &ServerMsg::JamEvent {
                code,
                kind: JamEventKind::TrackAdded,
                username,
                detail: Some(track_title),
            },
        );
    }

    fn handle_jam_queue_play_next(&mut self, session_id: u64, mut track: JamTrack) {
        let Some((sc_user_id, username, code)) = self.authenticated_room_user(session_id) else {
            return;
        };

        let Some(room) = self.rooms.get_mut(&code) else {
            self.send_error(session_id, "jam room not found");
            return;
        };

        let is_host = room.host_user_id == sc_user_id;
        if !is_host && !room.guests_can_add_to_queue {
            self.send_error(session_id, "guests are not allowed to add to queue");
            return;
        }

        track.added_by_id = Some(sc_user_id);
        track.added_by_name = Some(username.clone());
        let track_title = track.title.clone();
        room.queue.insert(0, track);
        room.queue.truncate(MAX_QUEUE_LEN);
        room.bump_revision();

        let wire = room.to_wire();
        let recipients: Vec<u64> = room.members.iter().map(|m| m.session_id).collect();
        self.broadcast_to_sessions(&recipients, &ServerMsg::JamState { room: wire });
        self.broadcast_to_sessions(
            &recipients,
            &ServerMsg::JamEvent {
                code,
                kind: JamEventKind::TrackPlayNext,
                username,
                detail: Some(track_title),
            },
        );
    }

    fn handle_jam_queue_remove(
        &mut self,
        session_id: u64,
        index: usize,
        track_id: Option<u64>,
    ) {
        let Some((sc_user_id, code)) = self.authenticated_room_context(session_id) else {
            return;
        };

        let Some(room) = self.rooms.get_mut(&code) else {
            self.send_error(session_id, "jam room not found");
            return;
        };

        if room.host_user_id != sc_user_id {
            self.send_error(session_id, "only the host can modify the queue");
            return;
        }

        let target_idx = if let Some(tid) = track_id {
            if room.queue.get(index).is_some_and(|t| t.id == tid) {
                Some(index)
            } else {
                room.queue.iter().position(|t| t.id == tid)
            }
        } else if index < room.queue.len() {
            Some(index)
        } else {
            None
        };

        if let Some(i) = target_idx {
            room.queue.remove(i);
            room.bump_revision();
            let wire = room.to_wire();
            let recipients: Vec<u64> = room.members.iter().map(|m| m.session_id).collect();
            self.broadcast_to_sessions(&recipients, &ServerMsg::JamState { room: wire });
        }
    }

    fn handle_jam_queue_move(&mut self, session_id: u64, from: usize, to: usize) {
        let Some((sc_user_id, code)) = self.authenticated_room_context(session_id) else {
            return;
        };

        let Some(room) = self.rooms.get_mut(&code) else {
            self.send_error(session_id, "jam room not found");
            return;
        };

        if room.host_user_id != sc_user_id {
            self.send_error(session_id, "only the host can reorder the queue");
            return;
        }

        if from < room.queue.len() && to < room.queue.len() && from != to {
            let item = room.queue.remove(from);
            room.queue.insert(to, item);
            room.bump_revision();
            let wire = room.to_wire();
            let recipients: Vec<u64> = room.members.iter().map(|m| m.session_id).collect();
            self.broadcast_to_sessions(&recipients, &ServerMsg::JamState { room: wire });
        }
    }

    fn handle_jam_queue_jump(&mut self, session_id: u64, index: usize, track_id: Option<u64>) {
        let Some((sc_user_id, code)) = self.authenticated_room_context(session_id) else {
            return;
        };

        let Some(room) = self.rooms.get_mut(&code) else {
            self.send_error(session_id, "jam room not found");
            return;
        };

        if room.host_user_id != sc_user_id {
            self.send_error(session_id, "only the host can jump in the queue");
            return;
        }

        let target_idx = if let Some(tid) = track_id {
            if room.queue.get(index).is_some_and(|t| t.id == tid) {
                Some(index)
            } else {
                room.queue.iter().position(|t| t.id == tid)
            }
        } else if index < room.queue.len() {
            Some(index)
        } else {
            None
        };

        if let Some(i) = target_idx {
            let next_track = room.queue[i].clone();
            room.queue.drain(0..=i);
            room.current_track = Some(next_track);
            room.position_ms = 0;
            room.is_playing = true;
            room.updated_at_ms = server_now_ms();
            room.bump_revision();
            room.bump_playback_epoch();
            let wire = room.to_wire();
            let recipients: Vec<u64> = room.members.iter().map(|m| m.session_id).collect();
            self.broadcast_to_sessions(&recipients, &ServerMsg::JamState { room: wire });
        }
    }

    fn handle_jam_queue_clear(&mut self, session_id: u64) {
        let Some((sc_user_id, code)) = self.authenticated_room_context(session_id) else {
            return;
        };

        let Some(room) = self.rooms.get_mut(&code) else {
            self.send_error(session_id, "jam room not found");
            return;
        };

        if room.host_user_id != sc_user_id {
            self.send_error(session_id, "only the host can clear the queue");
            return;
        }

        room.queue.clear();
        room.bump_revision();
        let wire = room.to_wire();
        let recipients: Vec<u64> = room.members.iter().map(|m| m.session_id).collect();
        self.broadcast_to_sessions(&recipients, &ServerMsg::JamState { room: wire });
    }

    fn handle_jam_queue_set(&mut self, session_id: u64, mut queue: Vec<JamTrack>) {
        let Some((sc_user_id, code)) = self.authenticated_room_context(session_id) else {
            return;
        };

        let Some(room) = self.rooms.get_mut(&code) else {
            self.send_error(session_id, "jam room not found");
            return;
        };

        if room.host_user_id != sc_user_id {
            self.send_error(session_id, "only the host can replace the queue");
            return;
        }

        queue.truncate(MAX_QUEUE_LEN);
        room.queue = queue;
        room.bump_revision();

        let wire = room.to_wire();
        let recipients: Vec<u64> = room.members.iter().map(|m| m.session_id).collect();
        self.broadcast_to_sessions(&recipients, &ServerMsg::JamState { room: wire });
    }

    fn handle_jam_set_permissions(&mut self, session_id: u64, guests_can_add_to_queue: bool) {
        let Some((sc_user_id, username, code)) = self.authenticated_room_user(session_id) else {
            return;
        };

        let Some(room) = self.rooms.get_mut(&code) else {
            self.send_error(session_id, "jam room not found");
            return;
        };

        if room.host_user_id != sc_user_id {
            self.send_error(session_id, "only the host can change room permissions");
            return;
        }

        room.guests_can_add_to_queue = guests_can_add_to_queue;
        room.bump_revision();

        let wire = room.to_wire();
        let recipients: Vec<u64> = room.members.iter().map(|m| m.session_id).collect();
        let detail = if guests_can_add_to_queue {
            "guests can add to queue"
        } else {
            "only host can add to queue"
        };

        self.broadcast_to_sessions(&recipients, &ServerMsg::JamState { room: wire });
        self.broadcast_to_sessions(
            &recipients,
            &ServerMsg::JamEvent {
                code,
                kind: JamEventKind::PermissionsChanged,
                username,
                detail: Some(detail.to_string()),
            },
        );
    }

    fn try_reattach_grace_host(&mut self, session_id: u64) {
        let Some((sc_user_id, username, avatar_url)) = self.authenticated_member_info(session_id)
        else {
            return;
        };
        if self
            .sessions
            .get(&session_id)
            .and_then(|s| s.room_code.as_ref())
            .is_some()
        {
            return;
        }

        let target_code = self
            .rooms
            .iter()
            .find(|(_, r)| r.host_user_id == sc_user_id && r.host_disconnected_at.is_some())
            .map(|(c, _)| c.clone());

        let Some(code) = target_code else {
            return;
        };

        let Some(room) = self.rooms.get_mut(&code) else {
            return;
        };
        room.host_disconnected_at = None;
        room.empty_since = None;
        if !room.members.iter().any(|m| m.session_id == session_id) {
            room.members.insert(
                0,
                RoomMember {
                    session_id,
                    sc_user_id,
                    username,
                    avatar_url,
                },
            );
        }
        room.bump_revision();
        let wire = room.to_wire();
        let recipients: Vec<u64> = room.members.iter().map(|m| m.session_id).collect();

        if let Some(session) = self.sessions.get_mut(&session_id) {
            session.room_code = Some(code);
        }

        self.broadcast_to_sessions(&recipients, &ServerMsg::JamState { room: wire });
    }

    fn close_room(&mut self, code: &str, reason: &str, initiator_session: Option<u64>) {
        let Some(room) = self.rooms.remove(code) else {
            if let Some(sid) = initiator_session {
                self.send_to_session(
                    sid,
                    &ServerMsg::JamLeft {
                        reason: Some(reason.to_string()),
                    },
                );
            }
            return;
        };

        let mut guests: Vec<u64> = Vec::new();
        for member in room.members {
            if let Some(session) = self.sessions.get_mut(&member.session_id)
                && session.room_code.as_deref() == Some(code)
            {
                session.room_code = None;
            }
            if Some(member.session_id) != initiator_session {
                guests.push(member.session_id);
            }
        }

        if let Some(sid) = initiator_session {
            if let Some(session) = self.sessions.get_mut(&sid)
                && session.room_code.as_deref() == Some(code)
            {
                session.room_code = None;
            }
            self.send_to_session(
                sid,
                &ServerMsg::JamLeft {
                    reason: Some(reason.to_string()),
                },
            );
        }

        if !guests.is_empty() {
            self.broadcast_to_sessions(
                &guests,
                &ServerMsg::RoomClosed {
                    code: code.to_string(),
                    reason: reason.to_string(),
                },
            );
        }
    }

    fn leave_current_room(&mut self, session_id: u64, notify_leaver: bool, explicit_leave: bool) {
        let room_code = self
            .sessions
            .get_mut(&session_id)
            .and_then(|s| s.room_code.take());

        let Some(code) = room_code else {
            if notify_leaver {
                self.send_to_session(session_id, &ServerMsg::JamLeft { reason: None });
            }
            return;
        };

        let (is_host, host_has_other_session) = {
            let Some(room) = self.rooms.get(&code) else {
                if notify_leaver {
                    self.send_to_session(session_id, &ServerMsg::JamLeft { reason: None });
                }
                return;
            };
            let leaver_uid = room
                .members
                .iter()
                .find(|m| m.session_id == session_id)
                .map(|m| m.sc_user_id);
            let is_host = leaver_uid == Some(room.host_user_id);
            let has_other = room
                .members
                .iter()
                .any(|m| m.session_id != session_id && m.sc_user_id == room.host_user_id);
            (is_host, has_other)
        };

        // Explicit host leave ends the room immediately for everyone.
        if is_host && explicit_leave && !host_has_other_session {
            self.close_room(&code, "host_ended", notify_leaver.then_some(session_id));
            return;
        }

        let mut leaving_username: Option<String> = None;
        let mut remaining_sessions: Vec<u64> = Vec::new();
        let mut updated_wire: Option<JamRoomState> = None;

        if let Some(room) = self.rooms.get_mut(&code)
            && let Some(pos) = room.members.iter().position(|m| m.session_id == session_id)
        {
            let removed = room.members.remove(pos);
            leaving_username = Some(removed.username);

            if is_host && !host_has_other_session {
                // Abrupt host disconnect: start 10-second reconnect grace timer.
                room.host_disconnected_at = Some(Instant::now());
            } else if room.members.is_empty() {
                room.empty_since = Some(Instant::now());
            } else {
                room.bump_revision();
                remaining_sessions = room.members.iter().map(|m| m.session_id).collect();
                updated_wire = Some(room.to_wire());
            }
        }

        if notify_leaver {
            self.send_to_session(session_id, &ServerMsg::JamLeft { reason: None });
        }

        if !remaining_sessions.is_empty() {
            if let Some(username) = leaving_username {
                self.broadcast_to_sessions(
                    &remaining_sessions,
                    &ServerMsg::JamEvent {
                        code,
                        kind: JamEventKind::MemberLeft,
                        username,
                        detail: None,
                    },
                );
            }
            if let Some(wire) = updated_wire {
                self.broadcast_to_sessions(
                    &remaining_sessions,
                    &ServerMsg::JamState { room: wire },
                );
            }
        }
    }

    fn detach_user_session(&mut self, sc_user_id: u64, session_id: u64) {
        let user_has_no_sessions = if let Some(set) = self.user_sessions.get_mut(&sc_user_id) {
            set.remove(&session_id);
            if set.is_empty() {
                self.user_sessions.remove(&sc_user_id);
                true
            } else {
                false
            }
        } else {
            true
        };

        if user_has_no_sessions {
            self.remove_presence_and_notify(sc_user_id);
        }
    }

    fn remove_presence_and_notify(&mut self, sc_user_id: u64) {
        if self.presences.remove(&sc_user_id).is_some() {
            self.broadcast_to_friend_subscribers(
                sc_user_id,
                &ServerMsg::FriendPresenceRemoved { sc_user_id },
            );
        }
    }

    fn send_friends_snapshot(&self, session_id: u64) {
        let Some(session) = self.sessions.get(&session_id) else {
            return;
        };
        let Some(user) = session.user.as_ref() else {
            return;
        };

        let presences: Vec<FriendPresence> = user
            .friend_ids
            .iter()
            .filter(|&&fid| fid != user.sc_user_id)
            .filter_map(|fid| self.presences.get(fid).cloned())
            .collect();

        self.send_to_session(session_id, &ServerMsg::FriendsSnapshot { presences });
    }

    fn broadcast_to_friend_subscribers(&self, sender_sc_user_id: u64, msg: &ServerMsg) {
        let Ok(payload) = serde_json::to_string(msg) else {
            return;
        };
        for session in self.sessions.values() {
            if let Some(user) = session.user.as_ref()
                && user.sc_user_id != sender_sc_user_id
                && user.friend_ids.contains(&sender_sc_user_id)
            {
                let _ = session.tx.send(payload.clone());
            }
        }
    }

    fn broadcast_to_sessions(&self, session_ids: &[u64], msg: &ServerMsg) {
        let Ok(payload) = serde_json::to_string(msg) else {
            return;
        };
        for sid in session_ids {
            if let Some(session) = self.sessions.get(sid) {
                let _ = session.tx.send(payload.clone());
            }
        }
    }

    fn send_to_session(&self, session_id: u64, msg: &ServerMsg) {
        let Some(session) = self.sessions.get(&session_id) else {
            return;
        };
        if let Ok(payload) = serde_json::to_string(msg) {
            let _ = session.tx.send(payload);
        }
    }

    fn send_error(&self, session_id: u64, message: &str) {
        self.send_to_session(
            session_id,
            &ServerMsg::Error {
                message: message.to_string(),
            },
        );
    }

    fn authenticated_user_id(&self, session_id: u64) -> Option<u64> {
        self.sessions
            .get(&session_id)
            .and_then(|s| s.user.as_ref().map(|u| u.sc_user_id))
    }

    fn authenticated_member_info(&self, session_id: u64) -> Option<(u64, String, Option<String>)> {
        self.sessions.get(&session_id).and_then(|s| {
            s.user
                .as_ref()
                .map(|u| (u.sc_user_id, u.username.clone(), u.avatar_url.clone()))
        })
    }

    fn authenticated_room_context(&self, session_id: u64) -> Option<(u64, String)> {
        let session = self.sessions.get(&session_id)?;
        let Some(user) = session.user.as_ref() else {
            self.send_error(session_id, "must send hello first");
            return None;
        };
        let Some(code) = session.room_code.as_ref() else {
            self.send_error(session_id, "not in a jam room");
            return None;
        };
        Some((user.sc_user_id, code.clone()))
    }

    fn authenticated_room_user(&self, session_id: u64) -> Option<(u64, String, String)> {
        let session = self.sessions.get(&session_id)?;
        let Some(user) = session.user.as_ref() else {
            self.send_error(session_id, "must send hello first");
            return None;
        };
        let Some(code) = session.room_code.as_ref() else {
            self.send_error(session_id, "not in a jam room");
            return None;
        };
        Some((user.sc_user_id, user.username.clone(), code.clone()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

    struct TestClient {
        session_id: u64,
        rx: UnboundedReceiver<String>,
    }

    impl TestClient {
        fn connect(hub: &mut HubState) -> Self {
            let (tx, rx) = unbounded_channel();
            let session_id = hub.register_session(tx);
            Self { session_id, rx }
        }

        fn hello(
            &mut self,
            hub: &mut HubState,
            sc_user_id: u64,
            username: &str,
            friend_ids: Vec<u64>,
            share_presence: bool,
        ) {
            hub.handle_message(
                self.session_id,
                ClientMsg::Hello {
                    sc_user_id,
                    username: username.to_string(),
                    avatar_url: None,
                    friend_ids,
                    share_presence,
                },
            );
        }

        fn drain(&mut self) -> Vec<ServerMsg> {
            let mut out = Vec::new();
            while let Ok(raw) = self.rx.try_recv() {
                let parsed: ServerMsg =
                    serde_json::from_str(&raw).expect("server message must be valid JSON");
                out.push(parsed);
            }
            out
        }
    }

    fn sample_track(id: u64, title: &str) -> JamTrack {
        JamTrack {
            id,
            urn: Some(format!("soundcloud:tracks:{id}")),
            title: title.to_string(),
            artist: "Nimbus Artist".to_string(),
            artwork_url: None,
            permalink_url: None,
            duration_ms: 180_000,
            added_by_id: None,
            added_by_name: None,
        }
    }

    #[test]
    fn friend_only_presence_privacy() {
        let mut hub = HubState::new();
        let mut alice = TestClient::connect(&mut hub);
        let mut bob = TestClient::connect(&mut hub);
        let mut charlie = TestClient::connect(&mut hub);

        alice.hello(&mut hub, 1, "Alice", vec![2], true);
        bob.hello(&mut hub, 2, "Bob", vec![1], true);
        charlie.hello(&mut hub, 3, "Charlie", vec![99], true);
        let _ = (alice.drain(), bob.drain(), charlie.drain());

        hub.handle_message(
            alice.session_id,
            ClientMsg::PresenceUpdate {
                track_id: Some(42),
                title: "Midnight Drive".to_string(),
                artist: "Synth".to_string(),
                artwork_url: None,
                permalink_url: None,
                is_playing: true,
                position_ms: 12_000,
                duration_ms: 200_000,
                updated_at_ms: 1_700_000_000_000,
                jam_code: None,
            },
        );

        assert!(alice.drain().is_empty(), "sender must not receive own presence");

        let bob_msgs = bob.drain();
        assert_eq!(bob_msgs.len(), 1);
        assert!(matches!(
            &bob_msgs[0],
            ServerMsg::FriendPresenceChanged { presence }
            if presence.sc_user_id == 1 && presence.title == "Midnight Drive"
        ));

        assert!(
            charlie.drain().is_empty(),
            "non-friend must never receive presence"
        );

        // Late-joining friend gets snapshot; non-friend gets empty snapshot.
        let mut dave = TestClient::connect(&mut hub);
        dave.hello(&mut hub, 4, "Dave", vec![1], true);
        let dave_msgs = dave.drain();
        assert!(matches!(
            &dave_msgs[1],
            ServerMsg::FriendsSnapshot { presences }
            if presences.len() == 1 && presences[0].sc_user_id == 1
        ));

        let mut eve = TestClient::connect(&mut hub);
        eve.hello(&mut hub, 5, "Eve", vec![2], true);
        let eve_msgs = eve.drain();
        assert!(matches!(
            &eve_msgs[1],
            ServerMsg::FriendsSnapshot { presences } if presences.is_empty()
        ));

        // UpdateFriends refreshes snapshot.
        hub.handle_message(
            charlie.session_id,
            ClientMsg::UpdateFriends { friend_ids: vec![1] },
        );
        let charlie_msgs = charlie.drain();
        assert!(matches!(
            &charlie_msgs[0],
            ServerMsg::FriendsSnapshot { presences }
            if presences.len() == 1 && presences[0].sc_user_id == 1
        ));

        // Disabling share_presence removes presence and notifies friends only.
        hub.handle_message(
            alice.session_id,
            ClientMsg::SetSharePresence {
                share_presence: false,
            },
        );
        assert_eq!(
            bob.drain(),
            vec![ServerMsg::FriendPresenceRemoved { sc_user_id: 1 }]
        );
        assert_eq!(
            charlie.drain(),
            vec![ServerMsg::FriendPresenceRemoved { sc_user_id: 1 }]
        );
        assert!(eve.drain().is_empty());

        // Further updates while share_presence is false are ignored.
        hub.handle_message(
            alice.session_id,
            ClientMsg::PresenceUpdate {
                track_id: Some(43),
                title: "Secret Track".to_string(),
                artist: "Hidden".to_string(),
                artwork_url: None,
                permalink_url: None,
                is_playing: true,
                position_ms: 0,
                duration_ms: 100_000,
                updated_at_ms: 1_700_000_001_000,
                jam_code: None,
            },
        );
        assert!(bob.drain().is_empty());
    }

    #[test]
    fn disconnect_cleans_up_presence_after_last_session() {
        let mut hub = HubState::new();
        let mut alice_a = TestClient::connect(&mut hub);
        let mut alice_b = TestClient::connect(&mut hub);
        let mut bob = TestClient::connect(&mut hub);
        let mut stranger = TestClient::connect(&mut hub);

        alice_a.hello(&mut hub, 10, "Alice", vec![], true);
        alice_b.hello(&mut hub, 10, "Alice", vec![], true);
        bob.hello(&mut hub, 20, "Bob", vec![10], true);
        stranger.hello(&mut hub, 30, "Stranger", vec![], true);
        let _ = (alice_a.drain(), alice_b.drain(), bob.drain(), stranger.drain());

        hub.handle_message(
            alice_a.session_id,
            ClientMsg::PresenceUpdate {
                track_id: Some(7),
                title: "Cloud Nine".to_string(),
                artist: "Sky".to_string(),
                artwork_url: None,
                permalink_url: None,
                is_playing: true,
                position_ms: 500,
                duration_ms: 60_000,
                updated_at_ms: 0,
                jam_code: None,
            },
        );
        assert_eq!(bob.drain().len(), 1);

        // Disconnecting first session keeps presence alive while second session remains.
        hub.disconnect(alice_a.session_id);
        assert!(bob.drain().is_empty());

        // Disconnecting final session removes presence and notifies friends only.
        hub.disconnect(alice_b.session_id);
        assert_eq!(
            bob.drain(),
            vec![ServerMsg::FriendPresenceRemoved { sc_user_id: 10 }]
        );
        assert!(stranger.drain().is_empty());
        assert_eq!(hub.stats().online_users, 2);
    }

    #[test]
    fn jam_create_join_and_code_normalization() {
        assert_eq!(normalize_room_code("NMB-4K9"), Some("NMB-4K9".to_string()));
        assert_eq!(normalize_room_code(" nmb-4k9 "), Some("NMB-4K9".to_string()));
        assert_eq!(normalize_room_code("4k9"), Some("NMB-4K9".to_string()));
        assert_eq!(normalize_room_code("NMB4K9"), Some("NMB-4K9".to_string()));
        assert_eq!(normalize_room_code("nmb 4k9"), Some("NMB-4K9".to_string()));
        assert_eq!(normalize_room_code(""), None);
        assert_eq!(normalize_room_code("ABC-123"), None);
        assert_eq!(normalize_room_code("NMB-4K99"), None);

        let mut hub = HubState::new();
        let mut alice = TestClient::connect(&mut hub);
        let mut bob = TestClient::connect(&mut hub);
        let mut charlie = TestClient::connect(&mut hub);

        alice.hello(&mut hub, 1, "Alice", vec![], true);
        bob.hello(&mut hub, 2, "Bob", vec![], true);
        charlie.hello(&mut hub, 3, "Charlie", vec![], true);
        let _ = (alice.drain(), bob.drain(), charlie.drain());

        hub.handle_message(
            alice.session_id,
            ClientMsg::JamCreate {
                track: Some(sample_track(100, "Opening")),
                is_playing: true,
                position_ms: 1_000,
                queue: vec![],
                guests_can_add_to_queue: true,
            },
        );

        let alice_msgs = alice.drain();
        let code = match &alice_msgs[0] {
            ServerMsg::JamState { room } => {
                assert!(room.code.starts_with("NMB-"));
                assert_eq!(room.code.len(), 7);
                assert_eq!(room.host_user_id, 1);
                assert_eq!(room.members.len(), 1);
                room.code.clone()
            }
            other => panic!("expected JamState, got {other:?}"),
        };

        // Bob joins using lowercase 3-char suffix only.
        let suffix = code[4..].to_ascii_lowercase();
        hub.handle_message(bob.session_id, ClientMsg::JamJoin { code: suffix });

        let alice_msgs = alice.drain();
        assert_eq!(alice_msgs.len(), 2);
        assert!(matches!(
            &alice_msgs[0],
            ServerMsg::JamEvent {
                kind: JamEventKind::MemberJoined,
                username,
                ..
            } if username == "Bob"
        ));
        assert!(matches!(
            &alice_msgs[1],
            ServerMsg::JamState { room } if room.members.len() == 2
        ));

        let bob_msgs = bob.drain();
        assert_eq!(bob_msgs.len(), 1);
        assert!(matches!(
            &bob_msgs[0],
            ServerMsg::JamState { room } if room.code == code && room.members.len() == 2
        ));

        // Joining a nonexistent room returns Error.
        hub.handle_message(
            charlie.session_id,
            ClientMsg::JamJoin {
                code: "NMB-ZZZ".to_string(),
            },
        );
        assert!(matches!(
            charlie.drain().as_slice(),
            [ServerMsg::Error { .. }]
        ));
    }

    #[test]
    fn jam_host_end_and_disconnect_grace_lifecycle() {
        let mut hub = HubState::new();
        let mut alice = TestClient::connect(&mut hub);
        let mut bob = TestClient::connect(&mut hub);
        let mut charlie = TestClient::connect(&mut hub);

        alice.hello(&mut hub, 1, "Alice", vec![], true);
        bob.hello(&mut hub, 2, "Bob", vec![], true);
        charlie.hello(&mut hub, 3, "Charlie", vec![], true);
        let _ = (alice.drain(), bob.drain(), charlie.drain());

        hub.handle_message(
            alice.session_id,
            ClientMsg::JamCreate {
                track: Some(sample_track(10, "Opening")),
                is_playing: true,
                position_ms: 1_000,
                queue: vec![],
                guests_can_add_to_queue: true,
            },
        );
        let code = match alice.drain().remove(0) {
            ServerMsg::JamState { room } => {
                assert_eq!(room.revision, 1);
                assert_eq!(room.members[0].role, "host");
                room.code
            }
            other => panic!("expected JamState, got {other:?}"),
        };

        hub.handle_message(bob.session_id, ClientMsg::JamJoin { code: code.clone() });
        hub.handle_message(charlie.session_id, ClientMsg::JamJoin { code: code.clone() });
        let _ = (alice.drain(), bob.drain(), charlie.drain());

        // Guest Charlie explicitly leaves -> removed immediately, room stays alive.
        hub.handle_message(charlie.session_id, ClientMsg::JamLeave);
        assert_eq!(charlie.drain(), vec![ServerMsg::JamLeft { reason: None }]);
        let alice_after_charlie = alice.drain();
        assert!(matches!(
            &alice_after_charlie[0],
            ServerMsg::JamEvent {
                kind: JamEventKind::MemberLeft,
                username,
                ..
            } if username == "Charlie"
        ));
        assert!(matches!(
            &alice_after_charlie[1],
            ServerMsg::JamState { room } if room.members.len() == 2 && room.revision >= 4
        ));
        let _ = bob.drain();

        // Host Alice abruptly disconnects -> 10s grace timer starts, room is NOT closed yet.
        hub.disconnect(alice.session_id);
        assert!(bob.drain().is_empty());
        assert_eq!(hub.stats().active_rooms, 1);

        // Before 10s, Alice reconnects -> auto-reattached seamlessly!
        let mut alice_reconn = TestClient::connect(&mut hub);
        alice_reconn.hello(&mut hub, 1, "Alice", vec![], true);
        let reconn_msgs = alice_reconn.drain();
        assert!(
            reconn_msgs
                .iter()
                .any(|m| matches!(m, ServerMsg::JamState { room } if room.code == code && room.host_user_id == 1)),
            "reconnected host must receive JamState"
        );
        assert!(bob.drain().iter().any(|m| matches!(m, ServerMsg::JamState { room } if room.members.len() == 2)));

        // Host disconnects again and DOES NOT return within 10s -> room closes with host_disconnected.
        hub.disconnect(alice_reconn.session_id);
        assert_eq!(
            hub.expire_disconnected_hosts_at(Instant::now() + Duration::from_secs(9), HOST_DISCONNECT_GRACE),
            0
        );
        assert_eq!(
            hub.expire_disconnected_hosts_at(Instant::now() + Duration::from_secs(11), HOST_DISCONNECT_GRACE),
            1
        );
        assert_eq!(hub.stats().active_rooms, 0);
        assert_eq!(
            bob.drain(),
            vec![ServerMsg::RoomClosed {
                code: code.clone(),
                reason: "host_disconnected".to_string(),
            }]
        );

        // New room: explicit JamEnd by host immediately closes room with host_ended.
        let mut alice2 = TestClient::connect(&mut hub);
        alice2.hello(&mut hub, 1, "Alice", vec![], true);
        let _ = alice2.drain();
        hub.handle_message(
            alice2.session_id,
            ClientMsg::JamCreate {
                track: None,
                is_playing: false,
                position_ms: 0,
                queue: vec![],
                guests_can_add_to_queue: true,
            },
        );
        let code2 = match alice2.drain().remove(0) {
            ServerMsg::JamState { room } => room.code,
            other => panic!("expected JamState, got {other:?}"),
        };
        hub.handle_message(bob.session_id, ClientMsg::JamJoin { code: code2.clone() });
        let _ = (alice2.drain(), bob.drain());

        hub.handle_message(alice2.session_id, ClientMsg::JamEnd);
        assert_eq!(
            alice2.drain(),
            vec![ServerMsg::JamLeft {
                reason: Some("host_ended".to_string())
            }]
        );
        assert_eq!(
            bob.drain(),
            vec![ServerMsg::RoomClosed {
                code: code2,
                reason: "host_ended".to_string(),
            }]
        );
        assert_eq!(hub.stats().active_rooms, 0);
    }

    #[test]
    fn jam_guest_queue_play_next_and_authoritative_controls() {
        let mut hub = HubState::new();
        let mut alice = TestClient::connect(&mut hub);
        let mut bob = TestClient::connect(&mut hub);

        alice.hello(&mut hub, 1, "Alice", vec![], true);
        bob.hello(&mut hub, 2, "Bob", vec![], true);
        let _ = (alice.drain(), bob.drain());

        hub.handle_message(
            alice.session_id,
            ClientMsg::JamCreate {
                track: Some(sample_track(100, "Now Playing")),
                is_playing: true,
                position_ms: 0,
                queue: vec![sample_track(101, "Existing")],
                guests_can_add_to_queue: true,
            },
        );
        let code = match alice.drain().remove(0) {
            ServerMsg::JamState { room } => room.code,
            other => panic!("expected JamState, got {other:?}"),
        };

        hub.handle_message(bob.session_id, ClientMsg::JamJoin { code });
        let _ = (alice.drain(), bob.drain());

        // Guest Play Next inserts at index 0 and stamps added_by_name.
        hub.handle_message(
            bob.session_id,
            ClientMsg::JamQueuePlayNext {
                track: sample_track(200, "Guest Next"),
            },
        );
        let bob_next = bob.drain();
        assert!(matches!(
            &bob_next[0],
            ServerMsg::JamState { room }
            if room.queue.len() == 2
                && room.queue[0].id == 200
                && room.queue[0].added_by_name.as_deref() == Some("Bob")
                && room.queue[1].id == 101
        ));
        assert!(matches!(
            &bob_next[1],
            ServerMsg::JamEvent {
                kind: JamEventKind::TrackPlayNext,
                username,
                ..
            } if username == "Bob"
        ));
        let _ = alice.drain();

        // Guest cannot seek / pause / advance / remove / move / clear.
        hub.handle_message(bob.session_id, ClientMsg::JamSeek { position_ms: 5_000 });
        assert!(matches!(bob.drain().as_slice(), [ServerMsg::Error { .. }]));
        hub.handle_message(
            bob.session_id,
            ClientMsg::JamSetPlaying {
                is_playing: false,
                position_ms: 0,
            },
        );
        assert!(matches!(bob.drain().as_slice(), [ServerMsg::Error { .. }]));
        hub.handle_message(bob.session_id, ClientMsg::JamAdvanceQueue);
        assert!(matches!(bob.drain().as_slice(), [ServerMsg::Error { .. }]));

        // Host advance_queue pops index 0 ("Guest Next") into current_track.
        hub.handle_message(alice.session_id, ClientMsg::JamAdvanceQueue);
        let bob_adv = bob.drain();
        assert!(matches!(
            &bob_adv[0],
            ServerMsg::JamState { room }
            if room.current_track.as_ref().is_some_and(|t| t.id == 200)
                && room.queue.len() == 1
                && room.queue[0].id == 101
                && room.is_playing
                && room.position_ms == 0
                && room.server_now_ms > 0
        ));
        let _ = alice.drain();

        // Host disables guest queue additions -> PlayNext denied.
        hub.handle_message(
            alice.session_id,
            ClientMsg::JamSetPermissions {
                guests_can_add_to_queue: false,
            },
        );
        let _ = (alice.drain(), bob.drain());
        hub.handle_message(
            bob.session_id,
            ClientMsg::JamQueuePlayNext {
                track: sample_track(300, "Denied"),
            },
        );
        assert!(matches!(bob.drain().as_slice(), [ServerMsg::Error { .. }]));
    }

    #[test]
    fn empty_room_reaper_respects_host_grace_period() {
        let mut hub = HubState::new();
        let mut alice = TestClient::connect(&mut hub);

        alice.hello(&mut hub, 1, "Alice", vec![], true);
        let _ = alice.drain();

        hub.handle_message(
            alice.session_id,
            ClientMsg::JamCreate {
                track: None,
                is_playing: false,
                position_ms: 0,
                queue: vec![],
                guests_can_add_to_queue: true,
            },
        );
        let _ = alice.drain();
        assert_eq!(hub.stats().active_rooms, 1);

        // Explicit leave by solo host closes immediately.
        hub.handle_message(alice.session_id, ClientMsg::JamLeave);
        assert_eq!(hub.stats().active_rooms, 0);
    }

    #[test]
    fn ping_pong_and_unauthenticated_guard() {
        let mut hub = HubState::new();
        let mut client = TestClient::connect(&mut hub);

        hub.handle_message(client.session_id, ClientMsg::Ping { client_ts_ms: 777 });
        let msgs = client.drain();
        assert!(matches!(
            msgs.as_slice(),
            [ServerMsg::Pong {
                client_ts_ms: 777,
                server_ts_ms
            }] if *server_ts_ms > 0
        ));

        hub.handle_message(client.session_id, ClientMsg::ClearPresence);
        assert!(matches!(
            client.drain().as_slice(),
            [ServerMsg::Error { .. }]
        ));
    }
}
