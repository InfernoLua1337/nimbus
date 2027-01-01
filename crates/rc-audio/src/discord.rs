use parking_lot::{Condvar, Mutex};
use rc_core::Track;
use serde_json::{Value, json};
use std::collections::VecDeque;
#[cfg(target_os = "windows")]
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
#[cfg(target_os = "windows")]
use std::os::windows::io::AsRawHandle;
#[cfg(unix)]
use std::os::unix::net::UnixStream;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
#[cfg(target_os = "windows")]
use windows_sys::Win32::System::Pipes::PeekNamedPipe;

#[cfg(target_os = "windows")]
type IpcStream = File;
#[cfg(unix)]
type IpcStream = UnixStream;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DiscordStatus {
    Disabled,
    Waiting,
    Ready,
    Active,
    Rejected,
}

/// Controls which field Discord shows in the member list (`Listening to ...`).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
#[repr(u8)]
pub enum DiscordStatusDisplay {
    /// `Listening to Nimbus` (type 0)
    #[default]
    App = 0,
    /// `Listening to <Artist>` (type 1)
    Artist = 1,
    /// `Listening to <Track Title>` (type 2)
    Track = 2,
}

/// Active Jam room metadata shown inside the Discord Rich Presence card.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct DiscordJamContext {
    pub code: String,
    pub member_count: usize,
}

/// User-configurable Discord Rich Presence display options.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct DiscordRpcConfig {
    pub hide_on_pause: bool,
    pub status_display_type: DiscordStatusDisplay,
}

impl Default for DiscordRpcConfig {
    fn default() -> Self {
        Self {
            hide_on_pause: true,
            status_display_type: DiscordStatusDisplay::App,
        }
    }
}

/// Nimbus Discord Application ID (`Слушает Nimbus`).
pub const APPLICATION_ID: &str = "1586871517193437390";

struct State {
    enabled: bool,
    config: DiscordRpcConfig,
    context_title: Option<String>,
    activity_label: Option<String>,
    jam: Option<DiscordJamContext>,
    activity: Option<Value>,
    pending_joins: VecDeque<String>,
    revision: u64,
    status: DiscordStatus,
    stop: bool,
}

pub struct DiscordRpc {
    shared: Arc<(Mutex<State>, Condvar)>,
}

impl DiscordRpc {
    pub fn new(enabled: bool) -> Self {
        let status = if enabled {
            DiscordStatus::Waiting
        } else {
            DiscordStatus::Disabled
        };
        let shared = Arc::new((
            Mutex::new(State {
                enabled,
                config: DiscordRpcConfig::default(),
                context_title: None,
                activity_label: None,
                jam: None,
                activity: None,
                pending_joins: VecDeque::new(),
                revision: 1,
                status,
                stop: false,
            }),
            Condvar::new(),
        ));
        let task = shared.clone();
        let _ = std::thread::Builder::new()
            .name("rc-discord".into())
            .spawn(move || worker(task));
        Self { shared }
    }

    pub fn set_enabled(&self, enabled: bool) {
        let mut state = self.shared.0.lock();
        if state.enabled != enabled {
            state.enabled = enabled;
            state.status = if !enabled {
                DiscordStatus::Disabled
            } else {
                DiscordStatus::Waiting
            };
            state.revision = state.revision.wrapping_add(1);
            self.shared.1.notify_one();
        }
    }

    pub fn set_config(&self, config: DiscordRpcConfig) {
        let mut state = self.shared.0.lock();
        state.config = config;
    }

    pub fn config(&self) -> DiscordRpcConfig {
        self.shared.0.lock().config
    }

    pub fn set_context_title(&self, title: Option<String>) {
        let clean = title
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        self.shared.0.lock().context_title = clean;
    }

    pub fn set_jam_context(&self, jam: Option<DiscordJamContext>) {
        self.shared.0.lock().jam = jam;
    }

    pub fn set_activity_label(&self, label: Option<String>) {
        let clean = label
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let mut state = self.shared.0.lock();
        if state.activity_label != clean {
            state.activity_label = clean;
            state.revision = state.revision.wrapping_add(1);
            self.shared.1.notify_one();
        }
    }

    pub fn update_idle(&self) {
        let mut state = self.shared.0.lock();
        state.activity = idle_activity(
            state.config,
            state.activity_label.as_deref(),
            state.jam.as_ref(),
        );
        state.revision = state.revision.wrapping_add(1);
        self.shared.1.notify_one();
    }

