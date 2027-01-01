//! Apple-grade floating Desktop Dynamic Island (`UpdateLayeredWindow` + `ULW_ALPHA` + `WS_EX_NOACTIVATE`).
//! - Persistent floating pill when `enabled` over the desktop and non-fullscreen apps
//!   (auto-hides inside Nimbus itself, and hides in fullscreen apps when `hide_in_fullscreen` is on).
//! - Standalone always-popout notifications glide down smoothly over ANY window (including Nimbus) whenever
//!   `notif_seq` increments, regardless of `enabled` (respecting `hide_in_fullscreen`).
//! - Native DPI-aware physical pixel rendering with soft multi-layer drop shadow, translucent obsidian/pearl
//!   glass surface, subtle radial cover-accent/alert glow, and directional 1px specular rim.
//! - True SDF anti-aliased vector primitives (rounded play/pause/skip/heart/open/alert/check/retry icons +
//!   organic 4-bar visualizer).
//! - Bundled `Golos Text` registered via `AddFontMemResourceEx` (fallback: `Segoe UI Variable Text` / `Segoe UI`),
//!   rendered at 2× supersampled `CLEARTYPE_NATURAL_QUALITY` with fringe-free luminance downsampling and
//!   perceptual stem calibration for crisp, zero-halo typography.
//! - Zero per-frame GDI allocations, full RAII cleanup, near-zero idle CPU.

use parking_lot::Mutex;
use rc_audio::AudioEngine;
use rc_ui_core::win_sys::{is_current_process_foreground, is_other_app_fullscreen, monitor_refresh_hz};
use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::time::{Duration, Instant};

/// Queued user commands emitted by the Dynamic Island.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IslandCommand {
    Prev,
    TogglePlayPause,
    Next,
    ToggleLike,
    OpenMain,
    OpenUpdate,
    RetryLike,
}

/// Visual icon category for Dynamic Island notifications.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum IslandNotifKind {
    /// Track-scoped notification (keeps album cover art in the left slot, e.g. Like / Unlike).
    #[default]
    Track,
    /// Successful action (emerald badge with crisp checkmark).
    Success,
    /// Error / failure (coral badge with exclamation mark).
    Error,
    /// File save / export (blue-accent badge with download tray icon).
    Save,
    /// Neutral informational toast (frosted badge with crisp `i` icon).
    Info,
}

/// Non-overlapping 2-phase crossfade weights `(cover_alpha, badge_alpha)` for `t` in `0.0..=1.0`.
/// At no point are cover art and notification icon drawn simultaneously, preventing bleed-through.
#[inline]
#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
fn notif_icon_phases(t: f32) -> (f32, f32) {
    let t = t.clamp(0.0, 1.0);
    if t <= 0.46 {
        let p = 1.0 - t / 0.46;
        (p * p, 0.0)
    } else if t >= 0.54 {
        let p = (t - 0.54) / 0.46;
        let inv = 1.0 - p;
        (0.0, 1.0 - inv * inv)
    } else {
        (0.0, 0.0)
    }
}

#[derive(Clone, Default)]
pub struct IslandState {
    pub enabled: bool,
    pub hide_in_fullscreen: bool,
    pub is_light: bool,
    pub is_playing: bool,
    pub is_loading: bool,
    pub is_liked: bool,
    pub track_id: u64,
    pub title: String,
    pub artist: String,
    pub position_secs: f64,
    pub duration_secs: f64,
    pub accent_rgb: [u8; 3],
    pub notif_seq: u64,
    pub notif_title: String,
    pub notif_sub: String,
    pub notif_is_error: bool,
    pub notif_kind: IslandNotifKind,
    pub notif_can_retry_like: bool,
    pub notif_is_update: bool,
    pub pending_open_main: bool,
    pub pending_toggle_like: bool,
    pub pending_retry_like: bool,
    /// FIFO command queue so rapid clicks are never overwritten between UI frames.
    pub pending_commands: VecDeque<IslandCommand>,
    pub cover_rgba: Option<(u32, u32, Arc<Vec<u8>>)>,
    /// When `true` and `lyric_line` is non-empty (and no notification/popup overrides the pill),
    /// the active synced lyric line is shown with a smooth ~250 ms crossfade.
    pub show_lyrics: bool,
    /// Current synced lyric line text (UTF-8, single line).
    pub lyric_line: String,
}

impl IslandState {
    /// Enqueues a command in FIFO order and updates legacy boolean flags for compatibility.
    pub fn push_command(&mut self, cmd: IslandCommand) {
        self.pending_commands.push_back(cmd);
        match cmd {
            IslandCommand::OpenMain | IslandCommand::OpenUpdate => self.pending_open_main = true,
            IslandCommand::ToggleLike => self.pending_toggle_like = true,
            IslandCommand::RetryLike => self.pending_retry_like = true,
            IslandCommand::Prev | IslandCommand::TogglePlayPause | IslandCommand::Next => {}
        }
    }

    /// Drains all queued commands in FIFO order and clears legacy boolean flags.
    pub fn drain_commands(&mut self) -> Vec<IslandCommand> {
        self.pending_open_main = false;
        self.pending_toggle_like = false;
        self.pending_retry_like = false;
        self.pending_commands.drain(..).collect()
    }
}

/// Pure geometric snapshot & hit-testing helpers (shared by Win32 `wnd_proc` and unit tests).
#[derive(Debug, Clone, Copy)]
#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
struct IslandGeom {
    win_x: i32,
    win_y: i32,
    scale: f32,
    visible: bool,
    // All pill coordinates in logical px relative to window origin
    pill_x: f32,
    pill_y: f32,
    pill_w: f32,
    pill_h: f32,
    pill_r: f32,
    expanded: bool,
    notif_active: bool,
    notif_only: bool,
    notif_retry_like: bool,
    duration_secs: f64,
}

#[derive(Debug, Clone, Copy)]
#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
struct ExpandedLayout {
    prog_x: f32,
    prog_w: f32,
    prog_cy: f32,
    btn_cy: f32,
    btn_xs: [f32; 5], // Heart, Prev, Play/Pause, Next, Open
}

