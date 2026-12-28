pub mod anim;
pub mod hub;
pub mod i18n;
pub mod net_draft;
pub mod perf;
pub mod prefs;
pub mod theme;
pub mod win_sys;

use parking_lot::Mutex;
use std::sync::Arc;

pub type UiWakeFn = Arc<dyn Fn() + Send + Sync>;
pub type UiWakeSlot = Arc<Mutex<Option<UiWakeFn>>>;

pub fn new_wake_slot() -> UiWakeSlot {
    Arc::new(Mutex::new(None))
}

pub fn wake_ui(slot: &UiWakeSlot) {
    if let Some(cb) = slot.lock().as_ref().cloned() {
        cb();
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayCommand {
    ShowWindow,
    PrevTrack,
    TogglePlayPause,
    NextTrack,
    LikeCurrentTrack,
    Quit,
}

#[derive(Clone, Debug)]
pub struct TrayMenuSnapshot {
    pub track_title: Option<String>,
    pub track_artist: Option<String>,
    pub is_playing: bool,
    pub is_liked: bool,
    pub is_russian: bool,
    pub is_light: bool,
    pub accent_rgb: [u8; 3],
    pub progress: f32,
    pub position_secs: f64,
    pub duration_secs: f64,
    pub cover_rgba: Option<(u32, u32, std::sync::Arc<Vec<u8>>)>,
}

impl Default for TrayMenuSnapshot {
    fn default() -> Self {
        Self {
            track_title: None,
            track_artist: None,
            is_playing: false,
            is_liked: false,
            is_russian: true,
            is_light: false,
            accent_rgb: [128, 128, 128],
            progress: 0.0,
            position_secs: 0.0,
            duration_secs: 0.0,
            cover_rgba: None,
        }
    }
}