    pub fn status(&self) -> DiscordStatus {
        self.shared.0.lock().status
    }

    /// Drains room codes received from Discord `ACTIVITY_JOIN` ("Join Jam" / chat invite clicks).
    pub fn take_join_requests(&self) -> Vec<String> {
        let mut state = self.shared.0.lock();
        state.pending_joins.drain(..).collect()
    }

    pub fn update_track(&self, track: &Track, is_playing: bool, position_secs: f64, speed: f64) {
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64;
        let mut state = self.shared.0.lock();
        let activity = track_activity(
            track,
            is_playing,
            position_secs,
            speed,
            now_ms,
            state.config,
            state.context_title.as_deref(),
            state.activity_label.as_deref(),
            state.jam.as_ref(),
        );
        state.activity = activity;
        state.revision = state.revision.wrapping_add(1);
        self.shared.1.notify_one();
    }

    pub fn clear_activity(&self) {
        let mut state = self.shared.0.lock();
        if state.activity.take().is_some() {
            state.revision = state.revision.wrapping_add(1);
            self.shared.1.notify_one();
        }
    }
}

fn clamp_discord_field(raw: &str, max_chars: usize, fallback: &str) -> String {
    let trimmed = raw.trim();
    let mut out: String = if trimmed.is_empty() {
        fallback.to_string()
    } else {
        trimmed.chars().take(max_chars).collect()
    };
    while out.chars().count() < 2 {
        out.push('\u{200B}');
    }
    out
}

fn valid_discord_image_url(url: &str) -> bool {
    url.starts_with("https://") && url.len() <= 256 && !url.chars().any(char::is_whitespace)
}

/// Public HTTPS bridge that opens the track in Nimbus via `nimbus://open?url=...`
/// (Discord Rich Presence buttons reject custom URI schemes directly).
pub const NIMBUS_OPEN_BRIDGE_URL: &str = "https://nimbusmusic.online/open";

/// Square 512x512 Nimbus icon used in Jam Discord RPC invites so Discord's chat embed
/// never displays a stale cover from a previous track while `party.id` stays active.
pub const NIMBUS_ICON_URL: &str = "https://nimbusmusic.online/brand/nimbus-icon.png";

fn valid_soundcloud_button_url(url: &str) -> bool {
    url::Url::parse(url).is_ok_and(|u| {
        u.scheme() == "https"
            && matches!(
                u.host_str(),
                Some("soundcloud.com" | "www.soundcloud.com" | "on.soundcloud.com")
            )
            && url.len() <= 512
    })
}

fn nimbus_listen_button_url(permalink: &str) -> Option<String> {
    if !valid_soundcloud_button_url(permalink) {
        return None;
    }
    let built = url::Url::parse_with_params(NIMBUS_OPEN_BRIDGE_URL, &[("url", permalink)]).ok()?;
    let s = built.to_string();
    (s.len() <= 512).then_some(s)
}

fn resolve_large_text(
    track: &Track,
    context_title: Option<&str>,
    jam: Option<&DiscordJamContext>,
) -> String {
    if let Some(ctx) = context_title.map(str::trim).filter(|s| !s.is_empty()) {
        return clamp_discord_field(ctx, 128, "Nimbus");
    }
    if let Some(meta) = track.publisher_metadata.as_ref() {
        if let Some(album) = meta
            .album_title
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return clamp_discord_field(album, 128, "Nimbus");
        }
        if let Some(release) = meta
            .release_title
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return clamp_discord_field(release, 128, "Nimbus");
        }
    }
    if let Some(jam) = jam {
        let count = jam.member_count.max(1);
        return clamp_discord_field(
            &format!("Nimbus Jam · {} ({count})", jam.code),
            128,
            "Nimbus",
        );
    }
    "Nimbus".to_string()
}

fn idle_activity(
    config: DiscordRpcConfig,
    activity_label: Option<&str>,
    jam: Option<&DiscordJamContext>,
) -> Option<Value> {
    let details = if let Some(jam) = jam {
        clamp_discord_field(
            &format!(
                "{} {} ({})",
                rc_net::loc("In Jam room", "В комнате Jam"),
                jam.code,
                jam.member_count.max(1)
            ),
            128,
            "Nimbus Jam",
        )
    } else {
        clamp_discord_field(
            activity_label.unwrap_or_else(|| rc_net::loc("In app", "В приложении")),
            128,
            "Nimbus",
        )
    };
    let state = if jam.is_some() {
        rc_net::loc("Waiting for track", "Ожидает трек")
    } else {
        rc_net::loc("Nothing playing", "Ничего не играет")
    };
    Some(json!({
        "type": 2,
        "status_display_type": config.status_display_type as u8,
        "details": details,
        "state": state,
        "assets": {
            "large_image": "nimbus",
            "large_text": "Nimbus",
        },
    }))
}

