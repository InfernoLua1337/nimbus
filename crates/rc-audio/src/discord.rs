use parking_lot::{Condvar, Mutex};
use rc_core::Track;
use serde_json::{Value, json};
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::windows::io::AsRawHandle;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use windows_sys::Win32::System::Pipes::PeekNamedPipe;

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
    jam: Option<DiscordJamContext>,
    activity: Option<Value>,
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
                jam: None,
                activity: None,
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

    pub fn status(&self) -> DiscordStatus {
        self.shared.0.lock().status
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
pub const NIMBUS_OPEN_BRIDGE_URL: &str = "https://allah-agency.lol/open";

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

#[allow(clippy::too_many_arguments)]
fn track_activity(
    track: &Track,
    playing: bool,
    position_secs: f64,
    speed: f64,
    now_ms: u64,
    config: DiscordRpcConfig,
    context_title: Option<&str>,
    jam: Option<&DiscordJamContext>,
) -> Option<Value> {
    if !playing && config.hide_on_pause {
        return None;
    }

    let title = clamp_discord_field(&track.title, 128, "Nimbus");
    let artist = clamp_discord_field(track.user.display_name(), 128, "SoundCloud");

    let large_image = track
        .best_artwork_url()
        .filter(|u| valid_discord_image_url(u))
        .unwrap_or_else(|| "nimbus".to_string());
    let large_text = resolve_large_text(track, context_title, jam);

    let mut assets = json!({
        "large_image": large_image,
        "large_text": large_text,
    });

    if !playing {
        let paused_small = if let Some(jam) = jam {
            clamp_discord_field(&format!("На паузе · Jam {}", jam.code), 128, "На паузе")
        } else {
            "На паузе".to_string()
        };
        assets["small_image"] = json!("nimbus");
        assets["small_text"] = json!(paused_small);
    } else if let Some(jam) = jam {
        let count = jam.member_count.max(1);
        let jam_label = clamp_discord_field(
            &format!("В комнате Jam {} · {count} участн.", jam.code),
            128,
            "Nimbus Jam",
        );
        assets["small_image"] = json!("nimbus");
        assets["small_text"] = json!(jam_label);
    }

    let mut activity = json!({
        "type": 2,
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

    if let Some(ref permalink) = track.permalink_url
        && valid_soundcloud_button_url(permalink)
    {
        let mut buttons = Vec::with_capacity(2);
        if let Some(nimbus_url) = nimbus_listen_button_url(permalink) {
            let nimbus_label = if let Some(jam) = jam {
                clamp_discord_field(
                    &format!("Слушать · Jam {}", jam.code),
                    32,
                    "Слушать в Nimbus",
                )
            } else {
                "Слушать в Nimbus".to_string()
            };
            buttons.push(json!({
                "label": nimbus_label,
                "url": nimbus_url,
            }));
        }
        buttons.push(json!({
            "label": "Открыть в SoundCloud",
            "url": permalink,
        }));
        activity["buttons"] = Value::Array(buttons);
    }

    Some(activity)
}

impl Drop for DiscordRpc {
    fn drop(&mut self) {
        self.shared.0.lock().stop = true;
        self.shared.1.notify_one();
    }
}

fn worker(shared: Arc<(Mutex<State>, Condvar)>) {
    let mut pipe: Option<File> = None;
    let mut sent_revision = 0;
    loop {
        let (enabled, activity, revision, stop) = {
            let mut state = shared.0.lock();
            if state.revision == sent_revision && !state.stop {
                shared.1.wait_for(&mut state, Duration::from_secs(8));
            }
            (
                state.enabled,
                state.activity.clone(),
                state.revision,
                state.stop,
            )
        };
        let desired = enabled && !stop;
        if !desired && let Some(mut old) = pipe.take() {
            let _ = send_activity(&mut old, None, revision);
        }
        if stop {
            break;
        }
        if !desired {
            sent_revision = revision;
            continue;
        }

        let status = (|| {
            if pipe.is_none() {
                pipe = Some(connect(APPLICATION_ID)?);
                sent_revision = 0;
            }
            let Some(connection) = pipe.as_mut() else {
                return Err(io::Error::new(
                    io::ErrorKind::NotConnected,
                    "Discord pipe missing",
                ));
            };
            if revision != sent_revision {
                send_activity(connection, activity.clone(), revision)?;
                sent_revision = revision;
            }
            Ok::<_, io::Error>(if activity.is_some() {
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

fn connect(id: &str) -> io::Result<File> {
    let mut last_err = None;
    for i in 0..10 {
        let path = format!(r"\\.\pipe\discord-ipc-{i}");
        if let Ok(mut file) = OpenOptions::new().read(true).write(true).open(path) {
            match write_frame(&mut file, 0, &json!({"v": 1, "client_id": id}).to_string())
                .and_then(|()| wait_for_reply(&mut file, |value| value["evt"] == "READY"))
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

fn send_activity(pipe: &mut File, activity: Option<Value>, revision: u64) -> io::Result<()> {
    let nonce = format!("nimbus-{revision}");
    let payload = json!({
        "cmd": "SET_ACTIVITY",
        "args": {"pid": std::process::id(), "activity": activity},
        "nonce": nonce,
    });
    write_frame(pipe, 1, &payload.to_string())?;
    wait_for_reply(pipe, |value| {
        value["cmd"] == "SET_ACTIVITY" && value["nonce"] == nonce
    })
}

fn wait_for_reply(file: &mut File, expected: impl Fn(&Value) -> bool) -> io::Result<()> {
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
fn read_exact_with_deadline(file: &mut File, buf: &mut [u8], deadline: Instant) -> io::Result<()> {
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

fn write_frame(file: &mut File, opcode: u32, payload: &str) -> io::Result<()> {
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
        let act = track_activity(&track, true, 60.0, 1.0, now_ms, cfg, None, None)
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
        assert_eq!(act["buttons"][0]["label"], "Слушать в Nimbus");
        assert_eq!(
            act["buttons"][0]["url"],
            "https://allah-agency.lol/open?url=https%3A%2F%2Fsoundcloud.com%2Fm83%2Fmidnight-city"
        );
        assert_eq!(act["buttons"][1]["label"], "Открыть в SoundCloud");
        assert_eq!(
            act["buttons"][1]["url"],
            "https://soundcloud.com/m83/midnight-city"
        );

        // 1.25x speed at 60s -> elapsed scaled = 48_000, remaining scaled = 120_000
        let fast = track_activity(&track, true, 60.0, 1.25, now_ms, cfg, Some("Night Drive"), None)
            .expect("fast playing activity");
        assert_eq!(fast["assets"]["large_text"], "Night Drive");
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
        );
        assert!(hidden.is_none());

        // hide_on_pause = false -> no timestamps, pure artist state, small_text = "На паузе"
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
            None,
        )
        .expect("paused activity when hide_on_pause is false");
        assert!(shown.get("timestamps").is_none());
        assert_eq!(shown["state"], "Artist");
        assert_eq!(shown["assets"]["large_text"], "Nimbus");
        assert_eq!(shown["assets"]["small_text"], "На паузе");
    }

    #[test]
    fn jam_room_context_and_application_id() {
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
            Some(&jam),
        )
        .expect("jam playing activity");
        assert!(act["details"].as_str().unwrap().chars().count() >= 2);
        assert!(act["assets"]["small_text"].as_str().unwrap().contains("NMB-4K9"));
        assert!(act["buttons"][0]["label"].as_str().unwrap().contains("NMB-4K9"));
    }
}
