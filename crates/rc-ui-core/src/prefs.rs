use crate::i18n::{loc, tr};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum NowPlayingSide {
    #[default]
    Right,
    Left,
    Hidden,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum CloseBehavior {
    #[default]
    MinimizeToTray,
    QuitApp,
    AskEveryTime,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum PerformanceProfile {
    /// Полный режим: DX12/D3D11 Glass, 60+ FPS, обложки до 640px.
    #[default]
    Classic,
    /// Слабый ПК: без DWM blur и GPU-шейдеров, 30 FPS, обложки 160px.
    Lite,
    /// Минимальный расход RAM: обложки 64px, без визуализаций и анимаций, 20 FPS.
    UltraLite,
}

impl PerformanceProfile {
    pub fn title(self) -> &'static str {
        match self {
            Self::Classic => "Classic",
            Self::Lite => "Lite",
            Self::UltraLite => "Ultra-Lite",
        }
    }

    pub fn is_lite(self) -> bool {
        !matches!(self, Self::Classic)
    }

    pub fn max_cover_px(self) -> u32 {
        match self {
            // 336x336 packs 3x3 (9 tiles) per 1024x1024 D3D11 atlas instead of 2x2 (4 tiles)
            // while remaining crisp on the 290-340px Now Playing & Karaoke hero covers.
            Self::Classic => 336,
            Self::Lite => 160,
            Self::UltraLite => 64,
        }
    }

    pub fn max_cached_textures(self) -> usize {
        match self {
            Self::Classic => 160,
            Self::Lite => 80,
            Self::UltraLite => 48,
        }
    }

    pub fn from_tag(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "classic" => Some(Self::Classic),
            "lite" => Some(Self::Lite),
            "ultralite" | "ultra-lite" | "ultra_lite" => Some(Self::UltraLite),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum GameMode {
    Off,
    #[default]
    AutoFullscreen,
    AlwaysOn,
}

impl GameMode {
    pub fn title(self) -> &'static str {
        match self {
            Self::Off => loc("Off", "Выкл"),
            Self::AutoFullscreen => loc("Auto (fullscreen)", "Авто (полный экран)"),
            Self::AlwaysOn => loc("Always on", "Всегда вкл"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum DiscordStatusDisplayPref {
    #[default]
    App,
    Artist,
    Track,
}

impl DiscordStatusDisplayPref {
    pub fn title(self) -> &'static str {
        match self {
            Self::App => "Nimbus",
            Self::Artist => loc("Artist", "Исполнитель"),
            Self::Track => loc("Track title", "Название трека"),
        }
    }

    pub fn to_audio(self) -> rc_audio::DiscordStatusDisplay {
        match self {
            Self::App => rc_audio::DiscordStatusDisplay::App,
            Self::Artist => rc_audio::DiscordStatusDisplay::Artist,
            Self::Track => rc_audio::DiscordStatusDisplay::Track,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppPrefs {
    #[serde(default)]
    pub close_behavior: CloseBehavior,
    #[serde(default)]
    pub autostart_windows: bool,
    #[serde(default = "default_true_pref")]
    pub autostart_minimized: bool,
    #[serde(default = "default_cache_quota")]
    pub cache_quota_mb: u32,
    #[serde(default)]
    pub local_music_folders: Vec<String>,
    #[serde(default)]
    pub performance_profile: PerformanceProfile,
    #[serde(default)]
    pub transparent_window: bool,
    #[serde(default = "default_true_pref")]
    pub animations_enabled: bool,
    #[serde(default)]
    pub fps_limit: Option<u32>,
    #[serde(default = "default_true_pref")]
    pub auto_skip_errors: bool,
    #[serde(default = "default_true_pref")]
    pub pause_on_device_disconnect: bool,
    #[serde(default)]
    pub perf_hud_open: bool,
    #[serde(default = "default_true_pref")]
    pub time_atmosphere: bool,
    #[serde(default = "default_true_pref")]
    pub glass_mood_lens: bool,
    #[serde(default)]
    pub now_playing_side: NowPlayingSide,
    #[serde(default = "default_true_pref")]
    pub hide_island_in_fullscreen: bool,
    #[serde(default = "default_true_pref")]
    pub show_waveform_comments: bool,
    #[serde(default = "default_true_pref")]
    pub island_show_lyrics: bool,
    #[serde(default, rename = "ambient_canvas_v2")]
    pub ambient_canvas: bool,
    #[serde(default)]
    pub game_mode: GameMode,
    #[serde(default = "default_true_pref")]
    pub hotkey_like_enabled: bool,
    /// Smart Mix: background RMS outro/intro analysis to crossfade cleanly without empty tails.
    #[serde(default)]
    pub smart_mix: bool,
    /// Hide Discord Rich Presence automatically while paused (Spotify-like behavior).
    #[serde(default = "default_true_pref")]
    pub discord_hide_on_pause: bool,
    /// Field shown in Discord member list (`Nimbus` / `Artist` / `Track title`).
    #[serde(default)]
    pub discord_status_display: DiscordStatusDisplayPref,
    /// Nimbus Jam & Friends Live Presence WebSocket server URL (`ws://` or `wss://`).
    #[serde(default = "default_jam_server_url")]
    pub jam_server_url: String,
    /// `true` when the user explicitly overrode `jam_server_url` in Advanced Settings.
    #[serde(default)]
    pub jam_server_url_custom: bool,
    /// Share current listening track with online Nimbus friends.
    #[serde(default = "default_true_pref")]
    pub share_listening_with_friends: bool,
    /// Appear in the public Nimbus top listeners leaderboard.
    #[serde(default = "default_true_pref")]
    pub show_in_leaderboard: bool,
}

fn default_true_pref() -> bool {
    true
}

fn default_cache_quota() -> u32 {
    500
}

fn default_jam_server_url() -> String {
    rc_core::default_jam_ws_url()
}

impl AppPrefs {
    /// Returns the effective Nimbus Server WebSocket URL, migrating legacy untouched local
    /// defaults to the production endpoint while strictly preserving manual user overrides.
    pub fn effective_jam_server_url(&mut self) -> String {
        let trimmed = self.jam_server_url.trim();
        let is_legacy_local_default = !self.jam_server_url_custom
            && (trimmed.is_empty()
                || trimmed.eq_ignore_ascii_case("ws://127.0.0.1:8787/ws")
                || trimmed.eq_ignore_ascii_case("ws://127.0.0.1:8787")
                || trimmed.eq_ignore_ascii_case("ws://localhost:8787/ws")
                || trimmed.eq_ignore_ascii_case("ws://localhost:8787"));
        if is_legacy_local_default {
            self.jam_server_url = default_jam_server_url();
        }
        self.jam_server_url.clone()
    }
}

impl Default for AppPrefs {
    fn default() -> Self {
        Self {
            close_behavior: CloseBehavior::MinimizeToTray,
            autostart_windows: false,
            autostart_minimized: true,
            cache_quota_mb: 500,
            local_music_folders: Vec::new(),
            performance_profile: PerformanceProfile::Classic,
            transparent_window: false,
            animations_enabled: true,
            fps_limit: None,
            auto_skip_errors: true,
            pause_on_device_disconnect: true,
            perf_hud_open: false,
            time_atmosphere: true,
            glass_mood_lens: true,
            now_playing_side: NowPlayingSide::Right,
            hide_island_in_fullscreen: true,
            show_waveform_comments: true,
            island_show_lyrics: true,
            ambient_canvas: false,
            game_mode: GameMode::AutoFullscreen,
            hotkey_like_enabled: true,
            smart_mix: false,
            discord_hide_on_pause: true,
            discord_status_display: DiscordStatusDisplayPref::App,
            jam_server_url: default_jam_server_url(),
            jam_server_url_custom: false,
            share_listening_with_friends: true,
            show_in_leaderboard: true,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FeedDurationFilter {
    All,
    TracksUnder10m,
    MixesOver15m,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrackSortMode {
    Newest,
    Oldest,
    Title,
    Artist,
    Duration,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LibraryTab {
    Likes,
    Playlists,
    History,
    Offline,
    Local,
}

impl LibraryTab {
    pub fn title(self) -> &'static str {
        match self {
            Self::Likes => loc("Likes", "Лайки"),
            Self::Playlists => loc("Playlists", "Плейлисты"),
            Self::History => loc("History", "История"),
            Self::Offline => loc("Offline", "Оффлайн"),
            Self::Local => loc("Local PC", "Локальные"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NavPage {
    Home,
    Feed,
    Reels,
    Friends,
    Library,
    Search,
    Stats,
    TrackDetail,
    Artist,
    PlaylistDetail,
    Settings,
}

impl NavPage {
    pub fn title(self) -> String {
        match self {
            Self::Home => tr("nav.home"),
            Self::Feed => tr("nav.feed"),
            Self::Reels => tr("nav.reels"),
            Self::Friends => tr("nav.friends"),
            Self::Library => tr("nav.library"),
            Self::Search => tr("nav.search"),
            Self::Stats => tr("nav.stats"),
            Self::TrackDetail => loc("Track", "Трек").to_string(),
            Self::Artist => loc("Artist", "Артист").to_string(),
            Self::PlaylistDetail => loc("Playlist", "Плейлист").to_string(),
            Self::Settings => tr("nav.settings"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jam_url_defaults_to_prod_and_migrates_legacy_local_only_when_not_custom() {
        let mut prefs = AppPrefs::default();
        assert_eq!(prefs.jam_server_url, rc_core::default_jam_ws_url());
        assert!(!prefs.jam_server_url_custom);

        // Untouched legacy local default migrates to prod
        prefs.jam_server_url = "ws://127.0.0.1:8787/ws".to_string();
        assert_eq!(prefs.effective_jam_server_url(), rc_core::default_jam_ws_url());

        // Explicit user override in Advanced Settings is strictly preserved (even localhost)
        prefs.jam_server_url = "ws://127.0.0.1:8787/ws".to_string();
        prefs.jam_server_url_custom = true;
        assert_eq!(prefs.effective_jam_server_url(), "ws://127.0.0.1:8787/ws");
    }
}