#[allow(clippy::too_many_arguments)]
fn track_activity(
    track: &Track,
    playing: bool,
    position_secs: f64,
    speed: f64,
    now_ms: u64,
    config: DiscordRpcConfig,
    context_title: Option<&str>,
    activity_label: Option<&str>,
    jam: Option<&DiscordJamContext>,
) -> Option<Value> {
    if !playing && config.hide_on_pause {
        return None;
    }

    let raw_artist = track.user.display_name();
    let title = if jam.is_some() {
        let joined = format!("{raw_artist} - {}", track.title.trim());
        clamp_discord_field(&joined, 128, "Nimbus Jam")
    } else {
        clamp_discord_field(&track.title, 128, "Nimbus")
    };
    let paused_lbl = rc_net::loc("Paused", "На паузе");
    let state_line = if !playing {
        if let Some(jam) = jam {
            format!("{paused_lbl} · Jam {}", jam.code)
        } else if let Some(act) = activity_label.filter(|s| !s.trim().is_empty()) {
            format!("{raw_artist} · {paused_lbl} · {act}")
        } else {
            format!("{raw_artist} · {paused_lbl}")
        }
    } else if let Some(jam) = jam {
        if config.status_display_type == DiscordStatusDisplay::Artist {
            format!("{raw_artist} · Jam {}", jam.code)
        } else {
            format!(
                "Jam {} · {}",
                jam.code,
                rc_net::loc("Listening together", "Слушают вместе")
            )
        }
    } else if let Some(act) = activity_label.filter(|s| !s.trim().is_empty()) {
        format!("{raw_artist} · {act}")
    } else {
        raw_artist.to_string()
    };
    let artist = clamp_discord_field(&state_line, 128, "SoundCloud");

    let large_image = if jam.is_some() {
        NIMBUS_ICON_URL.to_string()
    } else {
        track
            .best_artwork_url()
            .filter(|u| valid_discord_image_url(u))
            .unwrap_or_else(|| NIMBUS_ICON_URL.to_string())
    };
    let large_text = resolve_large_text(
        track,
        context_title.or(activity_label),
        jam,
    );

    let mut assets = json!({
        "large_image": large_image,
        "large_text": large_text,
    });

    if !playing {
        let paused_small = if let Some(jam) = jam {
            clamp_discord_field(&format!("{paused_lbl} · Jam {}", jam.code), 128, paused_lbl)
        } else if let Some(act) = activity_label.filter(|s| !s.trim().is_empty()) {
            clamp_discord_field(&format!("{paused_lbl} · {act}"), 128, paused_lbl)
        } else {
            paused_lbl.to_string()
        };
        if jam.is_none() {
            assets["small_image"] = json!(NIMBUS_ICON_URL);
        }
        assets["small_text"] = json!(paused_small);
    } else if jam.is_some() {
        // Skip duplicate small_image in Jam mode since large_image is already the Nimbus icon.
    } else if let Some(act) = activity_label.filter(|s| !s.trim().is_empty()) {
        assets["small_image"] = json!(NIMBUS_ICON_URL);
        assets["small_text"] = json!(clamp_discord_field(act, 128, "Nimbus"));
    }

    let mut activity = json!({
        // Discord desktop only exposes the native `+` chat invite button for `type: 0` (Playing)
        // on third-party Rich Presence apps (`type: 2` invites are reserved for Spotify).
        "type": if jam.is_some() { 0 } else { 2 },
        "status_display_type": config.status_display_type as u8,
        "details": title,
        "state": artist,
        "assets": assets,
    });

    if playing {
        let eff_speed = if speed.is_finite() {
            speed.clamp(0.50, 1.50)
        } else {
            1.0
        };
        let pos_ms = (position_secs.max(0.0) * 1000.0).round() as u64;
        let raw_dur_ms = track.duration_ms();
        let dur_ms = if raw_dur_ms > pos_ms {
            raw_dur_ms
        } else {
            pos_ms.saturating_add(1_000)
        };
        let remaining_ms = dur_ms.saturating_sub(pos_ms);

        let scaled_elapsed_ms = (pos_ms as f64 / eff_speed).round() as u64;
        let scaled_remaining_ms = ((remaining_ms as f64 / eff_speed).round() as u64).max(1_000);
        let start = now_ms.saturating_sub(scaled_elapsed_ms);
        let end = now_ms.saturating_add(scaled_remaining_ms);
        activity["timestamps"] = json!({
            "start": start,
            "end": end,
        });
    }

    if let Some(jam) = jam {
        // Discord forbids combining `buttons` and `secrets` in the same activity.
        // Using `party` + `secrets.join` unlocks native Spotify-style chat invites and "Join" buttons.
        let clean_code = jam.code.trim().to_ascii_uppercase();
        let member_count = jam.member_count.max(1);
        // Keep party slots compact (e.g. 1/4 instead of 1/16) so Discord doesn't render 15 empty dots.
        let max_size = (member_count + 2).clamp(4, 16);
        activity["instance"] = json!(true);
        activity["party"] = json!({
            "id": format!("nimbus-jam-{clean_code}"),
            "size": [member_count, max_size],
        });
        activity["secrets"] = json!({
            "join": format!("nimbus-jam:{clean_code}"),
        });
    } else if let Some(ref permalink) = track.permalink_url
        && let Some(nimbus_url) = nimbus_listen_button_url(permalink)
    {
        activity["buttons"] = json!([{
            "label": rc_net::loc("Listen on Nimbus", "Слушать в Nimbus"),
            "url": nimbus_url,
        }]);
    }

    Some(activity)
}