impl ExpandedLayout {
    /// Anchors progress bar and button row relative to `pill_h` so controls stay strictly
    /// inside the opaque layered pill body even during hover-expand interpolation.
    #[inline]
    #[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
    fn for_size(pill_w: f32, pill_h: f32) -> Self {
        let cx = pill_w * 0.5;
        let prog_x = 54.0;
        let prog_w = (pill_w - 108.0).max(60.0);
        Self {
            prog_x,
            prog_w,
            prog_cy: pill_h - 58.0, // 72.0 at EXPANDED_H = 130.0
            btn_cy: pill_h - 31.0,  // 99.0 at EXPANDED_H = 130.0
            btn_xs: [34.0, cx - 44.0, cx, cx + 44.0, pill_w - 34.0],
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
enum IslandHit {
    Like,
    Prev,
    PlayPause,
    Next,
    OpenMain,
    RetryLike,
    DismissNotif,
    Seek(f64),
}

impl IslandHit {
    #[inline]
    #[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
    fn button_index(self) -> Option<usize> {
        match self {
            Self::Like => Some(0),
            Self::Prev => Some(1),
            Self::PlayPause => Some(2),
            Self::Next => Some(3),
            Self::OpenMain => Some(4),
            Self::RetryLike | Self::DismissNotif | Self::Seek(_) => None,
        }
    }
}

#[inline]
#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
fn get_x_lparam(lparam: isize) -> i32 {
    (lparam as usize & 0xFFFF) as u16 as i16 as i32
}

#[inline]
#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
fn get_y_lparam(lparam: isize) -> i32 {
    ((lparam as usize >> 16) & 0xFFFF) as u16 as i16 as i32
}

#[inline]
#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
fn sd_rounded_box(px: f32, py: f32, w: f32, h: f32, r: f32) -> f32 {
    let r = r.min(h * 0.5).min(w * 0.5).max(0.0);
    let qx = (px - w * 0.5).abs() - (w * 0.5 - r);
    let qy = (py - h * 0.5).abs() - (h * 0.5 - r);
    let ox = qx.max(0.0);
    let oy = qy.max(0.0);
    (ox * ox + oy * oy).sqrt() + qx.max(qy).min(0.0) - r
}

#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
fn is_inside_pill_geom(g: &IslandGeom, screen_x: i32, screen_y: i32, pad: f32) -> bool {
    if !g.visible || g.scale <= 0.0 {
        return false;
    }
    let lx = (screen_x - g.win_x) as f32 / g.scale - g.pill_x;
    let ly = (screen_y - g.win_y) as f32 / g.scale - g.pill_y;
    sd_rounded_box(lx, ly, g.pill_w, g.pill_h, g.pill_r) <= pad
}

#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
fn seek_fraction_at(lay: &ExpandedLayout, lx: f32) -> f64 {
    ((lx - lay.prog_x) / lay.prog_w.max(1.0)).clamp(0.0, 1.0) as f64
}

/// Hit-tests a pill-local logical point `(lx, ly)` against the current geometry.
/// Transport buttons partition their horizontal span with zero dead zones so clicks
/// between buttons never accidentally open the main window and hide the island.
#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
fn hit_test_island(g: &IslandGeom, lx: f32, ly: f32) -> Option<IslandHit> {
    if sd_rounded_box(lx, ly, g.pill_w, g.pill_h, g.pill_r) > 4.0 {
        return None;
    }
    if g.notif_active && !g.expanded {
        return Some(if g.notif_retry_like {
            IslandHit::RetryLike
        } else if !g.notif_only {
            IslandHit::OpenMain
        } else {
            IslandHit::DismissNotif
        });
    }
    if !g.expanded {
        return Some(IslandHit::OpenMain);
    }

    let lay = ExpandedLayout::for_size(g.pill_w, g.pill_h);
    // Progress bar band
    if lx >= lay.prog_x - 8.0
        && lx <= lay.prog_x + lay.prog_w + 8.0
        && (ly - lay.prog_cy).abs() <= 12.0
    {
        return if g.duration_secs > 0.1 {
            Some(IslandHit::Seek(seek_fraction_at(&lay, lx) * g.duration_secs))
        } else {
            None
        };
    }
    // Button row band (zero overlap with progress bar)
    if ly >= lay.prog_cy + 12.0 && ly <= g.pill_h + 4.0 {
        let mid_prev_play = (lay.btn_xs[1] + lay.btn_xs[2]) * 0.5;
        let mid_play_next = (lay.btn_xs[2] + lay.btn_xs[3]) * 0.5;
        if (lx - lay.btn_xs[0]).abs() <= 24.0 {
            return Some(IslandHit::Like);
        }
        if lx >= lay.btn_xs[1] - 26.0 && lx < mid_prev_play {
            return Some(IslandHit::Prev);
        }
        if lx >= mid_prev_play && lx < mid_play_next {
            return Some(IslandHit::PlayPause);
        }
        if lx >= mid_play_next && lx <= lay.btn_xs[3] + 26.0 {
            return Some(IslandHit::Next);
        }
        if (lx - lay.btn_xs[4]).abs() <= 26.0 {
            return Some(IslandHit::OpenMain);
        }
        // Empty margin inside button band: safe no-op rather than stealing focus.
        return None;
    }
    // Upper header strip opens the main window.
    if ly < lay.prog_cy - 12.0 {
        return Some(IslandHit::OpenMain);
    }
    None
}

/// Checks whether a mouse-up release at `(lx, ly)` still confirms `pressed`.
/// Uses a forgiving margin around the latched button so hover/expand animation
/// shifts or slight cursor jitter during rapid clicks never drop a click.
#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
fn hit_matches_release(g: &IslandGeom, pressed: IslandHit, lx: f32, ly: f32) -> bool {
    match pressed {
        IslandHit::Seek(_) => true,
        IslandHit::Like
        | IslandHit::Prev
        | IslandHit::PlayPause
        | IslandHit::Next => {
            if !g.expanded {
                return false;
            }
            let lay = ExpandedLayout::for_size(g.pill_w, g.pill_h);
            let idx = pressed.button_index().unwrap_or(2);
            (lx - lay.btn_xs[idx]).abs() <= 28.0 && (ly - lay.btn_cy).abs() <= 28.0
        }
        IslandHit::OpenMain | IslandHit::RetryLike | IslandHit::DismissNotif => {
            sd_rounded_box(lx, ly, g.pill_w, g.pill_h, g.pill_r) <= 14.0
        }
    }
}

pub type SharedIslandState = Arc<Mutex<IslandState>>;

/// Optional background callback invoked by the island thread (outside all locks) whenever a
/// track needs artwork loaded in the background. Implementations should decode/fetch the cover,
/// write `st.cover_rgba` only if `st.track_id == track_id`, and call [`wake_island_thread`].
pub type IslandCoverCallback = Arc<dyn Fn(u64, String, SharedIslandState) + Send + Sync + 'static>;

/// Optional background callback invoked by the island thread (outside all locks) to refresh
/// non-audio metadata (e.g. synced lyric line, like state, accent) when the main window is hidden
/// or minimized. Arguments: `(track_id, position_secs, is_playing, &state)`.
pub type IslandSyncCallback =
    Arc<dyn Fn(u64, f64, bool, &SharedIslandState) + Send + Sync + 'static>;

static THREAD_STARTED: AtomicBool = AtomicBool::new(false);
static MAIN_HWND: AtomicIsize = AtomicIsize::new(0);
static COVER_CALLBACK: Mutex<Option<IslandCoverCallback>> = Mutex::new(None);
static SYNC_CALLBACK: Mutex<Option<IslandSyncCallback>> = Mutex::new(None);

/// Registers the native Win32 handle of the main Nimbus window so clicking `↗` on the Dynamic
/// Island immediately restores and focuses Nimbus even if minimized or hidden to tray.
pub fn set_island_main_hwnd(hwnd: isize) {
    if hwnd != 0 {
        MAIN_HWND.store(hwnd, Ordering::Release);
    }
}

/// Registers an optional background cover loader hook used by the island thread when a track
/// changes while the main window is minimized, hidden, or occluded.
pub fn set_island_cover_callback(cb: IslandCoverCallback) {
    *COVER_CALLBACK.lock() = Some(cb);
    wake_island_thread();
}

/// Registers an optional background sync hook used by the island thread to pull non-audio
/// metadata (such as active lyric line or like status) even when the main window is not rendering.
pub fn set_island_sync_callback(cb: IslandSyncCallback) {
    *SYNC_CALLBACK.lock() = Some(cb);
    wake_island_thread();
}

#[cfg(target_os = "linux")]
pub(crate) fn clone_island_cover_callback() -> Option<IslandCoverCallback> {
    COVER_CALLBACK.lock().clone()
}

#[cfg(target_os = "linux")]
pub(crate) fn clone_island_sync_callback() -> Option<IslandSyncCallback> {
    SYNC_CALLBACK.lock().clone()
}

#[cfg(target_os = "linux")]
static LINUX_WAKE_NOTIFY: std::sync::OnceLock<Arc<tokio::sync::Notify>> =
    std::sync::OnceLock::new();

#[cfg(target_os = "linux")]
pub(crate) fn linux_wake_notify() -> Arc<tokio::sync::Notify> {
    LINUX_WAKE_NOTIFY
        .get_or_init(|| Arc::new(tokio::sync::Notify::new()))
        .clone()
}

#[cfg(target_os = "windows")]
mod wake {
    use std::sync::OnceLock;
    use std::sync::atomic::{AtomicBool, Ordering};
    use windows_sys::Win32::Foundation::HANDLE;
    use windows_sys::Win32::System::Threading::{CreateEventW, SetEvent};

    struct WakeHandle(HANDLE);
    // SAFETY: Anonymous Win32 Event handles are kernel objects safe to signal from any thread.
    unsafe impl Send for WakeHandle {}
    unsafe impl Sync for WakeHandle {}

    static WAKE_HANDLE: OnceLock<WakeHandle> = OnceLock::new();
    static WAKE_PENDING: AtomicBool = AtomicBool::new(false);

    pub fn handle() -> HANDLE {
        let h = WAKE_HANDLE.get_or_init(|| {
            // SAFETY: Creates an anonymous auto-reset, initially non-signaled Win32 event.
            let ev = unsafe { CreateEventW(std::ptr::null(), 0, 0, std::ptr::null()) };
            WakeHandle(ev)
        });
        h.0
    }

    pub fn signal() {
        WAKE_PENDING.store(true, Ordering::Release);
        if let Some(h) = WAKE_HANDLE.get()
            && !h.0.is_null()
        {
            // SAFETY: Event handle remains valid for the lifetime of the process (never closed).
            unsafe {
                let _ = SetEvent(h.0);
            }
        }
    }

    pub fn take_pending() -> bool {
        WAKE_PENDING.swap(false, Ordering::AcqRel)
    }
}

/// Wakes the Dynamic Island thread immediately (<0.1 ms) so hub/app events (toggle, play/pause,
/// cover ready, lyrics loaded, toast notification, theme change) render without waiting for the
/// idle sleep interval.
pub fn wake_island_thread() {
    #[cfg(target_os = "windows")]
    wake::signal();
    #[cfg(target_os = "linux")]
    if let Some(n) = LINUX_WAKE_NOTIFY.get() {
        n.notify_one();
    }
}

/// Pure live audio sample extracted from `AudioEngine::snapshot()` on every island tick.
#[derive(Debug, Clone, Default)]
#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
struct LiveAudioSample {
    is_playing: bool,
    position_secs: f64,
    duration_secs: f64,
    track_id: u64,
    title: String,
    artist: String,
    artwork_url: String,
}

impl LiveAudioSample {
    #[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
    fn from_snapshot(snap: &rc_audio::PlaybackSnapshot) -> Self {
        let cur = snap.current_track.as_ref();
        Self {
            is_playing: snap.state.is_active(),
            position_secs: snap.position_secs,
            duration_secs: snap.duration_secs,
            track_id: cur.map(|t| t.id).unwrap_or(0),
            title: cur.map(|t| t.title.clone()).unwrap_or_default(),
            artist: cur
                .map(|t| t.user.display_name().to_string())
                .unwrap_or_default(),
            artwork_url: cur.and_then(|t| t.small_artwork_url()).unwrap_or_default(),
        }
    }
}

/// Overlays fresh `AudioEngine` playback state onto a cloned `IslandState` snapshot.
/// Returns `true` when `track_id` changed relative to the snapshot (stale cover/lyric guard).
#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
fn overlay_live_audio(
    st: &mut IslandState,
    live: &LiveAudioSample,
    had_live_track: &mut bool,
) -> bool {
    if live.track_id != 0 {
        *had_live_track = true;
        let track_changed = st.track_id != live.track_id;
        st.is_playing = live.is_playing;
        st.position_secs = live.position_secs;
        st.duration_secs = live.duration_secs;
        if track_changed {
            st.track_id = live.track_id;
            st.cover_rgba = None;
            st.lyric_line.clear();
        }
        if !live.title.is_empty() {
            st.title = live.title.clone();
        }
        if !live.artist.is_empty() {
            st.artist = live.artist.clone();
        }
        track_changed
    } else if *had_live_track {
        let track_changed = st.track_id != 0;
        st.is_playing = live.is_playing;
        st.position_secs = 0.0;
        st.duration_secs = 0.0;
        st.track_id = 0;
        st.cover_rgba = None;
        st.title.clear();
        st.artist.clear();
        st.lyric_line.clear();
        track_changed
    } else {
        false
    }
}

/// Smooth ~250 ms cubic ease-out crossfade state machine for synced lyric lines and titles.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
struct LyricCrossfade {
    current: String,
    previous: String,
    progress: f32,
}

impl LyricCrossfade {
    const DURATION_SECS: f32 = 0.25;

    #[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
    fn new() -> Self {
        Self {
            current: String::new(),
            previous: String::new(),
            progress: 1.0,
        }
    }

    /// Updates the displayed target text. Starts a crossfade only when the text actually changes.
    #[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
    fn set_target(&mut self, next: &str) -> bool {
        let trimmed = next.trim();
        if self.current == trimmed {
            return false;
        }
        self.previous = if self.progress < 0.35 && !self.previous.is_empty() {
            std::mem::take(&mut self.previous)
        } else {
            std::mem::take(&mut self.current)
        };
        self.current.push_str(trimmed);
        self.progress = if self.previous.is_empty() && self.current.is_empty() {
            1.0
        } else {
            0.0
        };
        true
    }

    /// Snaps immediately to `next` with no fade (used when presenting from fully hidden).
    #[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
    fn snap_to(&mut self, next: &str) {
        let trimmed = next.trim();
        self.previous.clear();
        self.current.clear();
        self.current.push_str(trimmed);
        self.progress = 1.0;
    }

    /// Advances the fade by `dt` seconds. Returns `true` while still animating.
    #[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
    fn tick(&mut self, dt: f32) -> bool {
        if self.progress >= 1.0 {
            self.previous.clear();
            return false;
        }
        self.progress = (self.progress + dt.max(0.0) / Self::DURATION_SECS).min(1.0);
        if self.progress >= 1.0 {
            self.previous.clear();
            false
        } else {
            true
        }
    }

    /// Cubic ease-out progress in `0.0..=1.0`.
    #[inline]
    #[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
    fn eased(&self) -> f32 {
        let inv = 1.0 - self.progress.clamp(0.0, 1.0);
        1.0 - inv * inv * inv
    }

    /// Returns `(outgoing_text, outgoing_alpha, incoming_text, incoming_alpha)`.
    #[inline]
    #[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
    fn layers(&self) -> (&str, f32, &str, f32) {
        let e = self.eased();
        let out_a = if self.previous.is_empty() {
            0.0
        } else {
            (1.0 - e).clamp(0.0, 1.0)
        };
        let in_a = if self.current.is_empty() {
            0.0
        } else {
            e.clamp(0.0, 1.0)
        };
        (&self.previous, out_a, &self.current, in_a)
    }

    #[cfg(test)]
    #[inline]
    fn is_animating(&self) -> bool {
        self.progress < 1.0
    }
}

pub fn ensure_island_thread(state: SharedIslandState, audio: Arc<AudioEngine>) {
    if THREAD_STARTED.swap(true, Ordering::SeqCst) {
        return;
    }
    #[cfg(target_os = "windows")]
    let _ = std::thread::Builder::new()
        .name("nimbus-island".into())
        .spawn(move || win32_island_loop(state, audio));
    #[cfg(not(target_os = "windows"))]
    let _ = (state, audio);
}

#[cfg(target_os = "windows")]
mod win_impl {
    use super::*;
    use crate::assets::{GOLOS_BOLD, GOLOS_MEDIUM, GOLOS_REGULAR, GOLOS_SEMIBOLD};
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::{
        COLORREF, CloseHandle, HANDLE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM,
    };
    use windows_sys::Win32::Graphics::Gdi::{
        AC_SRC_ALPHA, AC_SRC_OVER, AddFontMemResourceEx, BI_RGB, BITMAPINFO, BITMAPINFOHEADER,
        BLENDFUNCTION, CLEARTYPE_NATURAL_QUALITY, CreateCompatibleDC, CreateDIBSection,
        CreateFontW, DIB_RGB_COLORS, DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX, DT_RIGHT,
        DT_SINGLELINE, DT_VCENTER, DeleteDC, DeleteObject, DrawTextW, FW_MEDIUM, FW_REGULAR,
        FW_SEMIBOLD, GetDC, GetDeviceCaps, HDC, HFONT, HGDIOBJ, LOGPIXELSX, ReleaseDC,
        RemoveFontMemResourceEx, SelectObject, SetBkColor, SetBkMode, SetTextColor, TRANSPARENT,
    };
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::System::Threading::{
        CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, CreateWaitableTimerExW, SetWaitableTimer,
    };
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DispatchMessageW, GetCursorPos, GetSystemMetrics,
        HWND_TOPMOST, IDC_ARROW, IDC_HAND, LoadCursorW, MSG, MsgWaitForMultipleObjects,
        PM_REMOVE, PeekMessageW, QS_ALLINPUT, RegisterClassW, SM_CXSCREEN, SW_HIDE,
        SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SetCursor, SetWindowPos,
        ShowWindow, TranslateMessage, ULW_ALPHA, UpdateLayeredWindow, WM_CAPTURECHANGED,
        WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_NCHITTEST, WM_SETCURSOR,
        WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
    };

    const MA_NOACTIVATE: isize = 3;
    const HTCLIENT: isize = 1;
    const HTTRANSPARENT: isize = -1;
    const WAIT_OBJECT_0: u32 = 0;
    const TIMER_ALL_ACCESS: u32 = 0x1F0003;
    const ERROR_CORAL_RGB: [u8; 3] = [239, 68, 88];
    const ERROR_CORAL_F: [f32; 3] = [239.0, 68.0, 88.0];
    const SUCCESS_GREEN_RGB: [u8; 3] = [34, 197, 94];
    const SUCCESS_GREEN_F: [f32; 3] = [34.0, 197.0, 94.0];
    const SAVE_BLUE_RGB: [u8; 3] = [79, 134, 247];
    const SAVE_BLUE_F: [f32; 3] = [79.0, 134.0, 247.0];

    // Logical layout dimensions (multiplied by DPI scale for physical pixel crispness)
    const COMPACT_W: f32 = 232.0;
    const COMPACT_LYRIC_W: f32 = 328.0;
    const COMPACT_H: f32 = 40.0;
    const COMPACT_R: f32 = 20.0;

    const POPUP_W: f32 = 344.0;
    const POPUP_H: f32 = 62.0;
    const POPUP_R: f32 = 24.0;

    const EXPANDED_W: f32 = 364.0;
    const EXPANDED_H: f32 = 130.0;
    const EXPANDED_R: f32 = 28.0;

    // Transparent shadow margin >= ~3.8 * sigma + abs(offset) on all 4 sides so Gaussian shadow
    // alpha strictly reaches 0 well before the layered-window bitmap edge (zero clipped box halo).
    const SCREEN_TOP_LOG: f32 = 8.0; // Capsule stays 8 logical px below top screen edge
    const PAD_X: f32 = 34.0;
    const PILL_TOP: f32 = 28.0;
    const PAD_BOT: f32 = 38.0;

    const CANVAS_W_LOG: f32 = EXPANDED_W + PAD_X * 2.0; // 432
    const CANVAS_H_LOG: f32 = PILL_TOP + EXPANDED_H + PAD_BOT; // 196

    static INPUT_DIRTY: AtomicBool = AtomicBool::new(false);
    static PRESSED_HIT: parking_lot::Mutex<Option<IslandHit>> = parking_lot::Mutex::new(None);
    static PENDING_ACTIONS: parking_lot::Mutex<VecDeque<IslandHit>> =
        parking_lot::Mutex::new(VecDeque::new());
    static CUR_GEOM: parking_lot::Mutex<IslandGeom> = parking_lot::Mutex::new(IslandGeom {
        win_x: 0,
        win_y: 0,
        scale: 1.0,
        visible: false,
        pill_x: PAD_X,
        pill_y: PILL_TOP,
        pill_w: COMPACT_W,
        pill_h: COMPACT_H,
        pill_r: COMPACT_R,
        expanded: false,
        notif_active: false,
        notif_only: false,
        notif_retry_like: false,
        duration_secs: 0.0,
    });

    fn to_wide(s: &str) -> Vec<u16> {
        OsStr::new(s).encode_wide().chain(Some(0)).collect()
    }

    #[inline]
    fn lerp(a: f32, b: f32, t: f32) -> f32 {
        a + (b - a) * t
    }

    #[inline]
    fn lerp_rgb(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
        [lerp(a[0], b[0], t), lerp(a[1], b[1], t), lerp(a[2], b[2], t)]
    }

    #[inline]
    fn rgb_u8(c: [f32; 3]) -> [u8; 3] {
        [
            c[0].round().clamp(0.0, 255.0) as u8,
            c[1].round().clamp(0.0, 255.0) as u8,
            c[2].round().clamp(0.0, 255.0) as u8,
        ]
    }

    #[inline]
    fn fmt_time(secs: f64) -> String {
        let s = secs.max(0.0).floor() as u64;
        let m = s / 60;
        let rem = s % 60;
        if m >= 60 {
            format!("{}:{:02}:{:02}", m / 60, m % 60, rem)
        } else {
            format!("{m}:{rem:02}")
        }
    }

    #[inline]
    fn client_to_pill(g: &IslandGeom, lparam: LPARAM) -> (f32, f32) {
        let cx = get_x_lparam(lparam) as f32;
        let cy = get_y_lparam(lparam) as f32;
        (cx / g.scale.max(0.5) - g.pill_x, cy / g.scale.max(0.5) - g.pill_y)
    }

    unsafe extern "system" fn wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        match msg {
            // Returning MA_NOACTIVATE delivers mouse clicks on the very first click
            // without ever stealing foreground focus from Desktop or other apps.
            WM_MOUSEACTIVATE => MA_NOACTIVATE,
            WM_NCHITTEST => {
                let sx = get_x_lparam(lparam);
                let sy = get_y_lparam(lparam);
                let g = *CUR_GEOM.lock();
                if is_inside_pill_geom(&g, sx, sy, 4.0) {
                    HTCLIENT
                } else {
                    HTTRANSPARENT
                }
            }
            WM_SETCURSOR => {
                let hit_code = (lparam as usize & 0xFFFF) as u16;
                if hit_code == HTCLIENT as u16 {
                    let g = *CUR_GEOM.lock();
                    // SAFETY: GetCursorPos writes to a valid stack POINT.
                    let mut pt: POINT = unsafe { std::mem::zeroed() };
                    let over_interactive = unsafe { GetCursorPos(&mut pt) != 0 } && {
                        let lx = (pt.x - g.win_x) as f32 / g.scale.max(0.5) - g.pill_x;
                        let ly = (pt.y - g.win_y) as f32 / g.scale.max(0.5) - g.pill_y;
                        hit_test_island(&g, lx, ly).is_some()
                    };
                    let cursor_id = if over_interactive {
                        IDC_HAND
                    } else {
                        IDC_ARROW
                    };
                    // SAFETY: LoadCursorW with NULL hInstance loads standard system cursor.
                    unsafe {
                        let cur = LoadCursorW(std::ptr::null_mut(), cursor_id);
                        if !cur.is_null() {
                            SetCursor(cur);
                        }
                    }
                    return 1;
                }
                // SAFETY: Forwarding unhandled WM_SETCURSOR to DefWindowProcW is standard.
                unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
            }
            WM_LBUTTONDOWN => {
                let g = *CUR_GEOM.lock();
                let (lx, ly) = client_to_pill(&g, lparam);
                if let Some(hit) = hit_test_island(&g, lx, ly) {
                    *PRESSED_HIT.lock() = Some(hit);
                    // SAFETY: `hwnd` is the live island window owned by this thread.
                    unsafe {
                        SetCapture(hwnd);
                    }
                    // Progress bar seeks immediately on press and scrubs during drag.
                    if let IslandHit::Seek(secs) = hit {
                        PENDING_ACTIONS.lock().push_back(IslandHit::Seek(secs));
                    }
                    INPUT_DIRTY.store(true, Ordering::Release);
                } else {
                    *PRESSED_HIT.lock() = None;
                }
                0
            }
            WM_MOUSEMOVE => {
                let pressed = *PRESSED_HIT.lock();
                if matches!(pressed, Some(IslandHit::Seek(_))) {
                    let g = *CUR_GEOM.lock();
                    if g.expanded && g.duration_secs > 0.1 {
                        let (lx, _) = client_to_pill(&g, lparam);
                        let lay = ExpandedLayout::for_size(g.pill_w, g.pill_h);
                        let secs = seek_fraction_at(&lay, lx) * g.duration_secs;
                        PENDING_ACTIONS.lock().push_back(IslandHit::Seek(secs));
                        INPUT_DIRTY.store(true, Ordering::Release);
                    }
                }
                0
            }
            WM_LBUTTONUP => {
                let pressed = PRESSED_HIT.lock().take();
                // SAFETY: ReleaseCapture is safe on the thread holding or without capture.
                unsafe {
                    ReleaseCapture();
                }
                let g = *CUR_GEOM.lock();
                let (lx, ly) = client_to_pill(&g, lparam);
                if let Some(p) = pressed {
                    if !matches!(p, IslandHit::Seek(_)) && hit_matches_release(&g, p, lx, ly) {
                        PENDING_ACTIONS.lock().push_back(p);
                    }
                } else if let Some(hit) = hit_test_island(&g, lx, ly) {
                    // Fallback if a click arrived without a preceding WM_LBUTTONDOWN.
                    PENDING_ACTIONS.lock().push_back(hit);
                }
                INPUT_DIRTY.store(true, Ordering::Release);
                0
            }
            WM_CAPTURECHANGED => {
                *PRESSED_HIT.lock() = None;
                INPUT_DIRTY.store(true, Ordering::Release);
                0
            }
            // SAFETY: Forwarding all other messages to DefWindowProcW with exact args.
            _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
        }
    }

    #[inline]
    fn sd_segment(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32) -> f32 {
        let pax = px - ax;
        let pay = py - ay;
        let bax = bx - ax;
        let bay = by - ay;
        let denom = (bax * bax + bay * bay).max(1e-6);
        let h = ((pax * bax + pay * bay) / denom).clamp(0.0, 1.0);
        let dx = pax - bax * h;
        let dy = pay - bay * h;
        (dx * dx + dy * dy).sqrt()
    }

    #[inline]
    fn dot2(x: f32, y: f32) -> f32 {
        x * x + y * y
    }

    /// Exact Euclidean signed distance to a smooth upright heart (Inigo Quilez), normalized so width ≈ 2.0.
    #[inline]
    fn sd_heart(mut x: f32, mut y: f32) -> f32 {
        x = x.abs();
        // Exact vertical centering: bottom tip = 0.0, top lobe peak = 0.75 + sqrt(2)/4 ≈ 1.104
        y += 0.55;
        if y + x > 1.0 {
            return dot2(x - 0.25, y - 0.75).sqrt() - std::f32::consts::FRAC_1_SQRT_2 * 0.5;
        }
        let m = 0.5 * (x + y).max(0.0);
        dot2(x, y - 1.0).min(dot2(x - m, y - m)).sqrt() * (x - y).signum()
    }

    /// Exact signed distance to a triangle with vertices (ax,ay), (bx,by), (cx,cy).
    #[inline]
    #[allow(clippy::too_many_arguments)]
    fn sd_triangle(px: f32, py: f32, ax: f32, ay: f32, bx: f32, by: f32, cx: f32, cy: f32) -> f32 {
        let e0x = bx - ax;
        let e0y = by - ay;
        let e1x = cx - bx;
        let e1y = cy - by;
        let e2x = ax - cx;
        let e2y = ay - cy;

        let v0x = px - ax;
        let v0y = py - ay;
        let v1x = px - bx;
        let v1y = py - by;
        let v2x = px - cx;
        let v2y = py - cy;

        let t0 = ((v0x * e0x + v0y * e0y) / dot2(e0x, e0y).max(1e-6)).clamp(0.0, 1.0);
        let t1 = ((v1x * e1x + v1y * e1y) / dot2(e1x, e1y).max(1e-6)).clamp(0.0, 1.0);
        let t2 = ((v2x * e2x + v2y * e2y) / dot2(e2x, e2y).max(1e-6)).clamp(0.0, 1.0);

        let pq0x = v0x - e0x * t0;
        let pq0y = v0y - e0y * t0;
        let pq1x = v1x - e1x * t1;
        let pq1y = v1y - e1y * t1;
        let pq2x = v2x - e2x * t2;
        let pq2y = v2y - e2y * t2;

        let s = (e0x * e2y - e0y * e2x).signum();
        let d0 = dot2(pq0x, pq0y);
        let s0 = s * (v0x * e0y - v0y * e0x);
        let d1 = dot2(pq1x, pq1y);
        let s1 = s * (v1x * e1y - v1y * e1x);
        let d2 = dot2(pq2x, pq2y);
        let s2 = s * (v2x * e2y - v2y * e2x);

        let min_d = d0.min(d1).min(d2);
        let min_s = s0.min(s1).min(s2);
        -min_d.sqrt() * min_s.signum()
    }



    /// Premultiplied BGRA source-over blend (required for `UpdateLayeredWindow` + `AC_SRC_ALPHA`).
    #[inline]
    fn blend_px(dst: &mut [u8], sr: u8, sg: u8, sb: u8, sa: f32) {
        if sa <= 0.002 {
            return;
        }
        let inv = 1.0 - sa;
        dst[0] = (sb as f32 * sa + dst[0] as f32 * inv).round().clamp(0.0, 255.0) as u8;
        dst[1] = (sg as f32 * sa + dst[1] as f32 * inv).round().clamp(0.0, 255.0) as u8;
        dst[2] = (sr as f32 * sa + dst[2] as f32 * inv).round().clamp(0.0, 255.0) as u8;
        dst[3] = (255.0 * sa + dst[3] as f32 * inv).round().clamp(0.0, 255.0) as u8;
    }

    #[allow(clippy::too_many_arguments)]
    fn fill_rounded_rect_gradient_h(
        buf: &mut [u8],
        stride: usize,
        x0: f32,
        y0: f32,
        w: f32,
        h: f32,
        r: f32,
        rgb_left: [u8; 3],
        rgb_right: [u8; 3],
        alpha: f32,
    ) {
        if alpha <= 0.002 || w <= 0.0 || h <= 0.0 {
            return;
        }
        let max_y = buf.len() / (stride * 4);
        let ix0 = (x0 - 1.0).floor().max(0.0) as usize;
        let iy0 = (y0 - 1.0).floor().max(0.0) as usize;
        let ix1 = (x0 + w + 1.0).ceil().min(stride as f32) as usize;
        let iy1 = (y0 + h + 1.0).ceil().min(max_y as f32) as usize;
        let inv_w = 1.0 / w.max(1.0);
        for y in iy0..iy1 {
            let py = y as f32 + 0.5 - y0;
            for x in ix0..ix1 {
                let lx = x as f32 + 0.5 - x0;
                let d = sd_rounded_box(lx, py, w, h, r);
                let cov = (0.5 - d).clamp(0.0, 1.0) * alpha;
                if cov > 0.002 {
                    let t = (lx * inv_w).clamp(0.0, 1.0);
                    let rr = (rgb_left[0] as f32 + (rgb_right[0] as f32 - rgb_left[0] as f32) * t)
                        .round()
                        .clamp(0.0, 255.0) as u8;
                    let gg = (rgb_left[1] as f32 + (rgb_right[1] as f32 - rgb_left[1] as f32) * t)
                        .round()
                        .clamp(0.0, 255.0) as u8;
                    let bb = (rgb_left[2] as f32 + (rgb_right[2] as f32 - rgb_left[2] as f32) * t)
                        .round()
                        .clamp(0.0, 255.0) as u8;
                    let i = (y * stride + x) * 4;
                    blend_px(&mut buf[i..i + 4], rr, gg, bb, cov);
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn fill_rounded_rect(
        buf: &mut [u8],
        stride: usize,
        x0: f32,
        y0: f32,
        w: f32,
        h: f32,
        r: f32,
        rgb: [u8; 3],
        alpha: f32,
    ) {
        if alpha <= 0.002 || w <= 0.0 || h <= 0.0 {
            return;
        }
        let max_y = buf.len() / (stride * 4);
        let ix0 = (x0 - 1.0).floor().max(0.0) as usize;
        let iy0 = (y0 - 1.0).floor().max(0.0) as usize;
        let ix1 = (x0 + w + 1.0).ceil().min(stride as f32) as usize;
        let iy1 = (y0 + h + 1.0).ceil().min(max_y as f32) as usize;
        for y in iy0..iy1 {
            let py = y as f32 + 0.5 - y0;
            for x in ix0..ix1 {
                let d = sd_rounded_box(x as f32 + 0.5 - x0, py, w, h, r);
                let cov = (0.5 - d).clamp(0.0, 1.0) * alpha;
                if cov > 0.002 {
                    let i = (y * stride + x) * 4;
                    blend_px(&mut buf[i..i + 4], rgb[0], rgb[1], rgb[2], cov);
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn stroke_rounded_rect(
        buf: &mut [u8],
        stride: usize,
        x0: f32,
        y0: f32,
        w: f32,
        h: f32,
        r: f32,
        thickness: f32,
        rgb: [u8; 3],
        alpha: f32,
    ) {
        if alpha <= 0.002 || w <= 0.0 || h <= 0.0 {
            return;
        }
        let max_y = buf.len() / (stride * 4);
        let half = thickness * 0.5;
        let ix0 = (x0 - 1.5).floor().max(0.0) as usize;
        let iy0 = (y0 - 1.5).floor().max(0.0) as usize;
        let ix1 = (x0 + w + 1.5).ceil().min(stride as f32) as usize;
        let iy1 = (y0 + h + 1.5).ceil().min(max_y as f32) as usize;
        for y in iy0..iy1 {
            let py = y as f32 + 0.5 - y0;
            for x in ix0..ix1 {
                let d = sd_rounded_box(x as f32 + 0.5 - x0, py, w, h, r);
                let ring = (d + half).abs() - half;
                let cov = (0.5 - ring).clamp(0.0, 1.0) * alpha;
                if cov > 0.002 {
                    let i = (y * stride + x) * 4;
                    blend_px(&mut buf[i..i + 4], rgb[0], rgb[1], rgb[2], cov);
                }
            }
        }
    }

    /// Renders the complete floating island surface:
    /// soft multi-layer drop shadow + translucent glass body + vertical top sheen +
    /// subtle radial cover-accent glow + directional 1px specular rim.
    #[allow(clippy::too_many_arguments)]
    fn draw_island_surface(
        buf: &mut [u8],
        stride: usize,
        x0: f32,
        y0: f32,
        w: f32,
        h: f32,
        r: f32,
        scale: f32,
        bg_rgb: [u8; 3],
        bg_alpha: f32,
        accent_rgb: [f32; 3],
        light_t: f32,
        glow_cx: f32,
        glow_cy: f32,
        glow_strength: f32,
        rim_boost: f32,
    ) {
        let max_y = buf.len() / (stride * 4);
        let pad_x = 32.0 * scale;
        let pad_top = 26.0 * scale;
        let pad_bot = 36.0 * scale;
        let ix0 = (x0 - pad_x).floor().max(0.0) as usize;
        let iy0 = (y0 - pad_top).floor().max(0.0) as usize;
        let ix1 = (x0 + w + pad_x).ceil().min(stride as f32) as usize;
        let iy1 = (y0 + h + pad_bot).ceil().min(max_y as f32) as usize;

        let inv_h = 1.0 / h.max(1.0);
        let glow_rad = (w * 0.68).max(80.0 * scale);
        let inv_glow_r2 = 1.0 / (glow_rad * glow_rad);
        let sh_amb_off = 5.5 * scale;
        let sh_amb_sig = 8.5 * scale;
        let inv_amb_sig2 = 1.0 / (2.0 * sh_amb_sig * sh_amb_sig);
        let sh_cnt_off = 1.6 * scale;
        let sh_cnt_sig = 2.6 * scale;
        let inv_cnt_sig2 = 1.0 / (2.0 * sh_cnt_sig * sh_cnt_sig);
        let sh_rgb = lerp_rgb([0.0, 0.0, 0.0], [15.0, 23.0, 42.0], light_t);
        let sh_amb_a = lerp(0.42, 0.17, light_t);
        let sh_cnt_a = lerp(0.32, 0.11, light_t);
        let edge_fade_px = (3.0 * scale).max(2.0);

        let rim_w = 1.05 * scale.max(0.9);
        let acc_u = rgb_u8(accent_rgb);
        let sh_u = rgb_u8(sh_rgb);

        for y in iy0..iy1 {
            let py = y as f32 + 0.5 - y0;
            let ty = (py * inv_h).clamp(0.0, 1.0);
            let dy_g = py - glow_cy;
            let dy_g2 = dy_g * dy_g;

            for x in ix0..ix1 {
                let px = x as f32 + 0.5 - x0;
                let d = sd_rounded_box(px, py, w, h, r);
                let i = (y * stride + x) * 4;

                // Soft floating drop shadow (drawn strictly outside the pill interior)
                if d > -1.0 {
                    let d_amb = sd_rounded_box(px, py - sh_amb_off, w, h, r).max(0.0);
                    let d_cnt = sd_rounded_box(px, py - sh_cnt_off, w, h, r).max(0.0);
                    let a_amb = (-d_amb * d_amb * inv_amb_sig2).exp() * sh_amb_a;
                    let a_cnt = (-d_cnt * d_cnt * inv_cnt_sig2).exp() * sh_cnt_a;
                    // Smooth taper inside the final 3px before bitmap edge guarantees strict 0 alpha at border.
                    let edge_d = (x as f32)
                        .min((stride.saturating_sub(1).saturating_sub(x)) as f32)
                        .min(y as f32)
                        .min((max_y.saturating_sub(1).saturating_sub(y)) as f32);
                    let edge_mask = (edge_d / edge_fade_px).clamp(0.0, 1.0);
                    let sa = ((a_amb + a_cnt - a_amb * a_cnt) * edge_mask).clamp(0.0, 0.65);
                    if sa > 0.002 {
                        blend_px(&mut buf[i..i + 4], sh_u[0], sh_u[1], sh_u[2], sa);
                    }
                }

                // Pill body with smooth SDF coverage
                let cov = (0.5 - d).clamp(0.0, 1.0);
                if cov > 0.002 {
                    blend_px(&mut buf[i..i + 4], bg_rgb[0], bg_rgb[1], bg_rgb[2], cov * bg_alpha);

                    // Subtle top-down frosted sheen
                    let sheen = ((1.0 - ty) * (1.0 - ty)) * lerp(0.045, 0.24, light_t) * cov;
                    if sheen > 0.002 {
                        blend_px(&mut buf[i..i + 4], 255, 255, 255, sheen);
                    }

                    // Restrained radial ambient cover-accent tint
                    let dx_g = px - glow_cx;
                    let dist2 = (dx_g * dx_g + dy_g2) * inv_glow_r2;
                    if dist2 < 1.0 {
                        let f = 1.0 - dist2;
                        let ga = f * f * glow_strength * cov;
                        if ga > 0.002 {
                            blend_px(&mut buf[i..i + 4], acc_u[0], acc_u[1], acc_u[2], ga);
                        }
                    }

                    // Directional 1px specular glass rim (crisper at top, softer at bottom)
                    if d >= -rim_w - 0.5 && d <= 0.5 {
                        let center = d + rim_w * 0.5;
                        let rc = (0.5 - (center.abs() - rim_w * 0.5)).clamp(0.0, 1.0) * cov;
                        if rc > 0.002 {
                            let top_fac = 1.0 - ty;
                            let dark_rim_a = (0.07 + top_fac * 0.14 + rim_boost * 0.06) * rc * (1.0 - light_t);
                            let light_rim_a = (0.09 + (1.0 - top_fac) * 0.05 + rim_boost * 0.04) * rc * light_t;
                            if dark_rim_a > 0.002 {
                                blend_px(&mut buf[i..i + 4], 255, 255, 255, dark_rim_a);
                            }
                            if light_rim_a > 0.002 {
                                blend_px(&mut buf[i..i + 4], 15, 23, 42, light_rim_a);
                            }
                        }
                    }

                    // Inner top edge micro-highlight for light glass mode
                    if light_t > 0.1 && d >= -rim_w * 2.1 && d < -rim_w * 0.9 && ty < 0.45 {
                        let hc = (1.0 - ty / 0.45) * light_t * 0.35 * cov;
                        if hc > 0.004 {
                            blend_px(&mut buf[i..i + 4], 255, 255, 255, hc);
                        }
                    }
                }
            }
        }
    }

    fn fill_circle(
        buf: &mut [u8],
        stride: usize,
        cx: f32,
        cy: f32,
        r: f32,
        rgb: [u8; 3],
        alpha: f32,
    ) {
        if alpha <= 0.002 || r <= 0.0 {
            return;
        }
        let max_y = buf.len() / (stride * 4);
        let ix0 = (cx - r - 1.5).floor().max(0.0) as usize;
        let iy0 = (cy - r - 1.5).floor().max(0.0) as usize;
        let ix1 = (cx + r + 1.5).ceil().min(stride as f32) as usize;
        let iy1 = (cy + r + 1.5).ceil().min(max_y as f32) as usize;
        for y in iy0..iy1 {
            let dy = y as f32 + 0.5 - cy;
            for x in ix0..ix1 {
                let dx = x as f32 + 0.5 - cx;
                let d = (dx * dx + dy * dy).sqrt() - r;
                let cov = (0.5 - d).clamp(0.0, 1.0) * alpha;
                if cov > 0.002 {
                    let i = (y * stride + x) * 4;
                    blend_px(&mut buf[i..i + 4], rgb[0], rgb[1], rgb[2], cov);
                }
            }
        }
    }

    /// Bilinearly sampled rounded album cover with subtle specular inner border and contact shadow.
    #[allow(clippy::too_many_arguments)]
    fn draw_cover_art(
        buf: &mut [u8],
        stride: usize,
        dx: f32,
        dy: f32,
        size: f32,
        radius: f32,
        scale: f32,
        light_t: f32,
        cover: Option<&(u32, u32, Arc<Vec<u8>>)>,
        accent_rgb: [u8; 3],
        alpha: f32,
    ) {
        if alpha <= 0.004 {
            return;
        }
        // Subtle contact shadow under artwork
        fill_rounded_rect(
            buf,
            stride,
            dx,
            dy + 1.2 * scale,
            size,
            size,
            radius,
            if light_t > 0.5 { [15, 23, 42] } else { [0, 0, 0] },
            lerp(0.32, 0.14, light_t) * alpha,
        );

        let max_y = buf.len() / (stride * 4);
        let ix0 = (dx - 1.0).floor().max(0.0) as usize;
        let iy0 = (dy - 1.0).floor().max(0.0) as usize;
        let ix1 = (dx + size + 1.0).ceil().min(stride as f32) as usize;
        let iy1 = (dy + size + 1.0).ceil().min(max_y as f32) as usize;

        if let Some((cw, ch, rgba)) = cover
            && *cw > 0
            && *ch > 0
            && rgba.len() >= (*cw * *ch * 4) as usize
        {
            let cw_f = (*cw - 1) as f32;
            let ch_f = (*ch - 1) as f32;
            let cw_u = *cw as usize;
            let inv_sz = 1.0 / size.max(1.0);
            for y in iy0..iy1 {
                let ly = y as f32 + 0.5 - dy;
                let v = (ly * inv_sz * ch_f).clamp(0.0, ch_f);
                let y_lo = v.floor() as usize;
                let y_hi = (y_lo + 1).min(*ch as usize - 1);
                let fy = v - y_lo as f32;
                for x in ix0..ix1 {
                    let lx = x as f32 + 0.5 - dx;
                    let d = sd_rounded_box(lx, ly, size, size, radius);
                    let cov = (0.5 - d).clamp(0.0, 1.0);
                    if cov <= 0.002 {
                        continue;
                    }
                    let u = (lx * inv_sz * cw_f).clamp(0.0, cw_f);
                    let x_lo = u.floor() as usize;
                    let x_hi = (x_lo + 1).min(cw_u - 1);
                    let fx = u - x_lo as f32;

                    let i00 = (y_lo * cw_u + x_lo) * 4;
                    let i10 = (y_lo * cw_u + x_hi) * 4;
                    let i01 = (y_hi * cw_u + x_lo) * 4;
                    let i11 = (y_hi * cw_u + x_hi) * 4;

                    let w00 = (1.0 - fx) * (1.0 - fy);
                    let w10 = fx * (1.0 - fy);
                    let w01 = (1.0 - fx) * fy;
                    let w11 = fx * fy;

                    let r = rgba[i00] as f32 * w00
                        + rgba[i10] as f32 * w10
                        + rgba[i01] as f32 * w01
                        + rgba[i11] as f32 * w11;
                    let g = rgba[i00 + 1] as f32 * w00
                        + rgba[i10 + 1] as f32 * w10
                        + rgba[i01 + 1] as f32 * w01
                        + rgba[i11 + 1] as f32 * w11;
                    let b = rgba[i00 + 2] as f32 * w00
                        + rgba[i10 + 2] as f32 * w10
                        + rgba[i01 + 2] as f32 * w01
                        + rgba[i11 + 2] as f32 * w11;

                    let di = (y * stride + x) * 4;
                    blend_px(&mut buf[di..di + 4], r as u8, g as u8, b as u8, cov * alpha);
                }
            }
        } else {
            // Refined placeholder disc with mini soundmark bars
            fill_rounded_rect(buf, stride, dx, dy, size, size, radius, accent_rgb, 0.24 * alpha);
            let mcx = dx + size * 0.5;
            let mcy = dy + size * 0.5;
            let bw = (size * 0.10).max(1.8);
            let gap = bw * 1.15;
            for (k, hf) in [0.28f32, 0.52, 0.36].iter().enumerate() {
                let bh = size * hf;
                let bx = mcx + (k as f32 - 1.0) * (bw + gap) - bw * 0.5;
                fill_rounded_rect(buf, stride, bx, mcy - bh * 0.5, bw, bh, bw * 0.5, accent_rgb, 0.92 * alpha);
            }
        }

        // Subtle 1px inner hairline so dark covers never dissolve into obsidian surface
        let border_rgb = if light_t > 0.5 { [15, 23, 42] } else { [255, 255, 255] };
        stroke_rounded_rect(
            buf,
            stride,
            dx,
            dy,
            size,
            size,
            radius,
            0.9 * scale,
            border_rgb,
            lerp(0.14, 0.09, light_t) * alpha,
        );
    }

    fn draw_play_sdf(
        buf: &mut [u8],
        stride: usize,
        cx: f32,
        cy: f32,
        r: f32,
        rgb: [u8; 3],
        alpha: f32,
    ) {
        if alpha <= 0.002 {
            return;
        }
        // Optically centered slightly right inside the circular button
        let ox = cx + r * 0.12;
        let round = r * 0.16;
        let tri_r = r - round;
        let ax = ox - tri_r * 0.58;
        let ay = cy - tri_r * 0.94;
        let bx = ox - tri_r * 0.58;
        let by = cy + tri_r * 0.94;
        let tx = ox + tri_r * 0.96;
        let ty = cy;

        let max_y = buf.len() / (stride * 4);
        let ix0 = (cx - r - 2.0).floor().max(0.0) as usize;
        let iy0 = (cy - r - 2.0).floor().max(0.0) as usize;
        let ix1 = (cx + r + 2.0).ceil().min(stride as f32) as usize;
        let iy1 = (cy + r + 2.0).ceil().min(max_y as f32) as usize;
        for y in iy0..iy1 {
            let py = y as f32 + 0.5;
            for x in ix0..ix1 {
                let d = sd_triangle(x as f32 + 0.5, py, ax, ay, bx, by, tx, ty) - round;
                let cov = (0.5 - d).clamp(0.0, 1.0) * alpha;
                if cov > 0.002 {
                    let i = (y * stride + x) * 4;
                    blend_px(&mut buf[i..i + 4], rgb[0], rgb[1], rgb[2], cov);
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_skip_sdf(
        buf: &mut [u8],
        stride: usize,
        cx: f32,
        cy: f32,
        scale: f32,
        is_next: bool,
        rgb: [u8; 3],
        alpha: f32,
    ) {
        if alpha <= 0.002 {
            return;
        }
        let dir = if is_next { 1.0 } else { -1.0 };
        // Vertical capsule bar
        let bar_w = 2.0 * scale;
        let bar_h = 10.6 * scale;
        let bar_cx = cx + dir * 4.4 * scale;
        fill_rounded_rect(
            buf,
            stride,
            bar_cx - bar_w * 0.5,
            cy - bar_h * 0.5,
            bar_w,
            bar_h,
            bar_w * 0.5,
            rgb,
            alpha,
        );

        // Rounded triangle pointing into the capsule bar
        let round = 1.05 * scale;
        let base_x = cx - dir * 4.2 * scale;
        let tip_x = cx + dir * 2.2 * scale;
        let half_h = 4.2 * scale;

        let max_y = buf.len() / (stride * 4);
        let ix0 = (cx - 8.5 * scale).floor().max(0.0) as usize;
        let iy0 = (cy - 7.5 * scale).floor().max(0.0) as usize;
        let ix1 = (cx + 8.5 * scale).ceil().min(stride as f32) as usize;
        let iy1 = (cy + 7.5 * scale).ceil().min(max_y as f32) as usize;
        for y in iy0..iy1 {
            let py = y as f32 + 0.5;
            for x in ix0..ix1 {
                let d = sd_triangle(
                    x as f32 + 0.5,
                    py,
                    base_x,
                    cy - half_h,
                    base_x,
                    cy + half_h,
                    tip_x,
                    cy,
                ) - round;
                let cov = (0.5 - d).clamp(0.0, 1.0) * alpha;
                if cov > 0.002 {
                    let i = (y * stride + x) * 4;
                    blend_px(&mut buf[i..i + 4], rgb[0], rgb[1], rgb[2], cov);
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_heart_sdf(
        buf: &mut [u8],
        stride: usize,
        cx: f32,
        cy: f32,
        r: f32,
        scale: f32,
        rgb: [u8; 3],
        filled: bool,
        alpha: f32,
    ) {
        if alpha <= 0.002 {
            return;
        }
        let stroke = 1.45 * scale;
        let max_y = buf.len() / (stride * 4);
        let pad = r * 1.05 + stroke + 2.0;
        let ix0 = (cx - pad).floor().max(0.0) as usize;
        let iy0 = (cy - pad).floor().max(0.0) as usize;
        let ix1 = (cx + pad).ceil().min(stride as f32) as usize;
        let iy1 = (cy + pad).ceil().min(max_y as f32) as usize;
        for y in iy0..iy1 {
            let ny = -((y as f32 + 0.5 - cy) / r);
            for x in ix0..ix1 {
                let nx = (x as f32 + 0.5 - cx) / r;
                let d = sd_heart(nx, ny) * r;
                let cov = if filled {
                    (0.5 - d).clamp(0.0, 1.0) * alpha
                } else {
                    (0.5 - (d.abs() - stroke * 0.5)).clamp(0.0, 1.0) * alpha
                };
                if cov > 0.002 {
                    let i = (y * stride + x) * 4;
                    blend_px(&mut buf[i..i + 4], rgb[0], rgb[1], rgb[2], cov);
                }
            }
        }
    }

    /// Crisp circular coral-red alert badge with anti-aliased SDF exclamation mark (`!`).
    #[allow(clippy::too_many_arguments)]
    fn draw_alert_badge_sdf(
        buf: &mut [u8],
        stride: usize,
        cx: f32,
        cy: f32,
        r: f32,
        scale: f32,
        hover_t: f32,
        light_t: f32,
        alpha: f32,
    ) {
        if alpha <= 0.004 {
            return;
        }
        let badge_rgb = rgb_u8(lerp_rgb(ERROR_CORAL_F, [248.0, 88.0, 108.0], hover_t * 0.65));
        // Soft coral outer halo
        fill_circle(buf, stride, cx, cy, r + 2.8 * scale, ERROR_CORAL_RGB, lerp(0.18, 0.28, hover_t) * alpha);
        // Solid alert circle
        fill_circle(buf, stride, cx, cy, r, badge_rgb, 0.98 * alpha);

        // Subtle inner rim highlight
        let max_y = buf.len() / (stride * 4);
        let rim_w = 0.85 * scale.max(0.8);
        let ix0 = (cx - r - 1.5).floor().max(0.0) as usize;
        let iy0 = (cy - r - 1.5).floor().max(0.0) as usize;
        let ix1 = (cx + r + 1.5).ceil().min(stride as f32) as usize;
        let iy1 = (cy + r + 1.5).ceil().min(max_y as f32) as usize;
        for y in iy0..iy1 {
            let dy = y as f32 + 0.5 - cy;
            let top_fac = (0.5 - dy / (r * 2.0)).clamp(0.0, 1.0);
            for x in ix0..ix1 {
                let dx = x as f32 + 0.5 - cx;
                let d = (dx * dx + dy * dy).sqrt() - r;
                if d >= -rim_w - 0.5 && d <= 0.5 {
                    let ring = (d + rim_w * 0.5).abs() - rim_w * 0.5;
                    let cov = (0.5 - ring).clamp(0.0, 1.0) * (0.12 + top_fac * 0.22) * alpha;
                    if cov > 0.004 {
                        let i = (y * stride + x) * 4;
                        blend_px(&mut buf[i..i + 4], 255, 255, 255, cov * lerp(1.0, 0.7, light_t));
                    }
                }
            }
        }

        // Anti-aliased SDF exclamation mark: rounded vertical stem + lower dot
        let stem_half_w = r * 0.112;
        let stem_top = cy - r * 0.46;
        let stem_bot = cy + r * 0.04;
        let dot_cy = cy + r * 0.40;
        let dot_r = r * 0.118;

        for y in iy0..iy1 {
            let py = y as f32 + 0.5;
            for x in ix0..ix1 {
                let px = x as f32 + 0.5;
                let d_stem = sd_segment(px, py, cx, stem_top, cx, stem_bot) - stem_half_w;
                let d_dot = ((px - cx) * (px - cx) + (py - dot_cy) * (py - dot_cy)).sqrt() - dot_r;
                let d = d_stem.min(d_dot);
                let cov = (0.5 - d).clamp(0.0, 1.0) * 0.98 * alpha;
                if cov > 0.004 {
                    let i = (y * stride + x) * 4;
                    blend_px(&mut buf[i..i + 4], 255, 255, 255, cov);
                }
            }
        }
    }

    /// Crisp circular badge with anti-aliased SDF checkmark (emerald green for Success).
    #[allow(clippy::too_many_arguments)]
    fn draw_check_badge_sdf(
        buf: &mut [u8],
        stride: usize,
        cx: f32,
        cy: f32,
        r: f32,
        scale: f32,
        badge_rgb: [u8; 3],
        alpha: f32,
    ) {
        if alpha <= 0.004 {
            return;
        }
        // Soft outer glow halo
        fill_circle(buf, stride, cx, cy, r + 2.6 * scale, badge_rgb, 0.20 * alpha);
        fill_circle(buf, stride, cx, cy, r, badge_rgb, 0.96 * alpha);

        let max_y = buf.len() / (stride * 4);
        let stroke = (r * 0.19).max(1.8 * scale);
        let p0x = cx - r * 0.34;
        let p0y = cy + r * 0.03;
        let p1x = cx - r * 0.08;
        let p1y = cy + r * 0.28;
        let p2x = cx + r * 0.35;
        let p2y = cy - r * 0.24;

        let ix0 = (cx - r - 1.5).floor().max(0.0) as usize;
        let iy0 = (cy - r - 1.5).floor().max(0.0) as usize;
        let ix1 = (cx + r + 1.5).ceil().min(stride as f32) as usize;
        let iy1 = (cy + r + 1.5).ceil().min(max_y as f32) as usize;
        let rim_w = 0.85 * scale.max(0.8);
        for y in iy0..iy1 {
            let py = y as f32 + 0.5;
            let dy = py - cy;
            let top_fac = (0.5 - dy / (r * 2.0)).clamp(0.0, 1.0);
            for x in ix0..ix1 {
                let px = x as f32 + 0.5;
                let dx = px - cx;
                let d_circ = (dx * dx + dy * dy).sqrt() - r;
                if d_circ >= -rim_w - 0.5 && d_circ <= 0.5 {
                    let ring = (d_circ + rim_w * 0.5).abs() - rim_w * 0.5;
                    let rc = (0.5 - ring).clamp(0.0, 1.0) * (0.10 + top_fac * 0.24) * alpha;
                    if rc > 0.004 {
                        let i = (y * stride + x) * 4;
                        blend_px(&mut buf[i..i + 4], 255, 255, 255, rc);
                    }
                }
                let d0 = sd_segment(px, py, p0x, p0y, p1x, p1y);
                let d1 = sd_segment(px, py, p1x, p1y, p2x, p2y);
                let d = d0.min(d1) - stroke * 0.5;
                let cov = (0.5 - d).clamp(0.0, 1.0) * 0.98 * alpha;
                if cov > 0.004 {
                    let i = (y * stride + x) * 4;
                    blend_px(&mut buf[i..i + 4], 255, 255, 255, cov);
                }
            }
        }
    }

    /// Crisp circular blue-accent badge with anti-aliased SDF save/download tray icon.
    #[allow(clippy::too_many_arguments)]
    fn draw_save_badge_sdf(
        buf: &mut [u8],
        stride: usize,
        cx: f32,
        cy: f32,
        r: f32,
        scale: f32,
        badge_rgb: [u8; 3],
        alpha: f32,
    ) {
        if alpha <= 0.004 {
            return;
        }
        fill_circle(buf, stride, cx, cy, r + 2.6 * scale, badge_rgb, 0.20 * alpha);
        fill_circle(buf, stride, cx, cy, r, badge_rgb, 0.96 * alpha);

        let max_y = buf.len() / (stride * 4);
        let stroke = (r * 0.155).max(1.5 * scale);
        let half = stroke * 0.5;
        let ix0 = (cx - r - 1.5).floor().max(0.0) as usize;
        let iy0 = (cy - r - 1.5).floor().max(0.0) as usize;
        let ix1 = (cx + r + 1.5).ceil().min(stride as f32) as usize;
        let iy1 = (cy + r + 1.5).ceil().min(max_y as f32) as usize;
        let rim_w = 0.85 * scale.max(0.8);

        // Down arrow
        let arr_top = cy - r * 0.42;
        let arr_tip = cy + r * 0.14;
        let wing = r * 0.24;
        // Bottom tray U-shape
        let tray_l = cx - r * 0.42;
        let tray_r = cx + r * 0.42;
        let tray_y_top = cy + r * 0.22;
        let tray_y_bot = cy + r * 0.40;

        for y in iy0..iy1 {
            let py = y as f32 + 0.5;
            let dy = py - cy;
            let top_fac = (0.5 - dy / (r * 2.0)).clamp(0.0, 1.0);
            for x in ix0..ix1 {
                let px = x as f32 + 0.5;
                let dx = px - cx;
                let d_circ = (dx * dx + dy * dy).sqrt() - r;
                if d_circ >= -rim_w - 0.5 && d_circ <= 0.5 {
                    let ring = (d_circ + rim_w * 0.5).abs() - rim_w * 0.5;
                    let rc = (0.5 - ring).clamp(0.0, 1.0) * (0.10 + top_fac * 0.24) * alpha;
                    if rc > 0.004 {
                        let i = (y * stride + x) * 4;
                        blend_px(&mut buf[i..i + 4], 255, 255, 255, rc);
                    }
                }
                let d_stem = sd_segment(px, py, cx, arr_top, cx, arr_tip);
                let d_al = sd_segment(px, py, cx - wing, arr_tip - wing * 0.92, cx, arr_tip);
                let d_ar = sd_segment(px, py, cx + wing, arr_tip - wing * 0.92, cx, arr_tip);
                let d_tl = sd_segment(px, py, tray_l, tray_y_top, tray_l, tray_y_bot);
                let d_tb = sd_segment(px, py, tray_l, tray_y_bot, tray_r, tray_y_bot);
                let d_tr = sd_segment(px, py, tray_r, tray_y_top, tray_r, tray_y_bot);
                let d = d_stem.min(d_al).min(d_ar).min(d_tl).min(d_tb).min(d_tr) - half;
                let cov = (0.5 - d).clamp(0.0, 1.0) * 0.98 * alpha;
                if cov > 0.004 {
                    let i = (y * stride + x) * 4;
                    blend_px(&mut buf[i..i + 4], 255, 255, 255, cov);
                }
            }
        }
    }

    /// Calm neutral frosted circle badge with crisp anti-aliased SDF info icon (`i`).
    #[allow(clippy::too_many_arguments)]
    fn draw_info_badge_sdf(
        buf: &mut [u8],
        stride: usize,
        cx: f32,
        cy: f32,
        r: f32,
        scale: f32,
        accent_rgb: [u8; 3],
        light_t: f32,
        alpha: f32,
    ) {
        if alpha <= 0.004 {
            return;
        }
        let base_bg = lerp_rgb([46.0, 52.0, 68.0], [226.0, 232.0, 244.0], light_t);
        let badge_rgb = rgb_u8(lerp_rgb(
            base_bg,
            [accent_rgb[0] as f32, accent_rgb[1] as f32, accent_rgb[2] as f32],
            0.22,
        ));
        let fg_rgb = if light_t > 0.5 { [24, 30, 44] } else { [244, 247, 255] };
        fill_circle(buf, stride, cx, cy, r + 2.2 * scale, accent_rgb, 0.14 * alpha);
        fill_circle(buf, stride, cx, cy, r, badge_rgb, 0.96 * alpha);

        let max_y = buf.len() / (stride * 4);
        let ix0 = (cx - r - 1.5).floor().max(0.0) as usize;
        let iy0 = (cy - r - 1.5).floor().max(0.0) as usize;
        let ix1 = (cx + r + 1.5).ceil().min(stride as f32) as usize;
        let iy1 = (cy + r + 1.5).ceil().min(max_y as f32) as usize;
        let rim_w = 0.85 * scale.max(0.8);
        let dot_cy = cy - r * 0.36;
        let dot_r = r * 0.12;
        let stem_half_w = r * 0.11;
        let stem_top = cy - r * 0.04;
        let stem_bot = cy + r * 0.42;

        for y in iy0..iy1 {
            let py = y as f32 + 0.5;
            let dy = py - cy;
            let top_fac = (0.5 - dy / (r * 2.0)).clamp(0.0, 1.0);
            for x in ix0..ix1 {
                let px = x as f32 + 0.5;
                let dx = px - cx;
                let d_circ = (dx * dx + dy * dy).sqrt() - r;
                if d_circ >= -rim_w - 0.5 && d_circ <= 0.5 {
                    let ring = (d_circ + rim_w * 0.5).abs() - rim_w * 0.5;
                    let rim_rgb = if light_t > 0.5 { [15, 23, 42] } else { [255, 255, 255] };
                    let rc = (0.5 - ring).clamp(0.0, 1.0) * (0.14 + top_fac * 0.22) * alpha;
                    if rc > 0.004 {
                        let i = (y * stride + x) * 4;
                        blend_px(&mut buf[i..i + 4], rim_rgb[0], rim_rgb[1], rim_rgb[2], rc);
                    }
                }
                let d_dot = ((px - cx) * (px - cx) + (py - dot_cy) * (py - dot_cy)).sqrt() - dot_r;
                let d_stem = sd_segment(px, py, cx, stem_top, cx, stem_bot) - stem_half_w;
                let d = d_dot.min(d_stem);
                let cov = (0.5 - d).clamp(0.0, 1.0) * 0.98 * alpha;
                if cov > 0.004 {
                    let i = (y * stride + x) * 4;
                    blend_px(&mut buf[i..i + 4], fg_rgb[0], fg_rgb[1], fg_rgb[2], cov);
                }
            }
        }
    }

    /// Crisp SDF circular clockwise retry arrow icon.
    #[allow(clippy::too_many_arguments)]
    fn draw_retry_icon_sdf(
        buf: &mut [u8],
        stride: usize,
        cx: f32,
        cy: f32,
        r: f32,
        scale: f32,
        rgb: [u8; 3],
        alpha: f32,
    ) {
        if alpha <= 0.002 {
            return;
        }
        let stroke = 1.6 * scale;
        let half = stroke * 0.5;
        // Clockwise arc in screen coords (+y down): 0 rad = right, +pi/2 = bottom, -pi/2 = top.
        // Sweep 280° from -5° (right) clockwise to 275° (top-right).
        let a0 = -5.0f32.to_radians();
        let a1 = 275.0f32.to_radians();
        let start_x = cx + r * a0.cos();
        let start_y = cy + r * a0.sin();
        let tip_x = cx + r * a1.cos();
        let tip_y = cy + r * a1.sin();

        // Clockwise tangent at a1: (-sin(a1), cos(a1))
        let tx = -a1.sin();
        let ty = a1.cos();
        let wing_len = 3.5 * scale;
        let ang_w = 0.68f32; // ~39°
        let c_w = ang_w.cos();
        let s_w = ang_w.sin();
        // Wings point backward along -tangent rotated by ±ang_w
        let w1x = tip_x - (tx * c_w - ty * s_w) * wing_len;
        let w1y = tip_y - (tx * s_w + ty * c_w) * wing_len;
        let w2x = tip_x - (tx * c_w + ty * s_w) * wing_len;
        let w2y = tip_y - (-tx * s_w + ty * c_w) * wing_len;

        let max_y = buf.len() / (stride * 4);
        let pad = r + wing_len + stroke + 2.0;
        let ix0 = (cx - pad).floor().max(0.0) as usize;
        let iy0 = (cy - pad).floor().max(0.0) as usize;
        let ix1 = (cx + pad).ceil().min(stride as f32) as usize;
        let iy1 = (cy + pad).ceil().min(max_y as f32) as usize;
        let tau = std::f32::consts::TAU;
        let sweep = a1 - a0;

        for y in iy0..iy1 {
            let py = y as f32 + 0.5;
            let dy = py - cy;
            for x in ix0..ix1 {
                let px = x as f32 + 0.5;
                let dx = px - cx;
                let dist = (dx * dx + dy * dy).sqrt();
                let mut rel = dy.atan2(dx) - a0;
                while rel < 0.0 {
                    rel += tau;
                }
                while rel >= tau {
                    rel -= tau;
                }
                let d_arc = if rel <= sweep {
                    (dist - r).abs()
                } else {
                    let ds = ((px - start_x) * (px - start_x) + (py - start_y) * (py - start_y)).sqrt();
                    let de = ((px - tip_x) * (px - tip_x) + (py - tip_y) * (py - tip_y)).sqrt();
                    ds.min(de)
                };
                let d_w1 = sd_segment(px, py, tip_x, tip_y, w1x, w1y);
                let d_w2 = sd_segment(px, py, tip_x, tip_y, w2x, w2y);
                let d = d_arc.min(d_w1).min(d_w2) - half;
                let cov = (0.5 - d).clamp(0.0, 1.0) * alpha;
                if cov > 0.004 {
                    let i = (y * stride + x) * 4;
                    blend_px(&mut buf[i..i + 4], rgb[0], rgb[1], rgb[2], cov);
                }
            }
        }
    }

    /// Calm status dot indicator used on system notifications instead of jumping audio bars.
    fn draw_status_dot(
        buf: &mut [u8],
        stride: usize,
        cx: f32,
        cy: f32,
        scale: f32,
        rgb: [u8; 3],
        alpha: f32,
    ) {
        fill_circle(buf, stride, cx, cy, 6.4 * scale, rgb, alpha * 0.20);
        fill_circle(buf, stride, cx, cy, 3.4 * scale, rgb, alpha * 0.95);
    }

    /// Subtle sleek `↗` open-window icon built with exact AA line segments.
    fn draw_open_icon(
        buf: &mut [u8],
        stride: usize,
        cx: f32,
        cy: f32,
        scale: f32,
        rgb: [u8; 3],
        alpha: f32,
    ) {
        if alpha <= 0.002 {
            return;
        }
        let half = 4.2 * scale;
        let stroke = 1.45 * scale;
        let ax = cx - half * 0.85;
        let ay = cy + half * 0.85;
        let bx = cx + half * 0.85;
        let by = cy - half * 0.85;
        let h1x = bx - 4.4 * scale;
        let h1y = by;
        let h2x = bx;
        let h2y = by + 4.4 * scale;

        let max_y = buf.len() / (stride * 4);
        let pad = half + stroke + 2.0;
        let ix0 = (cx - pad).floor().max(0.0) as usize;
        let iy0 = (cy - pad).floor().max(0.0) as usize;
        let ix1 = (cx + pad).ceil().min(stride as f32) as usize;
        let iy1 = (cy + pad).ceil().min(max_y as f32) as usize;
        for y in iy0..iy1 {
            let py = y as f32 + 0.5;
            for x in ix0..ix1 {
                let px = x as f32 + 0.5;
                let d0 = sd_segment(px, py, ax, ay, bx, by);
                let d1 = sd_segment(px, py, h1x, h1y, bx, by);
                let d2 = sd_segment(px, py, h2x, h2y, bx, by);
                let d = d0.min(d1).min(d2) - stroke * 0.5;
                let cov = (0.5 - d).clamp(0.0, 1.0) * alpha;
                if cov > 0.002 {
                    let i = (y * stride + x) * 4;
                    blend_px(&mut buf[i..i + 4], rgb[0], rgb[1], rgb[2], cov);
                }
            }
        }
    }

    /// Organic 4-bar audio visualizer with multi-harmonic motion and smooth play/pause energy lerp.
    #[allow(clippy::too_many_arguments)]
    fn draw_visualizer(
        buf: &mut [u8],
        stride: usize,
        x_right: f32,
        cy: f32,
        scale: f32,
        time_s: f32,
        energy: f32,
        accent_rgb: [u8; 3],
        muted_rgb: [u8; 3],
        max_h: f32,
    ) {
        let bw = 2.8 * scale;
        let gap = 2.8 * scale;
        let total_w = bw * 4.0 + gap * 3.0;
        let x0 = x_right - total_w;

        let active_rgb = rgb_u8(lerp_rgb(
            [muted_rgb[0] as f32, muted_rgb[1] as f32, muted_rgb[2] as f32],
            [accent_rgb[0] as f32, accent_rgb[1] as f32, accent_rgb[2] as f32],
            energy.clamp(0.0, 1.0),
        ));
        let alpha = lerp(0.55, 0.96, energy);

        // Distinct organic harmonics per bar (bass, low-mid, high-mid, air)
        const PARAMS: [(f32, f32, f32, f32); 4] = [
            (5.6, 0.2, 2.3, 0.82),
            (7.1, 1.7, 3.1, 1.00),
            (6.4, 3.1, 4.3, 0.90),
            (8.2, 4.4, 2.7, 0.72),
        ];
        for (idx, (f1, ph, f2, gain)) in PARAMS.iter().enumerate() {
            let w1 = (time_s * f1 + ph).sin() * 0.5 + 0.5;
            let w2 = (time_s * f2 + ph * 1.6).sin() * 0.5 + 0.5;
            let wave = (w1 * 0.65 + w2 * 0.35).powf(1.15);
            let min_bh = 3.2 * scale;
            let bh = min_bh + wave * (max_h - min_bh) * gain * energy;
            let bx = x0 + idx as f32 * (bw + gap);
            fill_rounded_rect(buf, stride, bx, cy - bh * 0.5, bw, bh, bw * 0.5, active_rgb, alpha);
        }
    }

    struct LoadedFonts {
        handles: Vec<HANDLE>,
        family: String,
    }

    impl LoadedFonts {
        unsafe fn register_bundled() -> Self {
            let mut handles = Vec::with_capacity(4);
            for bytes in [GOLOS_REGULAR, GOLOS_MEDIUM, GOLOS_SEMIBOLD, GOLOS_BOLD] {
                let mut count: u32 = 0;
                let h = unsafe {
                    AddFontMemResourceEx(
                        bytes.as_ptr() as *const core::ffi::c_void,
                        bytes.len() as u32,
                        std::ptr::null(),
                        core::ptr::addr_of_mut!(count),
                    )
                };
                if !h.is_null() {
                    handles.push(h);
                }
            }
            let family = if !handles.is_empty() {
                "Golos Text".to_string()
            } else {
                "Segoe UI Variable Text".to_string()
            };
            Self { handles, family }
        }
    }

    impl Drop for LoadedFonts {
        fn drop(&mut self) {
            for h in self.handles.drain(..) {
                unsafe {
                    RemoveFontMemResourceEx(h);
                }
            }
        }
    }

    /// 2× supersampled `CLEARTYPE_NATURAL_QUALITY` text rasterizer with RGB-luminance downsampling
    /// (zero color fringing, zero jagged edges) and optical stem calibration.
    struct TextScratch {
        dc: HDC,
        hbm: HGDIOBJ,
        old_bm: HGDIOBJ,
        bits: *mut u8,
        w: i32, // 2× physical pixels
        h: i32, // 2× physical pixels
        f_title: HFONT,
        f_compact: HFONT,
        f_sub: HFONT,
        f_time: HFONT,
    }

    impl TextScratch {
        unsafe fn new(screen_dc: HDC, log_w: i32, log_h: i32, scale: f32, family: &str) -> Option<Self> {
            unsafe {
                let w = ((log_w as f32 * scale).ceil() as i32 * 2).max(16);
                let h = ((log_h as f32 * scale).ceil() as i32 * 2).max(16);
                let dc = CreateCompatibleDC(screen_dc);
                if dc.is_null() {
                    return None;
                }
                let mut bi: BITMAPINFO = std::mem::zeroed();
                bi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
                bi.bmiHeader.biWidth = w;
                bi.bmiHeader.biHeight = -h;
                bi.bmiHeader.biPlanes = 1;
                bi.bmiHeader.biBitCount = 32;
                bi.bmiHeader.biCompression = BI_RGB;
                let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
                let hbm =
                    CreateDIBSection(dc, &bi, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0);
                if hbm.is_null() || bits.is_null() {
                    if !hbm.is_null() {
                        DeleteObject(hbm);
                    }
                    DeleteDC(dc);
                    return None;
                }
                let old_bm = SelectObject(dc, hbm);
                SetBkMode(dc, TRANSPARENT as i32);
                SetBkColor(dc, COLORREF::from(0u32));
                SetTextColor(dc, 0x00FFFFFF);

                let fname = to_wide(family);
                let mk = |log_px: f32, wgt: u32| -> HFONT {
                    let h_px = -((log_px * scale * 2.0).round() as i32).max(8);
                    CreateFontW(
                        h_px,
                        0,
                        0,
                        0,
                        wgt as i32,
                        0,
                        0,
                        0,
                        1, // DEFAULT_CHARSET
                        0,
                        0,
                        CLEARTYPE_NATURAL_QUALITY,
                        0,
                        fname.as_ptr(),
                    )
                };
                Some(Self {
                    dc,
                    hbm,
                    old_bm,
                    bits: bits as *mut u8,
                    w,
                    h,
                    f_title: mk(14.0, FW_SEMIBOLD),
                    f_compact: mk(12.5, FW_MEDIUM),
                    f_sub: mk(12.0, FW_REGULAR),
                    f_time: mk(10.5, FW_REGULAR),
                })
            }
        }

        #[allow(clippy::too_many_arguments)]
        unsafe fn draw(
            &self,
            dst: &mut [u8],
            stride: usize,
            x: f32,
            y: f32,
            w: f32,
            h: f32,
            text: &str,
            font: HFONT,
            rgb: [u8; 3],
            alpha: f32,
            align_right: bool,
            on_light_bg: bool,
        ) {
            if alpha <= 0.008 || text.is_empty() {
                return;
            }
            let out_w = (w.round() as i32).min(self.w / 2);
            let out_h = (h.round() as i32).min(self.h / 2);
            if out_w <= 2 || out_h <= 2 {
                return;
            }
            let sw = out_w * 2;
            let sh = out_h * 2;
            let dx0 = x.round() as isize;
            let dy0 = y.round() as isize;

            unsafe {
                let row_bytes = (self.w as usize) * 4;
                let slice = std::slice::from_raw_parts_mut(self.bits, row_bytes * self.h as usize);
                // Clear only the active 2× rows
                slice[..(sh as usize * row_bytes)].fill(0);

                let old_f = SelectObject(self.dc, font as HGDIOBJ);
                let mut rc = RECT {
                    left: 0,
                    top: 0,
                    right: sw,
                    bottom: sh,
                };
                let mut wtxt = to_wide(text);
                let flags = (if align_right { DT_RIGHT } else { DT_LEFT })
                    | DT_VCENTER
                    | DT_SINGLELINE
                    | DT_END_ELLIPSIS
                    | DT_NOPREFIX;
                DrawTextW(
                    self.dc,
                    wtxt.as_mut_ptr(),
                    (wtxt.len() - 1) as i32,
                    &mut rc,
                    flags,
                );
                SelectObject(self.dc, old_f);

                // Stem calibration: white-on-black GDI text renders slightly heavier than DirectWrite
                let gamma = if on_light_bg { 0.94f32 } else { 1.24f32 };
                let max_dy = dst.len() / (stride * 4);
                let self_w_u = self.w as usize;

                for oy in 0..out_h as usize {
                    let dy = dy0 + oy as isize;
                    if dy < 0 || dy as usize >= max_dy {
                        continue;
                    }
                    let sy0 = oy * 2;
                    let sy1 = sy0 + 1;
                    let row0 = sy0 * self_w_u;
                    let row1 = sy1 * self_w_u;
                    for ox in 0..out_w as usize {
                        let dx = dx0 + ox as isize;
                        if dx < 0 || dx as usize >= stride {
                            continue;
                        }
                        let sx0 = ox * 2;
                        let sx1 = sx0 + 1;

                        let p00 = (row0 + sx0) * 4;
                        let p10 = (row0 + sx1) * 4;
                        let p01 = (row1 + sx0) * 4;
                        let p11 = (row1 + sx1) * 4;

                        // Average RGB across 2×2 block = 12× effective horizontal supersampling, 0 fringing!
                        let sum = slice[p00] as u32
                            + slice[p00 + 1] as u32
                            + slice[p00 + 2] as u32
                            + slice[p10] as u32
                            + slice[p10 + 1] as u32
                            + slice[p10 + 2] as u32
                            + slice[p01] as u32
                            + slice[p01 + 1] as u32
                            + slice[p01 + 2] as u32
                            + slice[p11] as u32
                            + slice[p11 + 1] as u32
                            + slice[p11 + 2] as u32;
                        if sum == 0 {
                            continue;
                        }
                        let raw = sum as f32 / (12.0 * 255.0);
                        let cov = raw.powf(gamma) * alpha;
                        if cov > 0.008 {
                            let di = (dy as usize * stride + dx as usize) * 4;
                            blend_px(&mut dst[di..di + 4], rgb[0], rgb[1], rgb[2], cov);
                        }
                    }
                }
            }
        }
    }

    impl Drop for TextScratch {
        fn drop(&mut self) {
            unsafe {
                DeleteObject(self.f_title as HGDIOBJ);
                DeleteObject(self.f_compact as HGDIOBJ);
                DeleteObject(self.f_sub as HGDIOBJ);
                DeleteObject(self.f_time as HGDIOBJ);
                SelectObject(self.dc, self.old_bm);
                DeleteObject(self.hbm);
                DeleteDC(self.dc);
            }
        }
    }

    unsafe fn wait_until_wake() {
        let wake_ev = wake::handle();
        if !wake_ev.is_null() {
            let handles = [wake_ev];
            // SAFETY: Blocks at 0% CPU until `wake_island_thread()` or any Win32 thread message arrives.
            unsafe {
                MsgWaitForMultipleObjects(1, handles.as_ptr(), 0, 0xFFFF_FFFF, QS_ALLINPUT);
            }
        } else {
            std::thread::sleep(Duration::from_millis(250));
        }
    }

    unsafe fn wait_high_res(timer: HANDLE, ms: i64) {
        unsafe { wait_high_res_100ns(timer, ms.saturating_mul(10_000)) };
    }

    unsafe fn wait_high_res_100ns(timer: HANDLE, ticks_100ns: i64) {
        let ticks = ticks_100ns.max(10_000); // >= 1ms floor prevents busy-spin
        if !timer.is_null() {
            let due: i64 = -ticks;
            let timeout_ms = ((ticks + 9_999) / 10_000).clamp(1, 1000) as u32;
            // SAFETY: `timer` is a live waitable timer handle created on this thread.
            // MsgWaitForMultipleObjects wakes immediately (<0.1ms) on wake events or mouse/window
            // messages so state updates and clicks never suffer idle sleep latency.
            unsafe {
                if SetWaitableTimer(timer, &due, 0, None, std::ptr::null(), 0) != 0 {
                    let wake_ev = wake::handle();
                    if !wake_ev.is_null() {
                        let handles = [timer, wake_ev];
                        let res = MsgWaitForMultipleObjects(
                            2,
                            handles.as_ptr(),
                            0,
                            timeout_ms,
                            QS_ALLINPUT,
                        );
                        let _ = res != WAIT_OBJECT_0;
                    } else {
                        let handles = [timer];
                        let res = MsgWaitForMultipleObjects(
                            1,
                            handles.as_ptr(),
                            0,
                            timeout_ms,
                            QS_ALLINPUT,
                        );
                        let _ = res != WAIT_OBJECT_0;
                    }
                    return;
                }
            }
        }
        std::thread::sleep(Duration::from_nanos((ticks as u64).saturating_mul(100)));
    }

    struct RenderSig {
        track_id: u64,
        is_playing: bool,
        is_loading: bool,
        is_liked: bool,
        pos_sec: i64,
        accent_rgb: [u8; 3],
        is_light: bool,
        persistent_show: bool,
        popup_active: bool,
        notif_show: bool,
        notif_seq: u64,
        notif_is_error: bool,
        notif_kind: IslandNotifKind,
        notif_can_retry: bool,
        cov_dims: (u32, u32),
        cov_arc: Option<Arc<Vec<u8>>>,
        title: String,
        artist: String,
        notif_title: String,
        notif_sub: String,
        show_lyrics: bool,
        lyric_line: String,
        compact_lyric_active: bool,
    }

    impl RenderSig {
        fn empty() -> Self {
            Self {
                track_id: u64::MAX,
                is_playing: false,
                is_loading: false,
                is_liked: false,
                pos_sec: -1,
                accent_rgb: [0; 3],
                is_light: false,
                persistent_show: false,
                popup_active: false,
                notif_show: false,
                notif_seq: u64::MAX,
                notif_is_error: false,
                notif_kind: IslandNotifKind::Track,
                notif_can_retry: false,
                cov_dims: (0, 0),
                cov_arc: None,
                title: String::new(),
                artist: String::new(),
                notif_title: String::new(),
                notif_sub: String::new(),
                show_lyrics: false,
                lyric_line: String::new(),
                compact_lyric_active: false,
            }
        }
    }

    impl PartialEq for RenderSig {
        fn eq(&self, other: &Self) -> bool {
            let cov_eq = match (&self.cov_arc, &other.cov_arc) {
                (None, None) => true,
                (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                _ => false,
            };
            self.track_id == other.track_id
                && self.is_playing == other.is_playing
                && self.is_loading == other.is_loading
                && self.is_liked == other.is_liked
                && self.pos_sec == other.pos_sec
                && self.accent_rgb == other.accent_rgb
                && self.is_light == other.is_light
                && self.persistent_show == other.persistent_show
                && self.popup_active == other.popup_active
                && self.notif_show == other.notif_show
                && self.notif_seq == other.notif_seq
                && self.notif_is_error == other.notif_is_error
                && self.notif_kind == other.notif_kind
                && self.notif_can_retry == other.notif_can_retry
                && self.cov_dims == other.cov_dims
                && cov_eq
                && self.title == other.title
                && self.artist == other.artist
                && self.notif_title == other.notif_title
                && self.notif_sub == other.notif_sub
                && self.show_lyrics == other.show_lyrics
                && self.lyric_line == other.lyric_line
                && self.compact_lyric_active == other.compact_lyric_active
        }
    }

    /// Ensures readable accent contrast on both obsidian dark and pearl light islands.
    #[inline]
    fn adapt_accent(rgb: [f32; 3], light_t: f32) -> [f32; 3] {
        let lum = (0.299 * rgb[0] + 0.587 * rgb[1] + 0.114 * rgb[2]) / 255.0;
        let dark_fix = if lum < 0.36 {
            lerp_rgb(rgb, [200.0, 214.0, 248.0], (0.36 - lum) * 1.4)
        } else {
            rgb
        };
        let light_fix = if lum > 0.72 {
            lerp_rgb(rgb, [36.0, 56.0, 118.0], (lum - 0.72) * 1.8)
        } else {
            rgb
        };
        lerp_rgb(dark_fix, light_fix, light_t)
    }

    #[allow(unused_variables)]
    pub fn run(state: SharedIslandState, audio: Arc<AudioEngine>) {
        unsafe {
            let _fonts = LoadedFonts::register_bundled();

            let hinst = GetModuleHandleW(std::ptr::null());
            let cls_name = to_wide("NimbusLayeredIsland");
            let wc = WNDCLASSW {
                lpfnWndProc: Some(wnd_proc),
                hInstance: hinst,
                lpszClassName: cls_name.as_ptr(),
                ..std::mem::zeroed()
            };
            RegisterClassW(&wc);

            let screen_dc = GetDC(std::ptr::null_mut());
            let dpi_x = GetDeviceCaps(screen_dc, LOGPIXELSX as i32);
            let scale = if dpi_x > 0 {
                (dpi_x as f32 / 96.0).clamp(1.0, 2.25)
            } else {
                1.0
            };

            let max_w = (CANVAS_W_LOG * scale).ceil() as usize;
            let max_h = (CANVAS_H_LOG * scale).ceil() as usize;
            let init_screen_w = GetSystemMetrics(SM_CXSCREEN).max(640);
            let init_win_x = ((init_screen_w - max_w as i32) / 2).max(0);
            let init_win_y = -((PILL_TOP - SCREEN_TOP_LOG) * scale).round() as i32;

            let hwnd = CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                cls_name.as_ptr(),
                to_wide("NimbusIsland").as_ptr(),
                WS_POPUP,
                init_win_x,
                init_win_y,
                max_w as i32,
                max_h as i32,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                hinst,
                std::ptr::null(),
            );
            if hwnd.is_null() {
                ReleaseDC(std::ptr::null_mut(), screen_dc);
                return;
            }
            {
                let mut g = CUR_GEOM.lock();
                g.win_x = init_win_x;
                g.win_y = init_win_y;
                g.scale = scale;
                g.visible = false;
            }

            let mem_dc = CreateCompatibleDC(screen_dc);
            let mut bi: BITMAPINFO = std::mem::zeroed();
            bi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
            bi.bmiHeader.biWidth = max_w as i32;
            bi.bmiHeader.biHeight = -(max_h as i32);
            bi.bmiHeader.biPlanes = 1;
            bi.bmiHeader.biBitCount = 32;
            bi.bmiHeader.biCompression = BI_RGB;
            let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
            let hbm =
                CreateDIBSection(mem_dc, &bi, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0);
            if hbm.is_null() || bits.is_null() {
                if !hbm.is_null() {
                    DeleteObject(hbm);
                }
                DeleteDC(mem_dc);
                ReleaseDC(std::ptr::null_mut(), screen_dc);
                return;
            }
            let Some(scratch) = TextScratch::new(screen_dc, 310, 28, scale, &_fonts.family) else {
                DeleteObject(hbm);
                DeleteDC(mem_dc);
                ReleaseDC(std::ptr::null_mut(), screen_dc);
                return;
            };
            let old_bm = SelectObject(mem_dc, hbm);
            let buf = std::slice::from_raw_parts_mut(bits as *mut u8, max_w * max_h * 4);
            let timer = CreateWaitableTimerExW(
                std::ptr::null(),
                std::ptr::null(),
                CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                TIMER_ALL_ACCESS,
            );

            // Smooth spring-interpolated visual state
            let mut cur_w = COMPACT_W;
            let mut cur_h = COMPACT_H;
            let mut cur_r = COMPACT_R;
            let mut cur_vis = 0.0f32;
            let mut cur_accent = [142.0f32, 168.0, 240.0];
            let mut cur_light = 0.0f32;
            let mut cur_eq_energy = 0.0f32;
            let mut cur_expand_a = 0.0f32;
            let mut cur_popup_a = 0.0f32;
            let mut cur_notif_hover = 0.0f32;
            let mut cur_notif_icon_a = 0.0f32;
            let mut cur_btn_hover = [0.0f32; 5];
            let mut cur_prog_hover = 0.0f32;
            let mut cur_like_pop = 0.0f32;
            let mut was_liked = false;

            let mut last_tick = Instant::now();
            let mut last_hz_check = Instant::now();
            let mut last_bg_sync = Instant::now() - Duration::from_secs(1);
            let mut monitor_hz = monitor_refresh_hz(hwnd as isize).clamp(60, 240);
            let mut active_frame_100ns = (10_000_000i64 / monitor_hz as i64).clamp(40_000, 166_667);
            let mut last_track_id = 0u64;
            let mut last_cover_attempt: (u64, String) = (0, String::new());
            let mut had_live_track = false;
            let mut last_notif_seq = 0u64;
            let mut notif_until: Option<Instant> = None;
            let mut notif_hover_extended = false;
            let mut track_popup_until: Option<Instant> = None;
            let mut latched_notif_mode = false;
            let mut latched_notif_title = String::new();
            let mut latched_notif_sub = String::new();
            let mut latched_notif_is_error = false;
            let mut latched_notif_kind = IslandNotifKind::Track;
            let mut latched_notif_can_retry = false;
            let mut latched_notif_is_update = false;
            let mut compact_fade = LyricCrossfade::new();
            let mut sub_fade = LyricCrossfade::new();
            let mut visible = false;
            let mut needs_redraw = true;
            let mut last_sig = RenderSig::empty();
            let t0 = Instant::now();

            loop {
                let frame_start = Instant::now();
                let mut msg: MSG = std::mem::zeroed();
                while PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }

                // Drain queued click actions outside wnd_proc (zero lock held across audio calls).
                let mut actions: Vec<IslandHit> = Vec::new();
                {
                    let mut q = PENDING_ACTIONS.lock();
                    if !q.is_empty() {
                        actions.extend(q.drain(..));
                    }
                }
                let had_actions = !actions.is_empty();
                if had_actions {
                    needs_redraw = true;
                    // Coalesce consecutive Seek events while preserving discrete button clicks in order.
                    let mut last_seek_idx: Option<usize> = None;
                    for (idx, act) in actions.iter().enumerate() {
                        if matches!(act, IslandHit::Seek(_)) {
                            last_seek_idx = Some(idx);
                        }
                    }
                    for (idx, act) in actions.into_iter().enumerate() {
                        match act {
                            IslandHit::Prev => {
                                if !audio.is_jam_guest_locked() {
                                    audio.prev_track();
                                    state.lock().push_command(IslandCommand::Prev);
                                }
                            }
                            IslandHit::PlayPause => {
                                if !audio.is_jam_guest_locked() {
                                    audio.toggle_play_pause();
                                }
                                state.lock().push_command(IslandCommand::TogglePlayPause);
                            }
                            IslandHit::Next => {
                                if !audio.is_jam_guest_locked() {
                                    audio.next_track();
                                    state.lock().push_command(IslandCommand::Next);
                                }
                            }
                            IslandHit::Like => {
                                cur_like_pop = 1.0;
                                state.lock().push_command(IslandCommand::ToggleLike);
                            }
                            IslandHit::OpenMain => {
                                let open_update = notif_until.is_some() && latched_notif_is_update;
                                notif_until = None;
                                track_popup_until = None;
                                notif_hover_extended = false;
                                latched_notif_is_update = false;
                                let hwnd_main = MAIN_HWND.load(Ordering::Acquire);
                                if hwnd_main != 0 {
                                    rc_ui_core::win_sys::restore_and_focus_window(hwnd_main);
                                }
                                state.lock().push_command(if open_update {
                                    IslandCommand::OpenUpdate
                                } else {
                                    IslandCommand::OpenMain
                                });
                            }
                            IslandHit::RetryLike => {
                                notif_until = None;
                                track_popup_until = None;
                                notif_hover_extended = false;
                                state.lock().push_command(IslandCommand::RetryLike);
                            }
                            IslandHit::DismissNotif => {
                                notif_until = None;
                                track_popup_until = None;
                                notif_hover_extended = false;
                            }
                            IslandHit::Seek(secs) => {
                                if last_seek_idx == Some(idx) && !audio.is_jam_guest_locked() {
                                    audio.seek_seconds(secs);
                                }
                            }
                        }
                    }
                }
                if INPUT_DIRTY.swap(false, Ordering::AcqRel) {
                    needs_redraw = true;
                }
                let woke_by_event = wake::take_pending();
                if woke_by_event {
                    needs_redraw = true;
                }

                // True 0% idle CPU fast-path when Dynamic Island is disabled, hidden, and has no toast.
                if !visible && cur_vis < 0.015 && notif_until.is_none() && !had_actions {
                    let dormant = {
                        let g = state.lock();
                        !g.enabled && g.notif_seq == last_notif_seq
                    };
                    if dormant {
                        wait_until_wake();
                        last_tick = Instant::now();
                        continue;
                    }
                }

                // Sample AudioEngine directly on every tick so play/pause, progress, and track
                // switches update instantaneously even when the main window is minimized or hidden.
                let audio_snap = audio.snapshot();
                let live_is_loading = audio_snap.state == rc_audio::PlayState::Loading;
                let live = LiveAudioSample::from_snapshot(&audio_snap);
                drop(audio_snap);

                let now = Instant::now();
                let live_track_changed = live.track_id != last_track_id;

                // Synchronize track_id transitions into shared state FIRST (clearing stale cover
                // and lyric line only if shared state still holds the old track_id) so that
                // `SYNC_CALLBACK` and async cover loaders never race or get wiped.
                if live_track_changed || (live.track_id == 0 && had_live_track) {
                    let mut guard = state.lock();
                    if live.track_id != 0 && guard.track_id != live.track_id {
                        guard.track_id = live.track_id;
                        guard.cover_rgba = None;
                        guard.lyric_line.clear();
                        if !live.title.is_empty() {
                            guard.title = live.title.clone();
                        }
                        if !live.artist.is_empty() {
                            guard.artist = live.artist.clone();
                        }
                    } else if live.track_id == 0 && had_live_track && guard.track_id != 0 {
                        guard.track_id = 0;
                        guard.cover_rgba = None;
                        guard.lyric_line.clear();
                        guard.title.clear();
                        guard.artist.clear();
                    }
                }

                // Optional background metadata sync hook (lyrics, likes, etc.) invoked outside locks.
                if live_track_changed
                    || woke_by_event
                    || (live.is_playing && last_bg_sync.elapsed() >= Duration::from_millis(120))
                {
                    let sync_cb = SYNC_CALLBACK.lock().clone();
                    if let Some(cb) = sync_cb {
                        cb(live.track_id, live.position_secs, live.is_playing, &state);
                    }
                    last_bg_sync = now;
                }

                // Read shared state (after any track transition / sync callback) and overlay live
                // audio fields for rendering without writing per-frame progress back to the mutex.
                let mut st = state.lock().clone();
                let _ = overlay_live_audio(&mut st, &live, &mut had_live_track);
                st.is_loading = live_is_loading;
                if live_is_loading && st.position_secs > 0.0 && live.position_secs <= 0.001 {
                    st.position_secs = 0.0;
                }
                if !st.is_playing {
                    st.lyric_line.clear();
                }

                // Optional background cover fetch hook (invoked outside all locks).
                if live.track_id == 0 {
                    last_cover_attempt = (0, String::new());
                } else if !live.artwork_url.is_empty()
                    && st.cover_rgba.is_none()
                    && (last_cover_attempt.0 != live.track_id
                        || last_cover_attempt.1 != live.artwork_url)
                {
                    let cover_cb = COVER_CALLBACK.lock().clone();
                    if let Some(cb) = cover_cb {
                        last_cover_attempt = (live.track_id, live.artwork_url.clone());
                        cb(live.track_id, live.artwork_url.clone(), Arc::clone(&state));
                    }
                }

                let fullscreen_blocked = st.hide_in_fullscreen && is_other_app_fullscreen();
                let over_other_or_desktop = !is_current_process_foreground() && !fullscreen_blocked;
                let persistent_show = st.enabled && over_other_or_desktop;

                // Always track notif_seq & track_id regardless of visibility so nothing fires stale later.
                if st.notif_seq != last_notif_seq {
                    last_notif_seq = st.notif_seq;
                    notif_until = Some(now + Duration::from_millis(3600));
                    notif_hover_extended = false;
                    latched_notif_mode = true;
                    latched_notif_title = st.notif_title.clone();
                    latched_notif_sub = st.notif_sub.clone();
                    latched_notif_is_error = st.notif_is_error;
                    latched_notif_kind = if st.notif_is_error {
                        IslandNotifKind::Error
                    } else {
                        st.notif_kind
                    };
                    latched_notif_can_retry = st.notif_can_retry_like;
                    latched_notif_is_update = st.notif_is_update;
                    needs_redraw = true;
                }
                if st.track_id != last_track_id {
                    let prev = last_track_id;
                    last_track_id = st.track_id;
                    if st.track_id != 0 && prev != st.track_id && persistent_show {
                        track_popup_until = Some(now + Duration::from_millis(2800));
                    }
                    needs_redraw = true;
                }

                let notif_active = notif_until.is_some_and(|u| now < u);
                if !notif_active {
                    notif_until = None;
                    notif_hover_extended = false;
                }
                let track_popup_active =
                    persistent_show && track_popup_until.is_some_and(|u| now < u);
                if !track_popup_active && (!persistent_show || track_popup_until.is_some_and(|u| now >= u)) {
                    track_popup_until = None;
                }

                let notif_show = notif_active && !fullscreen_blocked;
                let want_visible = persistent_show || notif_show;
                let standalone_notif = notif_show && !persistent_show;
                let popup_active = notif_show || track_popup_active;

                if persistent_show && !notif_active {
                    latched_notif_mode = false;
                }

                if !want_visible && cur_vis <= 0.001 {
                    cur_vis = 0.0;
                    cur_expand_a = 0.0;
                    cur_popup_a = 0.0;
                    cur_notif_hover = 0.0;
                    cur_notif_icon_a = 0.0;
                    cur_btn_hover = [0.0; 5];
                    cur_prog_hover = 0.0;
                    if !notif_active {
                        latched_notif_mode = false;
                    }
                    if visible {
                        ShowWindow(hwnd, SW_HIDE);
                        visible = false;
                        CUR_GEOM.lock().visible = false;
                        *PRESSED_HIT.lock() = None;
                        needs_redraw = true;
                    }
                    if !st.enabled && !notif_active {
                        wait_until_wake();
                    } else {
                        wait_high_res(timer, 250);
                    }
                    last_tick = Instant::now();
                    continue;
                }

                // Fresh popout from hidden into standalone notification: snap dimensions & icon so it slides in crisp
                if want_visible && !visible && !persistent_show {
                    cur_w = POPUP_W;
                    cur_h = POPUP_H;
                    cur_r = POPUP_R;
                    cur_popup_a = 1.0;
                    cur_expand_a = 0.0;
                    cur_notif_icon_a = if latched_notif_kind != IslandNotifKind::Track {
                        1.0
                    } else {
                        0.0
                    };
                    needs_redraw = true;
                }

                if last_hz_check.elapsed() >= Duration::from_secs(10) {
                    monitor_hz = monitor_refresh_hz(hwnd as isize).clamp(60, 240);
                    active_frame_100ns = (10_000_000i64 / monitor_hz as i64).clamp(40_000, 166_667);
                    last_hz_check = Instant::now();
                }

                if st.is_liked && !was_liked {
                    cur_like_pop = 1.0;
                }
                was_liked = st.is_liked;

                // Cursor position in logical coordinates relative to window
                let mut pt: POINT = std::mem::zeroed();
                GetCursorPos(&mut pt);
                let screen_w = GetSystemMetrics(SM_CXSCREEN).max(640);
                let win_x = ((screen_w - max_w as i32) / 2).max(0);
                let win_y = -((PILL_TOP - SCREEN_TOP_LOG) * scale).round() as i32;

                let (hovered, hover_btn_idx, hover_prog, hover_prog_frac) = if want_visible {
                    let g = *CUR_GEOM.lock();
                    let lx = (pt.x - g.win_x) as f32 / scale - g.pill_x;
                    let ly = (pt.y - g.win_y) as f32 / scale - g.pill_y;
                    let pad = if g.expanded { 10.0 } else { 6.0 };
                    let inside = sd_rounded_box(lx, ly, g.pill_w, g.pill_h, g.pill_r) <= pad;
                    let mut hb = None;
                    let mut hp = false;
                    let mut hfrac = 0.0_f64;
                    if inside && g.expanded {
                        let lay = ExpandedLayout::for_size(g.pill_w, g.pill_h);
                        if lx >= lay.prog_x - 8.0
                            && lx <= lay.prog_x + lay.prog_w + 8.0
                            && (ly - lay.prog_cy).abs() <= 12.0
                        {
                            hp = true;
                            hfrac = seek_fraction_at(&lay, lx);
                        } else if ly >= lay.prog_cy + 12.0 && ly <= g.pill_h + 4.0 {
                            hb = hit_test_island(&g, lx, ly).and_then(IslandHit::button_index);
                        }
                    }
                    (inside, hb, hp, hfrac)
                } else {
                    (false, None, false, 0.0)
                };

                // Extend notification once by +900ms when hovered so users can read or click it safely
                // without ever getting stuck permanently open if the cursor rests at the top edge.
                if hovered && notif_active && !notif_hover_extended {
                    notif_until = notif_until.map(|u| u + Duration::from_millis(900));
                    notif_hover_extended = true;
                }

                let showing_notif = (notif_show || (!persistent_show && latched_notif_mode))
                    && (!hovered || standalone_notif || !persistent_show);
                let notif_is_error = if notif_active {
                    st.notif_is_error
                } else {
                    latched_notif_is_error
                };
                let notif_kind = if notif_active {
                    if st.notif_is_error {
                        IslandNotifKind::Error
                    } else {
                        st.notif_kind
                    }
                } else {
                    latched_notif_kind
                };
                let notif_can_retry = if notif_active {
                    st.notif_can_retry_like
                } else {
                    latched_notif_can_retry
                };
                if notif_active {
                    latched_notif_title = st.notif_title.clone();
                    latched_notif_sub = st.notif_sub.clone();
                    latched_notif_is_error = st.notif_is_error;
                    latched_notif_kind = notif_kind;
                    latched_notif_can_retry = st.notif_can_retry_like;
                    latched_notif_is_update = st.notif_is_update;
                }

                let lyric_trimmed = st.lyric_line.trim();
                let has_lyric = st.show_lyrics && st.is_playing && !lyric_trimmed.is_empty();
                let compact_lyric_active = has_lyric && !showing_notif && !popup_active;

                let (tw, th, tr) = if hovered && persistent_show {
                    (EXPANDED_W, EXPANDED_H, EXPANDED_R)
                } else if popup_active || (!persistent_show && latched_notif_mode) {
                    (POPUP_W, POPUP_H, POPUP_R)
                } else if compact_lyric_active {
                    (COMPACT_LYRIC_W, COMPACT_H, COMPACT_R)
                } else {
                    (COMPACT_W, COMPACT_H, COMPACT_R)
                };

                let dt = last_tick.elapsed().as_secs_f32().clamp(0.001, 0.05);
                last_tick = Instant::now();

                let k_size = 1.0 - (-15.0 * dt).exp();
                let k_fade = 1.0 - (-18.0 * dt).exp();
                let k_color = 1.0 - (-8.0 * dt).exp();
                let k_hover = 1.0 - (-22.0 * dt).exp();

                let tgt_vis = if want_visible { 1.0 } else { 0.0 };
                let vis_step = if want_visible { dt / 0.28 } else { dt / 0.26 };
                if want_visible {
                    cur_vis = (cur_vis + vis_step).min(1.0);
                } else {
                    cur_vis = (cur_vis - vis_step).max(0.0);
                }

                cur_w = lerp(cur_w, tw, k_size);
                cur_h = lerp(cur_h, th, k_size);
                cur_r = lerp(cur_r, tr, k_size);
                if (tw - cur_w).abs() < 0.2 {
                    cur_w = tw;
                }
                if (th - cur_h).abs() < 0.2 {
                    cur_h = th;
                }
                if (tr - cur_r).abs() < 0.2 {
                    cur_r = tr;
                }

                let tgt_acc = [
                    st.accent_rgb[0] as f32,
                    st.accent_rgb[1] as f32,
                    st.accent_rgb[2] as f32,
                ];
                cur_accent = lerp_rgb(cur_accent, tgt_acc, k_color);
                for ch in 0..3 {
                    if (tgt_acc[ch] - cur_accent[ch]).abs() < 0.6 {
                        cur_accent[ch] = tgt_acc[ch];
                    }
                }

                let tgt_light = if st.is_light { 1.0 } else { 0.0 };
                cur_light = lerp(cur_light, tgt_light, k_color);
                if (tgt_light - cur_light).abs() < 0.005 {
                    cur_light = tgt_light;
                }

                let tgt_eq = if st.is_playing { 1.0 } else { 0.0 };
                cur_eq_energy = lerp(cur_eq_energy, tgt_eq, 1.0 - (-10.0 * dt).exp());
                if (tgt_eq - cur_eq_energy).abs() < 0.005 {
                    cur_eq_energy = tgt_eq;
                }

                let tgt_expand_a = if hovered && persistent_show {
                    ((cur_h - 86.0) / 30.0).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                cur_expand_a = lerp(cur_expand_a, tgt_expand_a, k_fade);
                if (tgt_expand_a - cur_expand_a).abs() < 0.005 {
                    cur_expand_a = tgt_expand_a;
                }

                let tgt_popup_a =
                    if (!hovered || !persistent_show) && (popup_active || (!persistent_show && latched_notif_mode)) && cur_h >= 48.0
                    {
                        ((cur_h - 46.0) / 14.0).clamp(0.0, 1.0)
                    } else {
                        0.0
                    };
                cur_popup_a = lerp(cur_popup_a, tgt_popup_a, k_fade);
                if (tgt_popup_a - cur_popup_a).abs() < 0.005 {
                    cur_popup_a = tgt_popup_a;
                }

                let tgt_nh = if hovered && showing_notif && !persistent_show {
                    1.0
                } else {
                    0.0
                };
                cur_notif_hover = lerp(cur_notif_hover, tgt_nh, k_hover);
                if (tgt_nh - cur_notif_hover).abs() < 0.005 {
                    cur_notif_hover = tgt_nh;
                }

                let tgt_notif_icon_a =
                    if showing_notif && notif_kind != IslandNotifKind::Track {
                        1.0
                    } else {
                        0.0
                    };
                let k_icon = 1.0 - (-16.0 * dt).exp();
                cur_notif_icon_a = lerp(cur_notif_icon_a, tgt_notif_icon_a, k_icon);
                if (tgt_notif_icon_a - cur_notif_icon_a).abs() < 0.005 {
                    cur_notif_icon_a = tgt_notif_icon_a;
                }

                let mut hover_anim = (tgt_nh - cur_notif_hover).abs() > 0.004;
                for (i, slot) in cur_btn_hover.iter_mut().enumerate().take(5) {
                    let tgt = if hover_btn_idx == Some(i) { 1.0 } else { 0.0 };
                    *slot = lerp(*slot, tgt, k_hover);
                    if (tgt - *slot).abs() < 0.005 {
                        *slot = tgt;
                    } else {
                        hover_anim = true;
                    }
                }
                let tgt_ph = if hover_prog { 1.0 } else { 0.0 };
                cur_prog_hover = lerp(cur_prog_hover, tgt_ph, k_hover);
                if (tgt_ph - cur_prog_hover).abs() < 0.005 {
                    cur_prog_hover = tgt_ph;
                } else {
                    hover_anim = true;
                }
                if cur_like_pop > 0.004 {
                    cur_like_pop *= (-11.0 * dt).exp();
                    hover_anim = true;
                } else {
                    cur_like_pop = 0.0;
                }

                let pill_x_log = (CANVAS_W_LOG - cur_w) * 0.5;
                // Smooth Dynamic Island slide into/out of the top screen bezel:
                // keep the capsule solid while gliding across the top edge and only fade out
                // softly during the final 28% once nearly tucked behind the monitor border.
                let vis_eased = cur_vis * cur_vis * (3.0 - 2.0 * cur_vis);
                let vis_alpha_lin = (cur_vis / 0.28).clamp(0.0, 1.0);
                let vis_alpha = vis_alpha_lin * vis_alpha_lin * (3.0 - 2.0 * vis_alpha_lin);
                let screen_top_y = PILL_TOP - SCREEN_TOP_LOG;
                let hidden_y_log = screen_top_y - cur_h - 6.0;
                let pill_y_log = lerp(hidden_y_log, PILL_TOP, vis_eased);
                let is_expanded = persistent_show && cur_h >= 100.0;

                *CUR_GEOM.lock() = IslandGeom {
                    win_x,
                    win_y,
                    scale,
                    visible: want_visible && cur_vis > 0.01,
                    pill_x: pill_x_log,
                    pill_y: pill_y_log,
                    pill_w: cur_w,
                    pill_h: cur_h,
                    pill_r: cur_r,
                    expanded: is_expanded,
                    notif_active: notif_show,
                    notif_only: standalone_notif,
                    notif_retry_like: notif_show && notif_can_retry,
                    duration_secs: st.duration_secs,
                };

                let title_disp = if showing_notif && !latched_notif_title.is_empty() {
                    latched_notif_title.as_str()
                } else if popup_active && !st.notif_title.is_empty() && !hovered {
                    st.notif_title.as_str()
                } else if st.title.is_empty() {
                    "Nimbus"
                } else {
                    st.title.as_str()
                };
                let sub_disp = if showing_notif && !latched_notif_sub.is_empty() {
                    latched_notif_sub.as_str()
                } else if popup_active && !st.notif_sub.is_empty() && !hovered {
                    st.notif_sub.as_str()
                } else if st.artist.is_empty() {
                    "Ожидание трека"
                } else {
                    st.artist.as_str()
                };
                let compact_target = if compact_lyric_active {
                    lyric_trimmed
                } else {
                    title_disp
                };
                // Expanded hover state always displays the artist name cleanly (never lyrics behind artist).
                let sub_target = sub_disp;

                if want_visible && !visible {
                    compact_fade.snap_to(compact_target);
                    sub_fade.snap_to(sub_target);
                } else {
                    compact_fade.set_target(compact_target);
                    sub_fade.set_target(sub_target);
                }
                let lyric_anim = compact_fade.tick(dt) | sub_fade.tick(dt);

                let animating = (tgt_vis - cur_vis).abs() > 0.004
                    || (tw - cur_w).abs() > 0.1
                    || (th - cur_h).abs() > 0.1
                    || (tr - cur_r).abs() > 0.1
                    || (tgt_light - cur_light).abs() > 0.004
                    || (tgt_eq - cur_eq_energy).abs() > 0.004
                    || (tgt_expand_a - cur_expand_a).abs() > 0.004
                    || (tgt_popup_a - cur_popup_a).abs() > 0.004
                    || (tgt_notif_icon_a - cur_notif_icon_a).abs() > 0.004
                    || (tgt_acc[0] - cur_accent[0]).abs() > 0.5
                    || (tgt_acc[1] - cur_accent[1]).abs() > 0.5
                    || (tgt_acc[2] - cur_accent[2]).abs() > 0.5
                    || hover_anim
                    || lyric_anim
                    || st.is_loading;

                let (cov_dims, cov_arc) = st
                    .cover_rgba
                    .as_ref()
                    .map(|c| ((c.0, c.1), Some(Arc::clone(&c.2))))
                    .unwrap_or(((0, 0), None));
                let cur_sig = RenderSig {
                    track_id: st.track_id,
                    is_playing: st.is_playing,
                    is_loading: st.is_loading,
                    is_liked: st.is_liked,
                    pos_sec: st.position_secs.floor() as i64,
                    accent_rgb: st.accent_rgb,
                    is_light: st.is_light,
                    persistent_show,
                    popup_active,
                    notif_show,
                    notif_seq: st.notif_seq,
                    notif_is_error: st.notif_is_error,
                    notif_kind: st.notif_kind,
                    notif_can_retry: st.notif_can_retry_like,
                    cov_dims,
                    cov_arc,
                    title: st.title.clone(),
                    artist: st.artist.clone(),
                    notif_title: st.notif_title.clone(),
                    notif_sub: st.notif_sub.clone(),
                    show_lyrics: st.show_lyrics,
                    lyric_line: st.lyric_line.clone(),
                    compact_lyric_active,
                };
                let content_changed = cur_sig != last_sig;

                if !needs_redraw && !animating && !content_changed && !(st.is_playing && persistent_show && !showing_notif) && !hovered {
                    if let Some(u) = notif_until {
                        let rem = u.saturating_duration_since(Instant::now()).as_millis() as i64;
                        wait_high_res(timer, rem.clamp(16, 60));
                    } else {
                        wait_high_res(timer, 50);
                    }
                    last_tick = Instant::now();
                    continue;
                }
                last_sig = cur_sig;
                needs_redraw = false;

                buf.fill(0);

                // Theme-blended colors (smooth dark ↔ light transition)
                let bg_base = lerp_rgb([10.0, 11.0, 15.0], [250.0, 251.0, 254.0], cur_light);
                let bg_rgb = if showing_notif && cur_notif_hover > 0.01 {
                    let lift = if cur_light > 0.5 {
                        [242.0, 245.0, 252.0]
                    } else {
                        [22.0, 24.0, 32.0]
                    };
                    rgb_u8(lerp_rgb(bg_base, lift, cur_notif_hover * 0.72))
                } else {
                    rgb_u8(bg_base)
                };
                let bg_alpha = lerp(0.94, 0.95, cur_light);
                let fg_pri = rgb_u8(lerp_rgb([245.0, 247.0, 252.0], [16.0, 20.0, 30.0], cur_light));
                let fg_sub = rgb_u8(lerp_rgb([162.0, 170.0, 190.0], [88.0, 98.0, 120.0], cur_light));
                let fg_muted = rgb_u8(lerp_rgb([116.0, 124.0, 144.0], [122.0, 130.0, 150.0], cur_light));
                let track_bg = rgb_u8(lerp_rgb([255.0, 255.0, 255.0], [15.0, 23.0, 42.0], cur_light));
                let adapted_acc = adapt_accent(cur_accent, cur_light);
                let acc_u = rgb_u8(adapted_acc);

                let px0 = pill_x_log * scale;
                let py0 = pill_y_log * scale;
                let pw_s = cur_w * scale;
                let ph_s = cur_h * scale;
                let pr_s = cur_r * scale;

                // Morph factor 0 (compact) → 1 (expanded)
                let m_exp = ((cur_h - COMPACT_H) / (EXPANDED_H - COMPACT_H)).clamp(0.0, 1.0);
                let m_pop = ((cur_h - COMPACT_H) / (POPUP_H - COMPACT_H)).clamp(0.0, 1.0);

                // Artwork / badge size & position smoothly morphs across all three states
                let cov_sz_log = if cur_h <= POPUP_H {
                    lerp(24.0, 38.0, m_pop)
                } else {
                    lerp(38.0, 44.0, ((cur_h - POPUP_H) / (EXPANDED_H - POPUP_H)).clamp(0.0, 1.0))
                };
                let cov_r_log = if cur_h <= POPUP_H {
                    lerp(6.0, 9.0, m_pop)
                } else {
                    lerp(9.0, 10.5, ((cur_h - POPUP_H) / (EXPANDED_H - POPUP_H)).clamp(0.0, 1.0))
                };
                let cov_x_log = pill_x_log + lerp(9.0, 16.0, m_pop);
                let cov_y_log = pill_y_log
                    + if cur_h <= POPUP_H {
                        (cur_h - cov_sz_log) * 0.5
                    } else {
                        lerp(
                            (POPUP_H - 38.0) * 0.5,
                            14.0,
                            ((cur_h - POPUP_H) / (EXPANDED_H - POPUP_H)).clamp(0.0, 1.0),
                        )
                    };

                let glow_cx = (cov_x_log - pill_x_log + cov_sz_log * 0.5) * scale;
                let glow_cy = (cov_y_log - pill_y_log + cov_sz_log * 0.5) * scale;
                let glow_acc = match (showing_notif, notif_kind) {
                    (true, IslandNotifKind::Error) => ERROR_CORAL_F,
                    (true, IslandNotifKind::Success) => SUCCESS_GREEN_F,
                    (true, IslandNotifKind::Save) => SAVE_BLUE_F,
                    _ => adapted_acc,
                };
                let glow_strength = if showing_notif && notif_kind == IslandNotifKind::Error {
                    lerp(0.16, 0.23, cur_notif_hover)
                } else if showing_notif {
                    lerp(0.12, 0.17, cur_notif_hover)
                } else {
                    lerp(0.11, 0.16, m_exp * cur_eq_energy.max(0.35))
                };

                // 1. Floating glass island surface + shadow + specular rim
                draw_island_surface(
                    buf,
                    max_w,
                    px0,
                    py0,
                    pw_s,
                    ph_s,
                    pr_s,
                    scale,
                    bg_rgb,
                    bg_alpha,
                    glow_acc,
                    cur_light,
                    glow_cx,
                    glow_cy,
                    glow_strength,
                    if hovered { 1.0 } else { 0.0 },
                );

                // 2. Left visual slot: non-overlapping 2-phase crossfade between album cover art
                //    and typed notification badge so old cover art never bleeds through behind an icon.
                let (cover_phase_a, badge_phase_a) = notif_icon_phases(cur_notif_icon_a);
                let badge_kind = if latched_notif_kind != IslandNotifKind::Track {
                    latched_notif_kind
                } else {
                    notif_kind
                };
                let slot_cx = (cov_x_log + cov_sz_log * 0.5) * scale;
                let slot_cy = (cov_y_log + cov_sz_log * 0.5) * scale;
                let slot_r = (cov_sz_log * 0.45) * scale * lerp(0.84, 1.0, badge_phase_a);
                if badge_phase_a > 0.004 {
                    match badge_kind {
                        IslandNotifKind::Error => {
                            draw_alert_badge_sdf(
                                buf,
                                max_w,
                                slot_cx,
                                slot_cy,
                                slot_r,
                                scale,
                                cur_notif_hover,
                                cur_light,
                                badge_phase_a,
                            );
                        }
                        IslandNotifKind::Success => {
                            draw_check_badge_sdf(
                                buf,
                                max_w,
                                slot_cx,
                                slot_cy,
                                slot_r,
                                scale,
                                SUCCESS_GREEN_RGB,
                                badge_phase_a,
                            );
                        }
                        IslandNotifKind::Save => {
                            draw_save_badge_sdf(
                                buf,
                                max_w,
                                slot_cx,
                                slot_cy,
                                slot_r,
                                scale,
                                SAVE_BLUE_RGB,
                                badge_phase_a,
                            );
                        }
                        IslandNotifKind::Info | IslandNotifKind::Track => {
                            draw_info_badge_sdf(
                                buf,
                                max_w,
                                slot_cx,
                                slot_cy,
                                slot_r,
                                scale,
                                acc_u,
                                cur_light,
                                badge_phase_a,
                            );
                        }
                    }
                } else if cover_phase_a > 0.004 {
                    let cs = cov_sz_log * scale * lerp(0.92, 1.0, cover_phase_a);
                    let cx_d = slot_cx - cs * 0.5;
                    let cy_d = slot_cy - cs * 0.5;
                    draw_cover_art(
                        buf,
                        max_w,
                        cx_d,
                        cy_d,
                        cs,
                        cov_r_log * scale,
                        scale,
                        cur_light,
                        st.cover_rgba.as_ref(),
                        acc_u,
                        cover_phase_a,
                    );
                }

                // 3. Right indicator: calm dot / retry arrow during notifications, 4-bar visualizer for music
                let now_s = t0.elapsed().as_secs_f32();
                let eq_right_log = pill_x_log + cur_w - lerp(13.0, 17.0, m_pop);
                let eq_cy_log = cov_y_log + cov_sz_log * 0.5;
                let right_reserve_log = if showing_notif {
                    let ind_cx = (pill_x_log + cur_w - 22.0) * scale;
                    let ind_cy = eq_cy_log * scale;
                    let dot_rgb = match notif_kind {
                        IslandNotifKind::Error => ERROR_CORAL_RGB,
                        IslandNotifKind::Success => SUCCESS_GREEN_RGB,
                        IslandNotifKind::Save => SAVE_BLUE_RGB,
                        IslandNotifKind::Info | IslandNotifKind::Track => acc_u,
                    };
                    if notif_can_retry {
                        if cur_notif_hover > 0.02 {
                            fill_circle(
                                buf,
                                max_w,
                                ind_cx,
                                ind_cy,
                                13.0 * scale,
                                dot_rgb,
                                lerp(0.14, 0.22, cur_light) * cur_notif_hover,
                            );
                        }
                        let retry_rgb = if cur_notif_hover > 0.15 {
                            fg_pri
                        } else {
                            dot_rgb
                        };
                        draw_retry_icon_sdf(
                            buf,
                            max_w,
                            ind_cx,
                            ind_cy,
                            6.4 * scale,
                            scale,
                            retry_rgb,
                            lerp(0.88, 1.0, cur_notif_hover),
                        );
                        42.0
                    } else {
                        draw_status_dot(buf, max_w, ind_cx, ind_cy, scale, dot_rgb, 0.95);
                        36.0
                    }
                } else {
                    let eq_max_h = lerp(15.0, 19.0, m_exp) * scale;
                    draw_visualizer(
                        buf,
                        max_w,
                        eq_right_log * scale,
                        eq_cy_log * scale,
                        scale,
                        now_s,
                        cur_eq_energy,
                        acc_u,
                        fg_sub,
                        eq_max_h,
                    );
                    lerp(13.0, 17.0, m_pop) + (4.0 * 2.8 + 3.0 * 2.8) + 11.0
                };

                // 4. Typography (crossfaded cleanly across compact ↔ popup ↔ expanded and lyric changes)
                let text_x_log = cov_x_log + cov_sz_log + lerp(9.0, 12.0, m_pop);
                let text_w_log = (pill_x_log + cur_w - right_reserve_log - text_x_log).max(24.0);
                let on_light_bg = cur_light > 0.5;

                // Strictly non-overlapping phase switch between compact lyric layer and expanded two-line header.
                let compact_a = if showing_notif || (hovered && persistent_show) || m_pop >= 0.35 {
                    0.0
                } else {
                    ((0.35 - m_pop) / 0.35).clamp(0.0, 1.0)
                };
                let two_line_gate = if showing_notif || m_pop >= 0.45 {
                    1.0
                } else {
                    0.0
                };
                let two_line_a = cur_expand_a.max(cur_popup_a) * two_line_gate;

                if compact_a > 0.02 {
                    let y_base = pill_y_log + (cur_h - 22.0) * 0.5;
                    let e = compact_fade.eased();
                    let (out_txt, _, in_txt, _) = compact_fade.layers();
                    if !out_txt.is_empty() && e < 0.45 {
                        let phase_a = (1.0 - e / 0.45).clamp(0.0, 1.0);
                        scratch.draw(
                            buf,
                            max_w,
                            text_x_log * scale,
                            (y_base - 4.0 * (e / 0.45)) * scale,
                            text_w_log * scale,
                            22.0 * scale,
                            out_txt,
                            scratch.f_compact,
                            fg_pri,
                            compact_a * phase_a,
                            false,
                            on_light_bg,
                        );
                    } else if !in_txt.is_empty() {
                        let phase_a = if out_txt.is_empty() {
                            1.0
                        } else {
                            ((e - 0.45) / 0.55).clamp(0.0, 1.0)
                        };
                        let slide_y = if out_txt.is_empty() {
                            0.0
                        } else {
                            4.5 * (1.0 - phase_a)
                        };
                        scratch.draw(
                            buf,
                            max_w,
                            text_x_log * scale,
                            (y_base + slide_y) * scale,
                            text_w_log * scale,
                            22.0 * scale,
                            in_txt,
                            scratch.f_compact,
                            fg_pri,
                            compact_a * phase_a,
                            false,
                            on_light_bg,
                        );
                    }
                }

                if two_line_a > 0.02 {
                    let hdr_cy_log = cov_y_log + cov_sz_log * 0.5;
                    scratch.draw(
                        buf,
                        max_w,
                        text_x_log * scale,
                        (hdr_cy_log - 19.0) * scale,
                        text_w_log * scale,
                        20.0 * scale,
                        title_disp,
                        scratch.f_title,
                        fg_pri,
                        two_line_a,
                        false,
                        on_light_bg,
                    );
                    let sub_base_a = two_line_a * 0.88;
                    let sub_y_base = hdr_cy_log + 1.0;
                    let e = sub_fade.eased();
                    let (out_txt, _, in_txt, _) = sub_fade.layers();
                    if !out_txt.is_empty() && e < 0.45 {
                        let phase_a = (1.0 - e / 0.45).clamp(0.0, 1.0);
                        scratch.draw(
                            buf,
                            max_w,
                            text_x_log * scale,
                            (sub_y_base - 2.0 * (e / 0.45)) * scale,
                            text_w_log * scale,
                            17.0 * scale,
                            out_txt,
                            scratch.f_sub,
                            fg_sub,
                            sub_base_a * phase_a,
                            false,
                            on_light_bg,
                        );
                    } else if !in_txt.is_empty() {
                        let phase_a = if out_txt.is_empty() {
                            1.0
                        } else {
                            ((e - 0.45) / 0.55).clamp(0.0, 1.0)
                        };
                        let slide_y = if out_txt.is_empty() {
                            0.0
                        } else {
                            3.0 * (1.0 - phase_a)
                        };
                        scratch.draw(
                            buf,
                            max_w,
                            text_x_log * scale,
                            (sub_y_base + slide_y) * scale,
                            text_w_log * scale,
                            17.0 * scale,
                            in_txt,
                            scratch.f_sub,
                            fg_sub,
                            sub_base_a * phase_a,
                            false,
                            on_light_bg,
                        );
                    }
                }

                // 5. Expanded card: interactive sleek progress bar + timestamps + balanced controls
                if cur_expand_a > 0.02 && cur_h >= 96.0 {
                    let lay = ExpandedLayout::for_size(cur_w, cur_h);
                    let pressed_btn = (*PRESSED_HIT.lock()).and_then(IslandHit::button_index);
                    let prog = if st.is_loading {
                        0.0
                    } else if st.duration_secs > 0.1 {
                        (st.position_secs / st.duration_secs).clamp(0.0, 1.0) as f32
                    } else {
                        0.0
                    };

                    // Left / right time labels flanking the progress bar
                    let t_cur = if st.is_loading {
                        "0:00".to_string()
                    } else {
                        fmt_time(st.position_secs)
                    };
                    let t_tot = if st.duration_secs > 0.1 {
                        fmt_time(st.duration_secs)
                    } else {
                        "0:00".to_string()
                    };
                    let time_y = (pill_y_log + lay.prog_cy - 8.5) * scale;
                    let time_h = 17.0 * scale;
                    scratch.draw(
                        buf,
                        max_w,
                        (pill_x_log + 14.0) * scale,
                        time_y,
                        36.0 * scale,
                        time_h,
                        &t_cur,
                        scratch.f_time,
                        fg_muted,
                        cur_expand_a,
                        false,
                        on_light_bg,
                    );
                    scratch.draw(
                        buf,
                        max_w,
                        (pill_x_log + cur_w - 50.0) * scale,
                        time_y,
                        36.0 * scale,
                        time_h,
                        &t_tot,
                        scratch.f_time,
                        fg_muted,
                        cur_expand_a,
                        true,
                        on_light_bg,
                    );

                    // Sleek capsule progress bar (4px -> 6px on hover, gradient fill + tip glow + tooltip)
                    let bar_h = lerp(4.0, 6.0, cur_prog_hover) * scale;
                    let bar_x = (pill_x_log + lay.prog_x) * scale;
                    let bar_w = lay.prog_w * scale;
                    let bar_cy = (pill_y_log + lay.prog_cy) * scale;
                    let bar_y = bar_cy - bar_h * 0.5;
                    fill_rounded_rect(
                        buf,
                        max_w,
                        bar_x,
                        bar_y,
                        bar_w,
                        bar_h,
                        bar_h * 0.5,
                        track_bg,
                        lerp(0.18, 0.13, cur_light) * cur_expand_a,
                    );
                    if st.is_loading {
                        // Delicate loading shimmer sweeping smoothly along the capsule
                        let shim_w = (bar_w * 0.34).max(20.0 * scale);
                        let phase = (now_s * 0.95).fract();
                        let shim_x = bar_x + (bar_w + shim_w) * phase - shim_w;
                        let cl_x0 = shim_x.max(bar_x);
                        let cl_x1 = (shim_x + shim_w).min(bar_x + bar_w);
                        if cl_x1 > cl_x0 + 1.0 {
                            fill_rounded_rect_gradient_h(
                                buf,
                                max_w,
                                cl_x0,
                                bar_y,
                                cl_x1 - cl_x0,
                                bar_h,
                                bar_h * 0.5,
                                acc_u,
                                fg_pri,
                                0.55 * cur_expand_a,
                            );
                        }
                    } else if prog > 0.004 {
                        let fill_w = (bar_w * prog).max(bar_h);
                        let muted_acc = rgb_u8(lerp_rgb(
                            [acc_u[0] as f32, acc_u[1] as f32, acc_u[2] as f32],
                            [fg_sub[0] as f32, fg_sub[1] as f32, fg_sub[2] as f32],
                            0.28,
                        ));
                        let tip_col = rgb_u8(lerp_rgb(
                            [acc_u[0] as f32, acc_u[1] as f32, acc_u[2] as f32],
                            [fg_pri[0] as f32, fg_pri[1] as f32, fg_pri[2] as f32],
                            if cur_light > 0.5 { 0.12 } else { 0.68 },
                        ));
                        // Soft glow halo on leading progress tip
                        let tip_x = bar_x + fill_w;
                        fill_circle(
                            buf,
                            max_w,
                            tip_x,
                            bar_cy,
                            lerp(7.5, 10.5, cur_prog_hover) * scale,
                            tip_col,
                            lerp(0.18, 0.28, cur_prog_hover) * cur_expand_a,
                        );
                        fill_rounded_rect_gradient_h(
                            buf,
                            max_w,
                            bar_x,
                            bar_y,
                            fill_w,
                            bar_h,
                            bar_h * 0.5,
                            muted_acc,
                            tip_col,
                            0.98 * cur_expand_a,
                        );
                    }
                    // Tactile scrub knob dot + floating time tooltip on hover
                    if cur_prog_hover > 0.02 && st.duration_secs > 0.1 && !st.is_loading {
                        let knob_x = bar_x + bar_w * prog;
                        fill_circle(
                            buf,
                            max_w,
                            knob_x,
                            bar_cy,
                            5.6 * scale * cur_prog_hover,
                            fg_pri,
                            cur_prog_hover * cur_expand_a,
                        );
                        if hover_prog {
                            let tip_secs = hover_prog_frac * st.duration_secs;
                            let tip_txt = fmt_time(tip_secs);
                            let tt_w = 40.0 * scale;
                            let tt_h = 18.0 * scale;
                            let tt_x = (bar_x + bar_w * hover_prog_frac as f32 - tt_w * 0.5)
                                .clamp(bar_x, (bar_x + bar_w - tt_w).max(bar_x));
                            let tt_y = bar_cy - 26.0 * scale;
                            let tt_bg = if cur_light > 0.5 { [20, 24, 34] } else { [24, 28, 40] };
                            fill_rounded_rect(
                                buf,
                                max_w,
                                tt_x,
                                tt_y,
                                tt_w,
                                tt_h,
                                6.0 * scale,
                                tt_bg,
                                0.94 * cur_prog_hover * cur_expand_a,
                            );
                            scratch.draw(
                                buf,
                                max_w,
                                tt_x + 4.0 * scale,
                                tt_y + 1.0 * scale,
                                tt_w - 8.0 * scale,
                                tt_h - 2.0 * scale,
                                &tip_txt,
                                scratch.f_time,
                                [246, 248, 255],
                                cur_prog_hover * cur_expand_a,
                                true,
                                false,
                            );
                        }
                    }

                    // Transport buttons row: Heart | Prev | Play/Pause (34×34) | Next | Open App
                    let by_s = (pill_y_log + lay.btn_cy) * scale;
                    let hover_bg = if cur_light > 0.5 { [15, 23, 42] } else { [255, 255, 255] };
                    let hover_a = lerp(0.13, 0.09, cur_light);

                    for (idx, bx_log) in lay.btn_xs.iter().enumerate() {
                        if idx == 2 {
                            continue;
                        }
                        let is_pressed = pressed_btn == Some(idx);
                        // Ensure every button hit circle carries guaranteed non-zero alpha (>= 3/255)
                        // so UpdateLayeredWindow never treats gaps between thin icon strokes as click-through.
                        let fill_a = if is_pressed {
                            (hover_a * 1.6).max(0.02)
                        } else if cur_btn_hover[idx] > 0.01 {
                            (hover_a * cur_btn_hover[idx] * cur_expand_a).max(0.012)
                        } else {
                            0.012
                        };
                        fill_circle(
                            buf,
                            max_w,
                            (pill_x_log + bx_log) * scale,
                            by_s,
                            16.0 * scale,
                            hover_bg,
                            fill_a,
                        );
                    }

                    // [0] Heart (with tactile pop when liked; r=9.2 matches ~11px skip/pause icon height)
                    let heart_r = (9.2 + cur_like_pop * 1.8) * scale;
                    let heart_rgb = if st.is_liked { [255, 55, 95] } else { fg_sub };
                    draw_heart_sdf(
                        buf,
                        max_w,
                        (pill_x_log + lay.btn_xs[0]) * scale,
                        by_s,
                        heart_r,
                        scale,
                        heart_rgb,
                        st.is_liked,
                        cur_expand_a * lerp(0.88, 1.0, cur_btn_hover[0].max(st.is_liked as u8 as f32)),
                    );

                    // [1] Previous
                    draw_skip_sdf(
                        buf,
                        max_w,
                        (pill_x_log + lay.btn_xs[1]) * scale,
                        by_s,
                        scale,
                        false,
                        fg_pri,
                        cur_expand_a * lerp(0.86, 1.0, cur_btn_hover[1]),
                    );

                    // [2] Elevated Play / Pause circle (34×34 logical)
                    let play_press_mul = if pressed_btn == Some(2) { 0.92 } else { 1.0 };
                    let play_r = lerp(17.0, 18.2, cur_btn_hover[2]) * play_press_mul * scale;
                    let play_cx = (pill_x_log + lay.btn_xs[2]) * scale;
                    // Subtle soft drop shadow under button
                    fill_circle(
                        buf,
                        max_w,
                        play_cx,
                        by_s + 1.5 * scale,
                        play_r,
                        if cur_light > 0.5 { [15, 23, 42] } else { [0, 0, 0] },
                        lerp(0.28, 0.14, cur_light) * cur_expand_a,
                    );
                    fill_circle(buf, max_w, play_cx, by_s, play_r, fg_pri, 0.97 * cur_expand_a);
                    if st.is_playing {
                        let bw = 3.2 * scale;
                        let bh = 11.4 * scale;
                        let gap = 3.6 * scale;
                        fill_rounded_rect(
                            buf,
                            max_w,
                            play_cx - gap * 0.5 - bw,
                            by_s - bh * 0.5,
                            bw,
                            bh,
                            bw * 0.5,
                            bg_rgb,
                            cur_expand_a,
                        );
                        fill_rounded_rect(
                            buf,
                            max_w,
                            play_cx + gap * 0.5,
                            by_s - bh * 0.5,
                            bw,
                            bh,
                            bw * 0.5,
                            bg_rgb,
                            cur_expand_a,
                        );
                    } else {
                        draw_play_sdf(buf, max_w, play_cx, by_s, 6.4 * scale, bg_rgb, cur_expand_a);
                    }

                    // [3] Next
                    draw_skip_sdf(
                        buf,
                        max_w,
                        (pill_x_log + lay.btn_xs[3]) * scale,
                        by_s,
                        scale,
                        true,
                        fg_pri,
                        cur_expand_a * lerp(0.86, 1.0, cur_btn_hover[3]),
                    );

                    // [4] Open main app (`↗`)
                    draw_open_icon(
                        buf,
                        max_w,
                        (pill_x_log + lay.btn_xs[4]) * scale,
                        by_s,
                        scale,
                        if cur_btn_hover[4] > 0.2 { fg_pri } else { fg_sub },
                        cur_expand_a * lerp(0.75, 1.0, cur_btn_hover[4]),
                    );
                }

                let dst_pt = POINT { x: win_x, y: win_y };
                let dst_sz = SIZE {
                    cx: max_w as i32,
                    cy: max_h as i32,
                };
                let src_pt = POINT { x: 0, y: 0 };
                let blend = BLENDFUNCTION {
                    BlendOp: AC_SRC_OVER as u8,
                    BlendFlags: 0,
                    SourceConstantAlpha: (vis_alpha * 255.0).round().clamp(0.0, 255.0) as u8,
                    AlphaFormat: AC_SRC_ALPHA as u8,
                };
                UpdateLayeredWindow(
                    hwnd,
                    screen_dc,
                    &dst_pt,
                    &dst_sz,
                    mem_dc,
                    &src_pt,
                    0,
                    &blend,
                    ULW_ALPHA,
                );
                if !visible {
                    ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                    SetWindowPos(
                        hwnd,
                        HWND_TOPMOST,
                        0,
                        0,
                        0,
                        0,
                        SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                    );
                    visible = true;
                    CUR_GEOM.lock().visible = true;
                }

                if animating || hovered || (st.is_playing && persistent_show && !showing_notif) {
                    let work_100ns = (frame_start.elapsed().as_nanos() / 100) as i64;
                    let rem_100ns = (active_frame_100ns - work_100ns).max(10_000);
                    wait_high_res_100ns(timer, rem_100ns); // locked to native monitor refresh rate
                } else if let Some(u) = notif_until {
                    let rem = u.saturating_duration_since(Instant::now()).as_millis() as i64;
                    wait_high_res(timer, rem.clamp(16, 60));
                } else {
                    wait_high_res(timer, 150);
                }
            }

            #[allow(unreachable_code)]
            {
                if !timer.is_null() {
                    CloseHandle(timer);
                }
                drop(scratch);
                SelectObject(mem_dc, old_bm);
                DeleteObject(hbm);
                DeleteDC(mem_dc);
                ReleaseDC(std::ptr::null_mut(), screen_dc);
            }
        }
    }
}

#[cfg(target_os = "windows")]
fn win32_island_loop(state: SharedIslandState, audio: Arc<AudioEngine>) {
    win_impl::run(state, audio);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn expanded_geom() -> IslandGeom {
        IslandGeom {
            win_x: 758,
            win_y: 0,
            scale: 1.5,
            visible: true,
            pill_x: 20.0,
            pill_y: 8.0,
            pill_w: 364.0,
            pill_h: 130.0,
            pill_r: 28.0,
            expanded: true,
            notif_active: false,
            notif_only: false,
            notif_retry_like: false,
            duration_secs: 200.0,
        }
    }

    #[test]
    fn lparam_signed_unpacking_supports_negative_coords() {
        let lp_neg = ((-120i16 as u16) as isize) | (((-45i16 as u16) as isize) << 16);
        assert_eq!(get_x_lparam(lp_neg), -120);
        assert_eq!(get_y_lparam(lp_neg), -45);

        let lp_pos = (420isize) | (115isize << 16);
        assert_eq!(get_x_lparam(lp_pos), 420);
        assert_eq!(get_y_lparam(lp_pos), 115);
    }

    #[test]
    fn expanded_button_hit_rects_have_no_dead_zones_or_false_open() {
        let g = expanded_geom();
        let lay = ExpandedLayout::for_size(g.pill_w, g.pill_h);
        assert!((lay.prog_cy - 72.0).abs() < 0.01);
        assert!((lay.btn_cy - 99.0).abs() < 0.01);

        // Exact centers hit the right buttons
        assert_eq!(hit_test_island(&g, lay.btn_xs[0], lay.btn_cy), Some(IslandHit::Like));
        assert_eq!(hit_test_island(&g, lay.btn_xs[1], lay.btn_cy), Some(IslandHit::Prev));
        assert_eq!(hit_test_island(&g, lay.btn_xs[2], lay.btn_cy), Some(IslandHit::PlayPause));
        assert_eq!(hit_test_island(&g, lay.btn_xs[3], lay.btn_cy), Some(IslandHit::Next));
        assert_eq!(hit_test_island(&g, lay.btn_xs[4], lay.btn_cy), Some(IslandHit::OpenMain));

        // Former dead zones between Prev/Play and Play/Next stay on transport buttons (never OpenMain)
        let mid_prev_play = (lay.btn_xs[1] + lay.btn_xs[2]) * 0.5;
        let mid_play_next = (lay.btn_xs[2] + lay.btn_xs[3]) * 0.5;
        assert_eq!(hit_test_island(&g, mid_prev_play - 1.0, lay.btn_cy), Some(IslandHit::Prev));
        assert_eq!(hit_test_island(&g, mid_prev_play + 1.0, lay.btn_cy), Some(IslandHit::PlayPause));
        assert_eq!(hit_test_island(&g, mid_play_next - 1.0, lay.btn_cy), Some(IslandHit::PlayPause));
        assert_eq!(hit_test_island(&g, mid_play_next + 1.0, lay.btn_cy), Some(IslandHit::Next));

        // Empty margin between Like and Prev does not steal focus by opening main
        assert_eq!(hit_test_island(&g, 85.0, lay.btn_cy), None);

        // Progress bar seeks proportionally
        assert_eq!(
            hit_test_island(&g, lay.prog_x + lay.prog_w * 0.5, lay.prog_cy),
            Some(IslandHit::Seek(100.0))
        );

        // Header opens main window
        assert_eq!(hit_test_island(&g, 120.0, 28.0), Some(IslandHit::OpenMain));
    }

    #[test]
    fn expanding_layout_stays_inside_pill_and_release_tolerates_jitter() {
        let mut g = expanded_geom();
        g.pill_h = 104.0;
        let lay = ExpandedLayout::for_size(g.pill_w, g.pill_h);
        // Button bottom stays inside opaque pill height (46 + 27 = 73, 73 + 18 = 91 <= 104)
        assert!(lay.btn_cy + 18.0 <= g.pill_h);
        assert_eq!(hit_test_island(&g, lay.btn_xs[2], lay.btn_cy), Some(IslandHit::PlayPause));

        // Slight pointer drift during rapid click / resize still confirms latched button
        assert!(hit_matches_release(
            &g,
            IslandHit::PlayPause,
            lay.btn_xs[2] + 18.0,
            lay.btn_cy - 12.0
        ));
        // Dragging far away cancels click
        assert!(!hit_matches_release(&g, IslandHit::PlayPause, 10.0, 10.0));
    }

    #[test]
    fn is_inside_pill_geom_respects_visibility_scale_and_origin() {
        let mut g = expanded_geom();
        // Pill starts at win_x + pill_x * scale = 758 + 30 = 788, win_y + pill_y * scale = 12
        // Center is around (788 + 182*1.5, 12 + 65*1.5) = (1061, 109)
        assert!(is_inside_pill_geom(&g, 1061, 109, 4.0));
        assert!(!is_inside_pill_geom(&g, 700, 109, 4.0));
        assert!(!is_inside_pill_geom(&g, 1061, 400, 4.0));
        g.visible = false;
        assert!(!is_inside_pill_geom(&g, 1061, 109, 4.0));
    }

    #[test]
    fn command_queue_preserves_rapid_clicks_in_fifo_order() {
        let mut st = IslandState::default();
        st.push_command(IslandCommand::ToggleLike);
        st.push_command(IslandCommand::ToggleLike);
        st.push_command(IslandCommand::Prev);
        st.push_command(IslandCommand::TogglePlayPause);
        st.push_command(IslandCommand::Next);
        assert!(st.pending_toggle_like);
        assert!(!st.pending_open_main);

        let drained = st.drain_commands();
        assert_eq!(
            drained,
            vec![
                IslandCommand::ToggleLike,
                IslandCommand::ToggleLike,
                IslandCommand::Prev,
                IslandCommand::TogglePlayPause,
                IslandCommand::Next,
            ]
        );
        assert!(!st.pending_toggle_like);
        assert!(st.pending_commands.is_empty());
    }

    #[test]
    fn lyric_crossfade_transitions_smoothly_and_clears_previous() {
        let mut cf = LyricCrossfade::new();
        assert!(!cf.is_animating());

        assert!(cf.set_target("First line"));
        assert!(cf.is_animating());
        let (out_t, out_a, in_t, in_a) = cf.layers();
        assert_eq!(out_t, "");
        assert_eq!(out_a, 0.0);
        assert_eq!(in_t, "First line");
        assert_eq!(in_a, 0.0);

        // Mid-transition cubic ease-out is strictly between 0 and 1 and ahead of linear.
        assert!(cf.tick(0.125));
        let e = cf.eased();
        assert!(e > 0.5 && e < 1.0);

        // Switching to the same line is a no-op.
        assert!(!cf.set_target("First line"));

        // Switching mid-fade preserves active outgoing text and settles after DURATION_SECS.
        assert!(cf.set_target("Second line"));
        let (out_t, out_a, in_t, _) = cf.layers();
        assert_eq!(out_t, "First line");
        assert!((out_a - 1.0).abs() < 1e-4);
        assert_eq!(in_t, "Second line");

        assert!(!cf.tick(LyricCrossfade::DURATION_SECS));
        assert!(!cf.is_animating());
        assert_eq!(cf.layers(), ("", 0.0, "Second line", 1.0));
    }

    #[test]
    fn live_audio_overlay_updates_playback_and_clears_stale_cover_and_lyric() {
        let mut st = IslandState {
            track_id: 1,
            title: "Old Track".into(),
            artist: "Old Artist".into(),
            lyric_line: "Stale lyric".into(),
            cover_rgba: Some((1, 1, Arc::new(vec![0, 0, 0, 255]))),
            ..IslandState::default()
        };
        let mut had_live = false;

        // Same track: updates live playback fields without clearing cover or lyric.
        let same = LiveAudioSample {
            is_playing: true,
            position_secs: 42.5,
            duration_secs: 180.0,
            track_id: 1,
            title: "Old Track".into(),
            artist: "Old Artist".into(),
            artwork_url: String::new(),
        };
        assert!(!overlay_live_audio(&mut st, &same, &mut had_live));
        assert!(st.is_playing);
        assert!((st.position_secs - 42.5).abs() < 1e-6);
        assert!(st.cover_rgba.is_some());
        assert_eq!(st.lyric_line, "Stale lyric");

        // Track switch: immediately clears stale cover and stale lyric line.
        let next = LiveAudioSample {
            is_playing: true,
            position_secs: 0.2,
            duration_secs: 210.0,
            track_id: 2,
            title: "New Track".into(),
            artist: "New Artist".into(),
            artwork_url: "https://example.com/art.jpg".into(),
        };
        assert!(overlay_live_audio(&mut st, &next, &mut had_live));
        assert_eq!(st.track_id, 2);
        assert_eq!(st.title, "New Track");
        assert_eq!(st.artist, "New Artist");
        assert!(st.cover_rgba.is_none());
        assert!(st.lyric_line.is_empty());
    }

    #[test]
    fn island_shadow_margin_decays_to_zero_before_bitmap_edges() {
        let sh_amb_off = 5.5_f32;
        let sh_amb_sig = 8.5_f32;
        let inv_amb_sig2 = 1.0 / (2.0 * sh_amb_sig * sh_amb_sig);
        let pad_x = 34.0_f32;
        let pad_top = 28.0_f32;
        let pad_bot = 38.0_f32;
        let sh_amb_a_dark = 0.42_f32;
        let a_side = (-pad_x * pad_x * inv_amb_sig2).exp() * sh_amb_a_dark;
        let d_top = pad_top + sh_amb_off;
        let a_top = (-d_top * d_top * inv_amb_sig2).exp() * sh_amb_a_dark;
        let d_bot = pad_bot - sh_amb_off;
        let a_bot = (-d_bot * d_bot * inv_amb_sig2).exp() * sh_amb_a_dark;
        assert!(a_side < 0.002, "left/right shadow edge alpha too high: {a_side}");
        assert!(a_top < 0.002, "top shadow edge alpha too high: {a_top}");
        assert!(a_bot < 0.002, "bottom shadow edge alpha too high: {a_bot}");
    }

    #[test]
    fn notif_icon_phases_never_overlap() {
        assert_eq!(notif_icon_phases(0.0), (1.0, 0.0));
        assert_eq!(notif_icon_phases(1.0), (0.0, 1.0));
        // Dead-band midpoint: neither cover nor badge drawn simultaneously
        assert_eq!(notif_icon_phases(0.5), (0.0, 0.0));
        for i in 0..=100 {
            let (cov_a, badge_a) = notif_icon_phases(i as f32 / 100.0);
            assert!(
                cov_a == 0.0 || badge_a == 0.0,
                "cover ({cov_a}) and badge ({badge_a}) must not overlap at step {i}"
            );
        }
    }
}