fn parse_join_secret(raw: &str) -> Option<String> {
    let stripped = raw
        .trim()
        .strip_prefix("nimbus-jam:")
        .unwrap_or_else(|| raw.trim());
    let upper = stripped.trim().to_ascii_uppercase();
    let suffix = upper.strip_prefix("NMB-").unwrap_or(&upper);
    if suffix.len() == 3 && suffix.bytes().all(|b| b.is_ascii_alphanumeric()) {
        Some(format!("NMB-{suffix}"))
    } else if (3..=12).contains(&upper.len())
        && upper
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    {
        Some(upper)
    } else {
        None
    }
}

fn enqueue_join_if_event(shared: &Arc<(Mutex<State>, Condvar)>, value: &Value) {
    if value["evt"] == "ACTIVITY_JOIN"
        && let Some(secret) = value["data"]["secret"].as_str()
        && let Some(code) = parse_join_secret(secret)
    {
        let mut st = shared.0.lock();
        if st.pending_joins.back().map(String::as_str) != Some(code.as_str())
            && st.pending_joins.len() < 8
        {
            st.pending_joins.push_back(code);
        }
    }
}

impl Drop for DiscordRpc {
    fn drop(&mut self) {
        self.shared.0.lock().stop = true;
        self.shared.1.notify_one();
    }
}

fn worker(shared: Arc<(Mutex<State>, Condvar)>) {
    let mut pipe: Option<IpcStream> = None;
    let mut sent_revision = 0;
    loop {
        let (enabled, activity, has_activity, revision, stop) = {
            let mut state = shared.0.lock();
            if state.revision == sent_revision && !state.stop {
                if !state.enabled && pipe.is_none() {
                    // Disabled & disconnected: park indefinitely (0 wakeups/s until enabled or dropped).
                    shared.1.wait(&mut state);
                } else {
                    let wait_dur = if pipe.is_some() {
                        Duration::from_millis(350)
                    } else {
                        Duration::from_secs(4)
                    };
                    shared.1.wait_for(&mut state, wait_dur);
                }
            }
            let act_changed = state.revision != sent_revision;
            (
                state.enabled,
                if act_changed {
                    state.activity.clone()
                } else {
                    None
                },
                state.activity.is_some(),
                state.revision,
                state.stop,
            )
        };
        let desired = enabled && !stop;
        if !desired && let Some(mut old) = pipe.take() {
            let _ = send_activity(&mut old, None, revision, &shared);
        }
        if stop {
            break;
        }
        if !desired {
            sent_revision = revision;
            continue;
        }

        let status = (|| {
            let mut just_connected = false;
            if pipe.is_none() {
                let mut conn = connect(APPLICATION_ID, &shared)?;
                // Best-effort subscribe for native Spotify-style `ACTIVITY_JOIN` chat invites.
                let _ = subscribe_activity_join(&mut conn, &shared);
                pipe = Some(conn);
                sent_revision = 0;
                just_connected = true;
            }
            let Some(connection) = pipe.as_mut() else {
                return Err(io::Error::new(
                    io::ErrorKind::NotConnected,
                    "Discord pipe missing",
                ));
            };
            drain_inbound_events(connection, &shared)?;
            if revision != sent_revision {
                let payload = if just_connected && activity.is_none() {
                    shared.0.lock().activity.clone()
                } else {
                    activity
                };
                send_activity(connection, payload, revision, &shared)?;
                sent_revision = revision;
            }
            Ok::<_, io::Error>(if has_activity {
                DiscordStatus::Active
            } else {
                DiscordStatus::Ready
            })
        })()
        .unwrap_or_else(|error| {
            pipe = None;
            sent_revision = revision;
            if error.kind() == io::ErrorKind::PermissionDenied {
                DiscordStatus::Rejected
            } else {
                DiscordStatus::Waiting
            }
        });
        let mut state = shared.0.lock();
        if state.revision == revision && state.enabled && !state.stop {
            state.status = status;
        }
    }
}

#[cfg(target_os = "windows")]
fn connect(id: &str, shared: &Arc<(Mutex<State>, Condvar)>) -> io::Result<IpcStream> {
    let mut last_err = None;
    for i in 0..10 {
        let path = format!(r"\\.\pipe\discord-ipc-{i}");
        if let Ok(mut file) = OpenOptions::new().read(true).write(true).open(path) {
            match write_frame(&mut file, 0, &json!({"v": 1, "client_id": id}).to_string())
                .and_then(|()| wait_for_reply(&mut file, shared, |value| value["evt"] == "READY"))
            {
                Ok(()) => return Ok(file),
                Err(err) => {
                    last_err = Some(err);
                    continue;
                }
            }
        }
    }
    Err(last_err.unwrap_or_else(|| {
        io::Error::new(io::ErrorKind::NotFound, "Discord IPC not present")
    }))
}

#[cfg(unix)]
fn connect(id: &str, shared: &Arc<(Mutex<State>, Condvar)>) -> io::Result<IpcStream> {
    let mut dirs = Vec::new();
    for var in ["XDG_RUNTIME_DIR", "TMPDIR", "TMP", "TEMP"] {
        if let Some(val) = std::env::var_os(var)
            && !val.is_empty()
        {
            dirs.push(std::path::PathBuf::from(val));
        }
    }
    dirs.push(std::path::PathBuf::from("/tmp"));

    let mut last_err = None;
    for dir in dirs {
        for sub in ["", "app/com.discordapp.Discord", "snap.discord"] {
            let base = if sub.is_empty() {
                dir.clone()
            } else {
                dir.join(sub)
            };
            for i in 0..10 {
                let path = base.join(format!("discord-ipc-{i}"));
                if !path.exists() {
                    continue;
                }
                if let Ok(mut stream) = UnixStream::connect(&path) {
                    let _ = stream.set_nonblocking(true);
                    match write_frame(&mut stream, 0, &json!({"v": 1, "client_id": id}).to_string())
                        .and_then(|()| {
                            wait_for_reply(&mut stream, shared, |value| value["evt"] == "READY")
                        }) {
                        Ok(()) => return Ok(stream),
                        Err(err) => {
                            last_err = Some(err);
                        }
                    }
                }
            }
        }
    }
    Err(last_err.unwrap_or_else(|| {
        io::Error::new(io::ErrorKind::NotFound, "Discord IPC socket not present")
    }))
}

fn subscribe_activity_join(
    pipe: &mut IpcStream,
    shared: &Arc<(Mutex<State>, Condvar)>,
) -> io::Result<()> {
    let nonce = "nimbus-sub-join";
    let payload = json!({
        "cmd": "SUBSCRIBE",
        "evt": "ACTIVITY_JOIN",
        "args": {},
        "nonce": nonce,
    });
    write_frame(pipe, 1, &payload.to_string())?;
    let _ = wait_for_reply(pipe, shared, |value| {
        value["cmd"] == "SUBSCRIBE" && value["nonce"] == nonce
    });
    Ok(())
}

#[cfg(target_os = "windows")]
fn drain_inbound_events(
    file: &mut IpcStream,
    shared: &Arc<(Mutex<State>, Condvar)>,
) -> io::Result<()> {
    for _ in 0..16 {
        let mut available = 0u32;
        if unsafe {
            PeekNamedPipe(
                file.as_raw_handle(),
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                &mut available,
                std::ptr::null_mut(),
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        if available < 8 {
            return Ok(());
        }
        let deadline = Instant::now() + Duration::from_millis(250);
        let mut header = [0u8; 8];
        read_exact_with_deadline(file, &mut header, deadline)?;
        let opcode = u32::from_le_bytes([header[0], header[1], header[2], header[3]]);
        let length = u32::from_le_bytes([header[4], header[5], header[6], header[7]]);
        if length > 65_536 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Discord IPC frame is too large",
            ));
        }
        let mut data = vec![0u8; length as usize];
        read_exact_with_deadline(file, &mut data, deadline)?;
        if opcode == 3 {
            write_frame(file, 4, std::str::from_utf8(&data).unwrap_or("{}"))?;
            continue;
        }
        if opcode == 2 {
            return Err(io::Error::new(
                io::ErrorKind::ConnectionReset,
                "Discord closed the IPC pipe",
            ));
        }
        if let Ok(value) = serde_json::from_slice::<Value>(&data) {
            enqueue_join_if_event(shared, &value);
        }
    }
    Ok(())
}

#[cfg(unix)]
fn drain_inbound_events(
    stream: &mut IpcStream,
    shared: &Arc<(Mutex<State>, Condvar)>,
) -> io::Result<()> {
    for _ in 0..16 {
        let mut header = [0u8; 8];
        match stream.read(&mut header) {
            Ok(0) => {
                return Err(io::Error::new(
                    io::ErrorKind::ConnectionReset,
                    "Discord closed the IPC socket",
                ));
            }
            Ok(n) if n < 8 => {
                let deadline = Instant::now() + Duration::from_millis(250);
                read_exact_with_deadline(stream, &mut header[n..], deadline)?;
            }
            Ok(_) => {}
            Err(err) if err.kind() == io::ErrorKind::WouldBlock => return Ok(()),
            Err(err) => return Err(err),
        }
        let opcode = u32::from_le_bytes([header[0], header[1], header[2], header[3]]);
        let length = u32::from_le_bytes([header[4], header[5], header[6], header[7]]);
        if length > 65_536 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Discord IPC frame is too large",
            ));
        }
        let deadline = Instant::now() + Duration::from_millis(250);
        let mut data = vec![0u8; length as usize];
        read_exact_with_deadline(stream, &mut data, deadline)?;
        if opcode == 3 {
            write_frame(stream, 4, std::str::from_utf8(&data).unwrap_or("{}"))?;
            continue;
        }
        if opcode == 2 {
            return Err(io::Error::new(
                io::ErrorKind::ConnectionReset,
                "Discord closed the IPC socket",
            ));
        }
        if let Ok(value) = serde_json::from_slice::<Value>(&data) {
            enqueue_join_if_event(shared, &value);
        }
    }
    Ok(())
}

fn send_activity(
    pipe: &mut IpcStream,
    activity: Option<Value>,
    revision: u64,
    shared: &Arc<(Mutex<State>, Condvar)>,
) -> io::Result<()> {
    let nonce = format!("nimbus-{revision}");
    let payload = json!({
        "cmd": "SET_ACTIVITY",
        "args": {"pid": std::process::id(), "activity": activity},
        "nonce": nonce,
    });
    write_frame(pipe, 1, &payload.to_string())?;
    wait_for_reply(pipe, shared, |value| {
        value["cmd"] == "SET_ACTIVITY" && value["nonce"] == nonce
    })
}

fn wait_for_reply(
    file: &mut IpcStream,
    shared: &Arc<(Mutex<State>, Condvar)>,
    expected: impl Fn(&Value) -> bool,
) -> io::Result<()> {
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let mut header = [0u8; 8];
        read_exact_with_deadline(file, &mut header, deadline)?;
        let opcode = u32::from_le_bytes([header[0], header[1], header[2], header[3]]);
        let length = u32::from_le_bytes([header[4], header[5], header[6], header[7]]);
        if length > 65_536 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Discord IPC frame is too large",
            ));
        }
        let mut data = vec![0u8; length as usize];
        read_exact_with_deadline(file, &mut data, deadline)?;
        if opcode == 3 {
            write_frame(file, 4, std::str::from_utf8(&data).unwrap_or("{}"))?;
            continue;
        }
        let value: Value = serde_json::from_slice(&data)?;
        if opcode == 2 {
            return Err(io::Error::new(
                io::ErrorKind::ConnectionReset,
                "Discord closed the IPC pipe",
            ));
        }
        enqueue_join_if_event(shared, &value);
        if value["evt"] == "ERROR" {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "Discord rejected Rich Presence",
            ));
        }
        if expected(&value) {
            return Ok(());
        }
    }
}

/// Reads exact bytes progressively so large Discord IPC frames never deadlock the named pipe buffer.
#[cfg(target_os = "windows")]
fn read_exact_with_deadline(
    file: &mut IpcStream,
    buf: &mut [u8],
    deadline: Instant,
) -> io::Result<()> {
    let mut filled = 0usize;
    while filled < buf.len() {
        if Instant::now() >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "Discord IPC reply timed out",
            ));
        }
        let mut available = 0u32;
        // SAFETY: `file.as_raw_handle()` is a valid open Windows named pipe handle for the duration of this call.
        if unsafe {
            PeekNamedPipe(
                file.as_raw_handle(),
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                &mut available,
                std::ptr::null_mut(),
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        if available == 0 {
            std::thread::sleep(Duration::from_millis(10));
            continue;
        }
        let to_read = (buf.len() - filled).min(available as usize);
        let n = file.read(&mut buf[filled..filled + to_read])?;
        if n == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "Discord IPC pipe closed",
            ));
        }
        filled += n;
    }
    Ok(())
}

#[cfg(unix)]
fn read_exact_with_deadline(
    stream: &mut IpcStream,
    buf: &mut [u8],
    deadline: Instant,
) -> io::Result<()> {
    let mut filled = 0usize;
    while filled < buf.len() {
        if Instant::now() >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "Discord IPC reply timed out",
            ));
        }
        match stream.read(&mut buf[filled..]) {
            Ok(0) => {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "Discord IPC socket closed",
                ));
            }
            Ok(n) => filled += n,
            Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(err),
        }
    }
    Ok(())
}

fn write_frame(file: &mut IpcStream, opcode: u32, payload: &str) -> io::Result<()> {
    let mut frame = Vec::with_capacity(8 + payload.len());
    frame.extend_from_slice(&opcode.to_le_bytes());
    frame.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    frame.extend_from_slice(payload.as_bytes());
    file.write_all(&frame)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rc_core::{PublisherMetadata, UserProfile};

    #[test]
    fn spotify_style_activity_with_native_ms_progress_and_speed() {
        let track = Track {
            title: "Midnight City".into(),
            user: UserProfile {
                username: "M83".into(),
                ..UserProfile::default()
            },
            duration: 210_000,
            artwork_url: Some("https://i1.sndcdn.com/artworks-abc-large.jpg".into()),
            permalink_url: Some("https://soundcloud.com/m83/midnight-city".into()),
            publisher_metadata: Some(PublisherMetadata {
                album_title: Some("Hurry Up, We're Dreaming".into()),
                ..PublisherMetadata::default()
            }),
            ..Track::default()
        };

        // 1.0x speed at 60s -> start = now - 60_000, end = now + 150_000
        let now_ms = 1_700_000_000_000u64;
        let cfg = DiscordRpcConfig {
            hide_on_pause: true,
            status_display_type: DiscordStatusDisplay::Artist,
        };
        let act = track_activity(&track, true, 60.0, 1.0, now_ms, cfg, None, None, None)
            .expect("playing activity must be Some");
        assert_eq!(act["type"], 2);
        assert_eq!(act["status_display_type"], 1);
        assert_eq!(act["details"], "Midnight City");
        assert_eq!(act["state"], "M83");
        assert_eq!(act["assets"]["large_text"], "Hurry Up, We're Dreaming");
        assert_eq!(
            act["assets"]["large_image"],
            "https://i1.sndcdn.com/artworks-abc-t500x500.jpg"
        );
        assert_eq!(
            act["timestamps"],
            json!({ "start": now_ms - 60_000, "end": now_ms + 150_000 })
        );
        assert_eq!(act["buttons"].as_array().unwrap().len(), 1);
        assert_eq!(act["buttons"][0]["label"], rc_net::loc("Listen on Nimbus", "Слушать в Nimbus"));
        assert_eq!(
            act["buttons"][0]["url"],
            "https://nimbusmusic.online/open?url=https%3A%2F%2Fsoundcloud.com%2Fm83%2Fmidnight-city"
        );

        // 1.25x speed at 60s -> elapsed scaled = 48_000, remaining scaled = 120_000
        let fast = track_activity(
            &track,
            true,
            60.0,
            1.25,
            now_ms,
            cfg,
            Some("Night Drive"),
            Some("Моя волна"),
            None,
        )
        .expect("fast playing activity");
        assert_eq!(fast["assets"]["large_text"], "Night Drive");
        assert_eq!(fast["assets"]["small_text"], "Моя волна");
        assert!(fast["state"].as_str().unwrap().contains("Моя волна"));
        assert_eq!(
            fast["timestamps"],
            json!({ "start": now_ms - 48_000, "end": now_ms + 120_000 })
        );
    }

    #[test]
    fn pause_hides_by_default_and_shows_clean_paused_when_disabled() {
        let track = Track {
            title: "Example".into(),
            user: UserProfile {
                username: "Artist".into(),
                ..UserProfile::default()
            },
            duration: 180_000,
            ..Track::default()
        };

        // Default hide_on_pause = true -> None
        let hidden = track_activity(
            &track,
            false,
            45.0,
            1.0,
            1_000_000,
            DiscordRpcConfig::default(),
            None,
            None,
            None,
        );
        assert!(hidden.is_none());

        // hide_on_pause = false -> no timestamps, paused state & small_text
        let shown = track_activity(
            &track,
            false,
            45.0,
            1.0,
            1_000_000,
            DiscordRpcConfig {
                hide_on_pause: false,
                status_display_type: DiscordStatusDisplay::App,
            },
            None,
            Some("Листает Рилсы"),
            None,
        )
        .expect("paused activity when hide_on_pause is false");
        assert!(shown.get("timestamps").is_none());
        let paused = rc_net::loc("Paused", "На паузе");
        assert_eq!(shown["state"], format!("Artist · {paused} · Листает Рилсы"));
        assert_eq!(shown["assets"]["large_text"], "Листает Рилсы");
        assert_eq!(shown["assets"]["small_text"], format!("{paused} · Листает Рилсы"));
    }

    #[test]
    fn jam_room_uses_native_party_and_join_secret_without_buttons() {
        assert_eq!(APPLICATION_ID, "1586871517193437390");
        let track = Track {
            title: "A".into(),
            duration: 120_000,
            permalink_url: Some("https://soundcloud.com/a/b".into()),
            ..Track::default()
        };
        let jam = DiscordJamContext {
            code: "NMB-4K9".into(),
            member_count: 3,
        };
        let act = track_activity(
            &track,
            true,
            10.0,
            1.0,
            500_000,
            DiscordRpcConfig::default(),
            None,
            Some("Друзья"),
            Some(&jam),
        )
        .expect("jam playing activity");
        assert_eq!(act["type"], 0, "Jam invites use type 0 so Discord enables the chat invite button");
        assert!(act["details"].as_str().unwrap().contains(" - A"));
        assert_eq!(
            act["state"],
            format!("Jam NMB-4K9 · {}", rc_net::loc("Listening together", "Слушают вместе"))
        );

        let artist_jam = track_activity(
            &track,
            true,
            10.0,
            1.0,
            500_000,
            DiscordRpcConfig {
                hide_on_pause: true,
                status_display_type: DiscordStatusDisplay::Artist,
            },
            None,
            Some("Друзья"),
            Some(&jam),
        )
        .expect("jam playing activity with artist status");
        assert_eq!(artist_jam["status_display_type"], 1);
        assert_eq!(artist_jam["state"], "SoundCloud User · Jam NMB-4K9");
        assert_eq!(act["assets"]["large_image"], NIMBUS_ICON_URL);
        assert!(act["assets"].get("small_image").is_none());
        assert!(act.get("buttons").is_none(), "Discord forbids mixing buttons and secrets");
        assert_eq!(act["instance"], true);
        assert_eq!(act["party"]["id"], "nimbus-jam-NMB-4K9");
        assert_eq!(act["party"]["size"], json!([3, 5]));
        assert_eq!(act["secrets"]["join"], "nimbus-jam:NMB-4K9");

        assert_eq!(parse_join_secret("nimbus-jam:NMB-4K9"), Some("NMB-4K9".into()));
        assert_eq!(parse_join_secret("nmb-4k9"), Some("NMB-4K9".into()));
        assert_eq!(parse_join_secret("4k9"), Some("NMB-4K9".into()));
        assert_eq!(parse_join_secret(""), None);
        assert_eq!(parse_join_secret("bad secret!"), None);
    }
}
