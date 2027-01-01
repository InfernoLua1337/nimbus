use crate::app::NimbusGpuiApp;
use crate::assets::{GOLOS_BOLD, GOLOS_MEDIUM, GOLOS_REGULAR, GOLOS_SEMIBOLD, icon_svg};
use crate::quote_card::{self, QuoteCardRequest};
use crate::text_input::{ActiveTextField, TextInputState, render_parts};
use crate::theme::{GpuiPalette, rgba_u8};
use crate::views::shell::{estimate_lyric_line_height, render_lyric_line_with_adlibs};
use crate::views::{
    action_pill, artwork_box, format_time_ms, format_time_secs, icon_btn,
    section_card, sliding_pill_bar, text_box_display,
};
use gpui::{
    AnyElement, ClickEvent, Context, ElementId, FontWeight, MouseButton,
    MouseDownEvent, MouseMoveEvent, SharedString, div, linear_color_stop, linear_gradient,
    point, prelude::*, px, uniform_list,
};
use parking_lot::Mutex;
use rc_audio::{
    DspConfig, DspPreset, ExportProgress, PlaybackSnapshot, SnippetFormat, SnippetLyricLine,
    SnippetLyricWord, VideoExportRequest, copy_file_to_clipboard_hdrop, download_ffmpeg_to_dir,
    export_video_snippet, find_ffmpeg, reveal_in_explorer,
};
use rc_core::{
    PRESET_BLOCK_TAGS, PlaylistImportReport, Track, TrackLyrics, WaveCharacter, WaveLanguage,
    WaveMood,
};
use rc_ui_core::i18n::loc;
use std::cell::Cell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

const MAX_QUOTE_LINES: usize = 4;
const KARAOKE_COMMENT_MIN_DISPLAY: Duration = Duration::from_millis(4800);
const KARAOKE_COMMENT_COOLDOWN: Duration = Duration::from_millis(450);

/// Pure neutral translucent fill (`white` alpha on dark, `black` alpha on light) so Karaoke
/// plates/pills melt naturally into any cover palette without grey/purple casts.
#[inline]
fn neutral_tint(is_light: bool, dark_a: u8, light_a: u8) -> gpui::Rgba {
    if is_light {
        rgba_u8(10, 12, 18, light_a)
    } else {
        rgba_u8(255, 255, 255, dark_a)
    }
}

/// Self-contained transient UI state for overlays, Karaoke quote selection, floating comments,
/// offset expander, and unified open/close animations (keeps `NimbusGpuiApp` untouched).
struct OverlayUiState {
    last_tick: Instant,
    // Karaoke offset expander
    offset_expanded: bool,
    offset_anim: f32,
    // Karaoke quote card selection
    quote_mode: bool,
    quote_track_id: u64,
    quote_range: Option<(usize, usize)>,
    quote_anchor: Option<usize>,
    quote_bar_anim: f32,
    quote_busy: bool,
    // Karaoke floating comment hold & cooldown
    kar_cm_track_id: u64,
    kar_cm_active: Option<rc_core::TrackComment>,
    kar_cm_shown_at: Option<Instant>,
    kar_cm_cooldown_until: Option<Instant>,
    kar_cm_alpha: f32,
    kar_cm_y: f32,
    // Unified overlay open/close animations (0.0 ..= 1.0)
    atp_was_open: bool,
    atp_anim: f32,
    atp_closing_track: Option<rc_core::Track>,
    cmd_anim: f32,
    auth_diag_anim: f32,
    hud_anim: f32,
    import_anim: f32,
    import_closing: Option<PlaylistImportReport>,
    fx_anim: f32,
    wave_tune_anim: f32,
    snippet_anim: f32,
    snippet_closing: Option<SnippetModalRequest>,
    jam_anim: f32,
    whats_new_anim: f32,
    whats_new_closing: Option<(rc_core::AppReleaseInfo, bool)>,
    // Async notifications produced by background quote card / video snippet jobs
    pending_toasts: Vec<(String, rc_ui_core::hub::ToastKind)>,
}

/// Request state for the Video Snippet Export modal (`1080×1920` 9:16 or `1080×1080` 1:1 MP4 60fps).
#[derive(Clone, Debug)]
pub struct SnippetModalRequest {
    pub track: Track,
    pub start_ms: u64,
    pub end_ms: u64,
    pub from_karaoke: bool,
    pub format: SnippetFormat,
    pub apply_fx: bool,
    /// Full track lyrics (with user sync offset and optional word-level ELRC timings) so
    /// shifting `start_ms` / `end_ms` in the modal always keeps lyrics & context lines in sync.
    pub lyrics_source: Option<Arc<TrackLyrics>>,
    pub accent_rgb: [u8; 3],
    pub cover_bytes: Option<Vec<u8>>,
}

#[derive(Default)]
struct SnippetJobState {
    busy: bool,
    downloading_ffmpeg: bool,
    progress: f32,
    status: String,
    error: Option<String>,
    output_path: Option<PathBuf>,
    cancel: Option<Arc<AtomicBool>>,
    ffmpeg_path: Option<PathBuf>,
    ffmpeg_checked: bool,
}

static SNIPPET_JOB: LazyLock<Mutex<SnippetJobState>> =
    LazyLock::new(|| Mutex::new(SnippetJobState::default()));

impl Default for OverlayUiState {
    fn default() -> Self {
        Self {
            last_tick: Instant::now(),
            offset_expanded: false,
            offset_anim: 0.0,
            quote_mode: false,
            quote_track_id: 0,
            quote_range: None,
            quote_anchor: None,
            quote_bar_anim: 0.0,
            quote_busy: false,
            kar_cm_track_id: 0,
            kar_cm_active: None,
            kar_cm_shown_at: None,
            kar_cm_cooldown_until: None,
            kar_cm_alpha: 0.0,
            kar_cm_y: 0.0,
            atp_was_open: false,
            atp_anim: 0.0,
            atp_closing_track: None,
            cmd_anim: 0.0,
            auth_diag_anim: 0.0,
            hud_anim: 0.0,
            import_anim: 0.0,
            import_closing: None,
            fx_anim: 0.0,
            wave_tune_anim: 0.0,
            snippet_anim: 0.0,
            snippet_closing: None,
            jam_anim: 0.0,
            whats_new_anim: 0.0,
            whats_new_closing: None,
            pending_toasts: Vec::new(),
        }
    }
}

static OVERLAY_UI: LazyLock<Mutex<OverlayUiState>> =
    LazyLock::new(|| Mutex::new(OverlayUiState::default()));
static ANIM_TICK_SCHEDULED: AtomicBool = AtomicBool::new(false);

#[inline]
fn ease_out_cubic(t: f32) -> f32 {
    let inv = 1.0 - t.clamp(0.0, 1.0);
    1.0 - inv * inv * inv
}

#[inline]
fn ease_out_quint(t: f32) -> f32 {
    let inv = 1.0 - t.clamp(0.0, 1.0);
    let inv2 = inv * inv;
    1.0 - inv2 * inv2 * inv
}

#[inline]
fn ease_out_expo(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    if t >= 0.999 {
        1.0
    } else {
        1.0 - 2.0_f32.powf(-10.0 * t)
    }
}

#[inline]
fn ease_in_out_cubic(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    if t < 0.5 {
        4.0 * t * t * t
    } else {
        1.0 - (-2.0 * t + 2.0).powi(3) * 0.5
    }
}

#[inline]
fn stagger_progress(elapsed_s: f32, delay_s: f32, dur_s: f32) -> f32 {
    if dur_s <= 0.0001 {
        return 1.0;
    }
    ease_out_quint(((elapsed_s - delay_s) / dur_s).clamp(0.0, 1.0))
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum JamFlowPhase {
    Idle,
    Creating {
        started_at: Instant,
    },
    Joining {
        code: String,
        started_at: Instant,
    },
    EnteringRoom {
        started_at: Instant,
        is_create: bool,
        room_code: String,
    },
}

const JAM_PENDING_TIMEOUT: Duration = Duration::from_secs(14);
const JAM_ENTER_ANIM_SECS: f32 = 0.78;
const JAM_ENTER_BADGE_SECS: f32 = 2.15;
const JAM_BLOOM_SECS: f32 = 0.72;
const JAM_CHROME_BLOOM_SECS: f32 = 0.82;
const JAM_SHAKE_SECS: f32 = 0.42;
const JAM_RIM_FLASH_SECS: f32 = 0.62;
const JAM_MEMBER_ENTER_SECS: f32 = 0.92;

struct JamAnimState {
    phase: JamFlowPhase,
    was_in_room: bool,
    last_room_code: Option<String>,
    last_error_seq: u64,
    last_code_input: String,
    error_shake_at: Option<Instant>,
    inline_error: Option<String>,
    guest_perm_anim: f32,
    form_swap_anim: f32,
    strip_anim: f32,
    last_strip_text: String,
    last_strip_is_host: bool,
    last_strip_local_paused: bool,
    chrome_bloom_at: Option<Instant>,
    member_room_code: Option<String>,
    member_seen_at: HashMap<u64, Instant>,
    members_initialized: bool,
    is_popover_open: bool,
}

impl Default for JamAnimState {
    fn default() -> Self {
        Self {
            phase: JamFlowPhase::Idle,
            was_in_room: false,
            last_room_code: None,
            last_error_seq: 0,
            last_code_input: String::new(),
            error_shake_at: None,
            inline_error: None,
            guest_perm_anim: 1.0,
            form_swap_anim: 0.0,
            strip_anim: 0.0,
            last_strip_text: String::new(),
            last_strip_is_host: false,
            last_strip_local_paused: false,
            chrome_bloom_at: None,
            member_room_code: None,
            member_seen_at: HashMap::new(),
            members_initialized: false,
            is_popover_open: false,
        }
    }
}

static JAM_UI: LazyLock<Mutex<JamAnimState>> = LazyLock::new(|| Mutex::new(JamAnimState::default()));

/// Signals that the user initiated Jam room creation (starts the broadcast-ring animation).
pub fn notify_jam_creating() {
    let mut st = JAM_UI.lock();
    st.phase = JamFlowPhase::Creating {
        started_at: Instant::now(),
    };
    st.inline_error = None;
    st.error_shake_at = None;
    st.form_swap_anim = 0.0;
}

/// Signals that the user initiated joining a Jam room by code (starts the tuning-in animation).
pub fn notify_jam_joining(raw_code: &str) {
    let code = raw_code.trim().to_ascii_uppercase();
    if code.is_empty() {
        let mut st = JAM_UI.lock();
        st.error_shake_at = Some(Instant::now());
        st.inline_error = Some(loc("Enter a room code", "Введите код комнаты").to_string());
        return;
    }
    let mut st = JAM_UI.lock();
    st.phase = JamFlowPhase::Joining {
        code,
        started_at: Instant::now(),
    };
    st.inline_error = None;
    st.error_shake_at = None;
    st.form_swap_anim = 0.0;
}

/// Clears any pending Jam create/join animation cleanly (e.g. Cancel button).
pub fn cancel_jam_pending() {
    let mut st = JAM_UI.lock();
    if matches!(
        st.phase,
        JamFlowPhase::Creating { .. } | JamFlowPhase::Joining { .. }
    ) {
        st.phase = JamFlowPhase::Idle;
        st.form_swap_anim = 0.0;
    }
}

/// Returns `(is_pending, is_joining)` for chrome widgets such as the topbar Jam button.
pub fn jam_pending_kind() -> (bool, bool) {
    let st = JAM_UI.lock();
    match st.phase {
        JamFlowPhase::Creating { .. } => (true, false),
        JamFlowPhase::Joining { .. } => (true, true),
        JamFlowPhase::Idle | JamFlowPhase::EnteringRoom { .. } => (false, false),
    }
}

/// Returns `(strip_anim, chrome_bloom_0_to_1, last_text, last_is_host, last_local_paused)`
/// so the top bar live dot and floating deck Jam status strip animate smoothly.
pub fn jam_chrome_state() -> (f32, f32, String, bool, bool) {
    let st = JAM_UI.lock();
    let bloom = st
        .chrome_bloom_at
        .map(|at| {
            let t = at.elapsed().as_secs_f32() / JAM_CHROME_BLOOM_SECS;
            if t >= 1.0 { 0.0 } else { 1.0 - t }
        })
        .unwrap_or(0.0);
    (
        st.strip_anim,
        bloom,
        st.last_strip_text.clone(),
        st.last_strip_is_host,
        st.last_strip_local_paused,
    )
}

/// Advances the Jam animation state machine once per frame from `app.rs`.
/// Returns `true` if a smooth high-Hz animation frame is currently needed.
pub fn step_jam_anim(app: &NimbusGpuiApp, dt_s: f32, anim_on: bool) -> bool {
    let mut st = JAM_UI.lock();
    let now = Instant::now();
    let in_room = app.hub.jam_room.is_some();
    let popover_open = app.jam_popover_open && !app.karaoke_mode;
    st.is_popover_open = popover_open;

    // Clear inline error as soon as the user edits the room code input.
    if st.last_code_input != app.hub.jam_code_input {
        st.last_code_input.clone_from(&app.hub.jam_code_input);
        if st.inline_error.is_some() {
            st.inline_error = None;
        }
    }

    // Track server error signal while creating or joining.
    if app.hub.jam_error_seq != st.last_error_seq {
        st.last_error_seq = app.hub.jam_error_seq;
        if matches!(
            st.phase,
            JamFlowPhase::Creating { .. } | JamFlowPhase::Joining { .. }
        ) {
            st.phase = JamFlowPhase::Idle;
            st.form_swap_anim = 0.0;
            st.error_shake_at = Some(now);
            st.inline_error = app.hub.jam_room_error.clone();
        }
    }

    // Guard against stuck Connecting/Creating state if server never replies.
    let timed_out = match st.phase {
        JamFlowPhase::Creating { started_at } | JamFlowPhase::Joining { started_at, .. } => {
            started_at.elapsed() >= JAM_PENDING_TIMEOUT
        }
        JamFlowPhase::Idle | JamFlowPhase::EnteringRoom { .. } => false,
    };
    if timed_out {
        st.phase = JamFlowPhase::Idle;
        st.form_swap_anim = 0.0;
        st.error_shake_at = Some(now);
        st.inline_error = Some(
            loc(
                "Server did not respond — try again",
                "Сервер не ответил — попробуйте ещё раз",
            )
            .to_string(),
        );
    }

    // Detect room entry / room switch / room exit.
    if let Some(ref room) = app.hub.jam_room {
        let is_new_room = !st.was_in_room
            || st.last_room_code.as_deref() != Some(room.code.as_str());
        if is_new_room {
            let is_create = match st.phase {
                JamFlowPhase::Creating { .. } => true,
                JamFlowPhase::Joining { .. } => false,
                JamFlowPhase::Idle | JamFlowPhase::EnteringRoom { .. } => app.hub.jam_is_host(),
            };
            st.phase = JamFlowPhase::EnteringRoom {
                started_at: now,
                is_create,
                room_code: room.code.clone(),
            };
            st.last_room_code = Some(room.code.clone());
            st.inline_error = None;
            st.error_shake_at = None;
            st.form_swap_anim = 0.0;
            st.chrome_bloom_at = anim_on.then_some(now);
            st.guest_perm_anim = if room.guests_can_add_to_queue { 1.0 } else { 0.0 };

            // Reset member enter tracking for the new room so every row staggers cleanly.
            st.member_room_code = Some(room.code.clone());
            st.member_seen_at.clear();
            for m in &room.members {
                st.member_seen_at.insert(m.sc_user_id, now);
            }
            st.members_initialized = true;
        } else {
            // Existing room: detect newly joined participants for subtle row entrance.
            if st.member_room_code.as_deref() != Some(room.code.as_str()) {
                st.member_room_code = Some(room.code.clone());
                st.member_seen_at.clear();
                st.members_initialized = false;
            }
            let current_ids: std::collections::HashSet<u64> =
                room.members.iter().map(|m| m.sc_user_id).collect();
            st.member_seen_at.retain(|id, _| current_ids.contains(id));
            let already_init = st.members_initialized;
            for m in &room.members {
                st.member_seen_at
                    .entry(m.sc_user_id)
                    .or_insert_with(|| {
                        if already_init && anim_on {
                            now
                        } else {
                            now.checked_sub(Duration::from_secs(5)).unwrap_or(now)
                        }
                    });
            }
            st.members_initialized = true;

            // Smooth guest queue toggle lerp.
            let target_perm = if room.guests_can_add_to_queue { 1.0 } else { 0.0 };
            if !anim_on {
                st.guest_perm_anim = target_perm;
            } else {
                let speed = dt_s / 0.19;
                if st.guest_perm_anim < target_perm {
                    st.guest_perm_anim = (st.guest_perm_anim + speed).min(1.0);
                } else if st.guest_perm_anim > target_perm {
                    st.guest_perm_anim = (st.guest_perm_anim - speed).max(0.0);
                }
            }
        }

        // Snapshot status strip content so leaving animates out gracefully with real text.
        let is_host = app.hub.jam_is_host();
        let is_local_paused = !is_host && app.hub.jam_local_paused;
        let listeners = room.members.len().saturating_sub(1);
        st.last_strip_is_host = is_host;
        st.last_strip_local_paused = is_local_paused;
        st.last_strip_text = if is_host {
            if listeners == 0 {
                format!("Jam · {} · {}", loc("You are hosting", "Вы управляете"), room.code)
            } else {
                format!(
                    "Jam · {} · {listeners} {} · {}",
                    loc("You are hosting", "Вы управляете"),
                    loc("listening", "слушают"),
                    room.code
                )
            }
        } else if is_local_paused {
            loc(
                "Jam · Locally paused · press Play to sync",
                "Jam · На паузе у вас · нажмите Play для синхронизации",
            )
            .to_string()
        } else {
            let host_name = app.hub.jam_host_name();
            if room.guests_can_add_to_queue {
                format!(
                    "Jam · {} {host_name} · {}",
                    loc("Hosted by", "Управляет"),
                    loc("guests can add tracks", "можно добавлять треки")
                )
            } else {
                format!("Jam · {} {host_name}", loc("Hosted by", "Управляет"))
            }
        };
    } else if st.was_in_room {
        st.last_room_code = None;
        st.member_room_code = None;
        st.member_seen_at.clear();
        st.members_initialized = false;
        if matches!(st.phase, JamFlowPhase::EnteringRoom { .. }) {
            st.phase = JamFlowPhase::Idle;
        }
    }
    st.was_in_room = in_room;

    // Retire expired chrome bloom / shake / EnteringRoom state.
    if st
        .chrome_bloom_at
        .is_some_and(|at| at.elapsed().as_secs_f32() >= JAM_CHROME_BLOOM_SECS)
    {
        st.chrome_bloom_at = None;
    }
    if st
        .error_shake_at
        .is_some_and(|at| at.elapsed().as_secs_f32() >= JAM_RIM_FLASH_SECS)
    {
        st.error_shake_at = None;
    }
    if matches!(
        st.phase,
        JamFlowPhase::EnteringRoom { started_at, .. }
            if started_at.elapsed().as_secs_f32() >= JAM_ENTER_BADGE_SECS
    ) {
        st.phase = JamFlowPhase::Idle;
    }

    // Step smooth form crossfade (when switching between Idle <-> Creating/Joining).
    if !anim_on {
        st.form_swap_anim = 1.0;
    } else if st.form_swap_anim < 1.0 {
        st.form_swap_anim = (st.form_swap_anim + dt_s / 0.24).min(1.0);
    }

    // Step floating dock status strip open/close.
    let strip_target = if in_room { 1.0 } else { 0.0 };
    if !anim_on {
        st.strip_anim = strip_target;
    } else if in_room {
        if st.strip_anim < 0.999 {
            st.strip_anim = (st.strip_anim + dt_s / 0.28).min(1.0);
        } else {
            st.strip_anim = 1.0;
        }
    } else if st.strip_anim > 0.001 {
        st.strip_anim = (st.strip_anim - dt_s / 0.20).max(0.0);
    } else {
        st.strip_anim = 0.0;
    }

    if !anim_on {
        return false;
    }

    let pending_active = matches!(
        st.phase,
        JamFlowPhase::Creating { .. } | JamFlowPhase::Joining { .. }
    );
    let entering_active = matches!(
        st.phase,
        JamFlowPhase::EnteringRoom { started_at, .. }
            if started_at.elapsed().as_secs_f32() < JAM_ENTER_BADGE_SECS
    );
    let perm_moving = app.hub.jam_room.as_ref().is_some_and(|r| {
        let tgt = if r.guests_can_add_to_queue { 1.0 } else { 0.0 };
        (st.guest_perm_anim - tgt).abs() > 0.004
    });
    let strip_moving = (st.strip_anim - strip_target).abs() > 0.003;
    let member_anim = st.member_seen_at.values().any(|at| {
        at.elapsed().as_secs_f32() < JAM_MEMBER_ENTER_SECS
    });

    pending_active
        || entering_active
        || st.error_shake_at.is_some()
        || st.chrome_bloom_at.is_some()
        || strip_moving
        || perm_moving
        || member_anim
        || (popover_open && st.form_swap_anim < 0.999)
}

#[inline]
fn step_anim_dur(cur: &mut f32, target_open: bool, dt_s: f32, anim_on: bool, open_dur: f32, close_dur: f32) -> bool {
    let target = if target_open { 1.0 } else { 0.0 };
    if !anim_on {
        *cur = target;
        return false;
    }
    let dur = if target_open { open_dur } else { close_dur };
    if target_open {
        if *cur < 0.999 {
            *cur = (*cur + dt_s / dur).min(1.0);
            return *cur < 0.999;
        }
        *cur = 1.0;
    } else if *cur > 0.001 {
        *cur = (*cur - dt_s / dur).max(0.0);
        return *cur > 0.001;
    } else {
        *cur = 0.0;
    }
    false
}

#[inline]
fn step_anim(cur: &mut f32, target_open: bool, dt_s: f32, anim_on: bool) -> bool {
    let target = if target_open { 1.0 } else { 0.0 };
    if !anim_on {
        *cur = target;
        return false;
    }
    let dur = if target_open { 0.175 } else { 0.135 };
    if target_open {
        if *cur < 0.999 {
            *cur = (*cur + dt_s / dur).min(1.0);
            return *cur < 0.999;
        }
        *cur = 1.0;
    } else if *cur > 0.001 {
        *cur = (*cur - dt_s / dur).max(0.0);
        return *cur > 0.001;
    } else {
        *cur = 0.0;
    }
    false
}

/// Strokes a smooth circle centered at `(cx, cy)` onto the GPU canvas.
fn paint_circle_stroke(
    window: &mut gpui::Window,
    cx: f32,
    cy: f32,
    radius: f32,
    stroke_w: f32,
    color: gpui::Rgba,
    segs: usize,
) {
    if radius <= 1.0 || color.a <= 0.002 {
        return;
    }
    let mut pb = gpui::PathBuilder::stroke(px(stroke_w));
    for i in 0..=segs {
        let a = (i as f32 / segs as f32) * std::f32::consts::TAU;
        let p = point(px(cx + a.cos() * radius), px(cy + a.sin() * radius));
        if i == 0 {
            pb.move_to(p);
        } else {
            pb.line_to(p);
        }
    }
    if let Ok(path) = pb.build() {
        window.paint_path(path, color);
    }
}

/// Strokes a smooth partial arc centered at `(cx, cy)` onto the GPU canvas.
#[allow(clippy::too_many_arguments)]
fn paint_arc_stroke(
    window: &mut gpui::Window,
    cx: f32,
    cy: f32,
    radius: f32,
    start_angle: f32,
    sweep: f32,
    stroke_w: f32,
    color: gpui::Rgba,
    segs: usize,
) {
    if radius <= 1.0 || color.a <= 0.002 {
        return;
    }
    let mut pb = gpui::PathBuilder::stroke(px(stroke_w));
    for i in 0..=segs {
        let a = start_angle + (i as f32 / segs as f32) * sweep;
        let p = point(px(cx + a.cos() * radius), px(cy + a.sin() * radius));
        if i == 0 {
            pb.move_to(p);
        } else {
            pb.line_to(p);
        }
    }
    if let Ok(path) = pb.build() {
        window.paint_path(path, color);
    }
}

/// Paints a soft glowing circle using GPUI's native rounded quad renderer.
fn paint_glow_disc(
    window: &mut gpui::Window,
    cx: f32,
    cy: f32,
    radius: f32,
    color: gpui::Rgba,
) {
    if radius <= 0.5 || color.a <= 0.002 {
        return;
    }
    let bounds = gpui::Bounds {
        origin: point(px(cx - radius), px(cy - radius)),
        size: gpui::size(px(radius * 2.0), px(radius * 2.0)),
    };
    window.paint_quad(gpui::fill(bounds, color).corner_radii(px(radius)));
}

/// Renders the atmospheric GPU stage while creating a room (outward broadcast ripples)
/// or joining a room by code (inward converging signal rings + code chip).
fn render_jam_pending_canvas(
    elapsed_s: f32,
    is_join: bool,
    acc: [u8; 3],
    is_light: bool,
) -> AnyElement {
    let acc_r = acc[0] as f32 / 255.0;
    let acc_g = acc[1] as f32 / 255.0;
    let acc_b = acc[2] as f32 / 255.0;
    gpui::canvas(
        move |_, _, _| (),
        move |bounds, (), window, _| {
            let cx = f32::from(bounds.origin.x) + f32::from(bounds.size.width) * 0.5;
            let cy = f32::from(bounds.origin.y) + f32::from(bounds.size.height) * 0.5;
            let base_alpha = if is_light { 0.22 } else { 0.26 };

            // Breathing soft radial ambient glow layers behind the central icon well.
            let breath = 0.5 + 0.5 * (elapsed_s * 2.6).sin();
            paint_glow_disc(
                window,
                cx,
                cy,
                46.0 + breath * 8.0,
                gpui::Rgba {
                    r: acc_r,
                    g: acc_g,
                    b: acc_b,
                    a: (if is_light { 0.06 } else { 0.09 }) * (0.7 + 0.3 * breath),
                },
            );
            paint_glow_disc(
                window,
                cx,
                cy,
                31.0 + breath * 4.0,
                gpui::Rgba {
                    r: acc_r,
                    g: acc_g,
                    b: acc_b,
                    a: (if is_light { 0.10 } else { 0.14 }) * (0.75 + 0.25 * breath),
                },
            );

            // 3 phase-staggered concentric wave rings:
            // Create = broadcasting outward; Join = converging inward toward the room.
            let period = 1.95_f32;
            for ring_idx in 0..3usize {
                let phase = ((elapsed_s / period) + ring_idx as f32 / 3.0).fract();
                let eased = if is_join {
                    1.0 - ease_out_cubic(phase)
                } else {
                    ease_out_cubic(phase)
                };
                let radius = 21.0 + eased * 37.0;
                let env = (phase * std::f32::consts::PI).sin().max(0.0);
                let ring_a = base_alpha * env * (1.0 - 0.25 * phase);
                let stroke = 1.5 - 0.5 * eased;
                paint_circle_stroke(
                    window,
                    cx,
                    cy,
                    radius,
                    stroke.max(0.9),
                    gpui::Rgba {
                        r: acc_r,
                        g: acc_g,
                        b: acc_b,
                        a: ring_a,
                    },
                    44,
                );
            }

            // Crisp background orbital track directly framing the central icon well.
            paint_circle_stroke(
                window,
                cx,
                cy,
                26.5,
                1.5,
                gpui::Rgba {
                    r: acc_r,
                    g: acc_g,
                    b: acc_b,
                    a: if is_light { 0.18 } else { 0.22 },
                },
                36,
            );

            // Primary fast rotating accent orbital arc with gentle breathing sweep.
            let dir = if is_join { -1.0 } else { 1.0 };
            let rot = elapsed_s * 4.2 * dir;
            let sweep = 1.35 + 1.15 * (0.5 + 0.5 * (elapsed_s * 2.2).sin());
            paint_arc_stroke(
                window,
                cx,
                cy,
                26.5,
                rot,
                sweep,
                2.0,
                gpui::Rgba {
                    r: acc_r,
                    g: acc_g,
                    b: acc_b,
                    a: 0.92,
                },
                26,
            );

            // Counter-rotating delicate outer whisper arc for extra depth.
            let rot2 = -elapsed_s * 2.3 * dir + std::f32::consts::PI * 0.65;
            paint_arc_stroke(
                window,
                cx,
                cy,
                32.0,
                rot2,
                1.15,
                1.15,
                gpui::Rgba {
                    r: if is_light { acc_r * 0.7 } else { (acc_r + 0.35).min(1.0) },
                    g: if is_light { acc_g * 0.7 } else { (acc_g + 0.35).min(1.0) },
                    b: if is_light { acc_b * 0.7 } else { (acc_b + 0.35).min(1.0) },
                    a: if is_light { 0.32 } else { 0.42 },
                },
                18,
            );
        },
    )
    .size_full()
    .into_any_element()
}

/// Renders a sleek indeterminate liquid-glass shimmer rail inside the pending stage.
fn render_jam_shimmer_rail(elapsed_s: f32, acc: [u8; 3], is_light: bool) -> AnyElement {
    let acc_r = acc[0] as f32 / 255.0;
    let acc_g = acc[1] as f32 / 255.0;
    let acc_b = acc[2] as f32 / 255.0;
    let track_col = if is_light {
        rgba_u8(15, 23, 42, 20)
    } else {
        rgba_u8(255, 255, 255, 22)
    };
    div()
        .w(px(164.0))
        .h(px(3.0))
        .rounded(px(999.0))
        .bg(track_col)
        .overflow_hidden()
        .child(
            gpui::canvas(
                move |_, _, _| (),
                move |bounds, (), window, _| {
                    let bx = f32::from(bounds.origin.x);
                    let by = f32::from(bounds.origin.y);
                    let bw = f32::from(bounds.size.width).max(1.0);
                    let bh = f32::from(bounds.size.height).max(1.0);
                    // Smooth oscillating ease-in-out comet sliding inside the rail.
                    let phase = (elapsed_s * 0.88).fract();
                    let p = ease_in_out_cubic(phase);
                    let seg_w = bw * (0.28 + 0.16 * (phase * std::f32::consts::PI).sin().max(0.0));
                    let left = bx + (-seg_w * 0.45) + p * (bw + seg_w * 0.45);
                    let clamped_l = left.max(bx);
                    let clamped_r = (left + seg_w).min(bx + bw);
                    let w = (clamped_r - clamped_l).max(0.0);
                    if w > 0.5 {
                        let q = gpui::Bounds {
                            origin: point(px(clamped_l), px(by)),
                            size: gpui::size(px(w), px(bh)),
                        };
                        window.paint_quad(
                            gpui::fill(
                                q,
                                gpui::Rgba {
                                    r: acc_r,
                                    g: acc_g,
                                    b: acc_b,
                                    a: 0.90,
                                },
                            )
                            .corner_radii(px(bh * 0.5)),
                        );
                    }
                },
            )
            .size_full(),
        )
        .into_any_element()
}

/// Renders the brief celebratory bloom shockwave & soft luminous sheen sweeping across
/// the popover glass card when a Jam room is created or joined.
fn render_jam_room_bloom_canvas(
    bloom_t: f32,
    acc: [u8; 3],
    is_light: bool,
    is_create: bool,
) -> AnyElement {
    let t = bloom_t.clamp(0.0, 1.0);
    let eased = ease_out_expo(t);
    let fade = (1.0 - t).powi(2);
    let (r, g, b) = if is_create {
        (acc[0] as f32 / 255.0, acc[1] as f32 / 255.0, acc[2] as f32 / 255.0)
    } else {
        (
            (acc[0] as f32 / 255.0 * 0.55 + 0.20 * 0.45).min(1.0),
            (acc[1] as f32 / 255.0 * 0.55 + 0.83 * 0.45).min(1.0),
            (acc[2] as f32 / 255.0 * 0.55 + 0.60 * 0.45).min(1.0),
        )
    };
    let live_r = 52.0 / 255.0;
    let live_g = 211.0 / 255.0;
    let live_b = 153.0 / 255.0;
    gpui::canvas(
        move |_, _, _| (),
        move |bounds, (), window, _| {
            let bx = f32::from(bounds.origin.x);
            let by = f32::from(bounds.origin.y);
            let bw = f32::from(bounds.size.width);
            let bh = f32::from(bounds.size.height);
            let cx = bx + bw * 0.5;
            let cy = by + 98.0;

            paint_glow_disc(
                window,
                cx,
                cy,
                42.0 + eased * 138.0,
                gpui::Rgba {
                    r,
                    g,
                    b,
                    a: (if is_light { 0.09 } else { 0.14 }) * fade,
                },
            );
            paint_circle_stroke(
                window,
                cx,
                cy,
                16.0 + eased * 152.0,
                2.2 - eased * 1.1,
                gpui::Rgba {
                    r: live_r,
                    g: live_g,
                    b: live_b,
                    a: (if is_light { 0.30 } else { 0.36 }) * fade,
                },
                52,
            );
            let t2 = ((t - 0.11) / 0.89).clamp(0.0, 1.0);
            if t2 > 0.005 {
                let e2 = ease_out_expo(t2);
                let f2 = (1.0 - t2).powi(2);
                paint_circle_stroke(
                    window,
                    cx,
                    cy,
                    12.0 + e2 * 124.0,
                    1.6 - e2 * 0.6,
                    gpui::Rgba {
                        r,
                        g,
                        b,
                        a: (if is_light { 0.22 } else { 0.28 }) * f2,
                    },
                    44,
                );
            }
            let sheen_y = by + (-28.0) + eased * (bh + 56.0);
            let sheen_h = 34.0;
            let clamped_top = sheen_y.max(by);
            let clamped_bot = (sheen_y + sheen_h).min(by + bh);
            if clamped_bot > clamped_top + 1.0 {
                let q = gpui::Bounds {
                    origin: point(px(bx), px(clamped_top)),
                    size: gpui::size(px(bw), px(clamped_bot - clamped_top)),
                };
                window.paint_quad(gpui::fill(
                    q,
                    gpui::Rgba {
                        r: 1.0,
                        g: 1.0,
                        b: 1.0,
                        a: (if is_light { 0.10 } else { 0.045 }) * fade,
                    },
                ));
            }
        },
    )
    .size_full()
    .into_any_element()
}

fn schedule_overlay_tick(cx: &mut Context<NimbusGpuiApp>, delay_ms: u64) {
    if ANIM_TICK_SCHEDULED.swap(true, Ordering::AcqRel) {
        return;
    }
    let weak = cx.entity().downgrade();
    cx.spawn(async move |_entity, cx| {
        cx.background_executor()
            .timer(Duration::from_millis(delay_ms.clamp(8, 250)))
            .await;
        ANIM_TICK_SCHEDULED.store(false, Ordering::Release);
        cx.update(|cx| {
            if let Some(entity) = weak.upgrade() {
                entity.update(cx, |_, cx| {
                    cx.notify();
                });
            }
        });
    })
    .detach();
}

fn drain_pending_overlay_toasts(app: &mut NimbusGpuiApp) {
    let toasts = {
        let mut st = OVERLAY_UI.lock();
        std::mem::take(&mut st.pending_toasts)
    };
    for (msg, kind) in toasts {
        app.hub.push_toast_with_kind(kind, msg);
    }
}

/// Returns true when user is selecting lyric lines for a quote or video snippet.
pub fn is_quote_mode_active() -> bool {
    let st = OVERLAY_UI.lock();
    st.quote_mode || st.quote_range.is_some()
}

/// Applies click/Shift+click selection logic for 1–4 consecutive Karaoke lyric lines.
fn select_quote_line(st: &mut OverlayUiState, track_id: u64, idx: usize, shift: bool) {
    if st.quote_track_id != track_id {
        st.quote_track_id = track_id;
        st.quote_range = None;
        st.quote_anchor = None;
    }
    if shift {
        st.quote_mode = true;
        if let Some(anchor) = st.quote_anchor {
            let (mut lo, mut hi) = if idx >= anchor {
                (anchor, idx)
            } else {
                (idx, anchor)
            };
            if hi - lo + 1 > MAX_QUOTE_LINES {
                if idx >= anchor {
                    lo = hi.saturating_sub(MAX_QUOTE_LINES - 1);
                } else {
                    hi = lo + MAX_QUOTE_LINES - 1;
                }
            }
            st.quote_range = Some((lo, hi));
        } else {
            st.quote_anchor = Some(idx);
            st.quote_range = Some((idx, idx));
        }
    } else if st.quote_mode {
        if st.quote_range == Some((idx, idx)) {
            st.quote_range = None;
            st.quote_anchor = None;
        } else if let Some(anchor) = st.quote_anchor
            && idx.abs_diff(anchor) < MAX_QUOTE_LINES
            && st.quote_range.is_some()
        {
            st.quote_range = Some((anchor.min(idx), anchor.max(idx)));
        } else {
            st.quote_anchor = Some(idx);
            st.quote_range = Some((idx, idx));
        }
    }
}

/// Spawns off-thread quote card rendering and either clipboard PNG+CF_DIB copy or Save dialog.
fn launch_quote_card_job(
    app: &mut NimbusGpuiApp,
    req: QuoteCardRequest,
    is_save: bool,
    cx: &mut Context<NimbusGpuiApp>,
) {
    {
        let mut st = OVERLAY_UI.lock();
        if st.quote_busy {
            return;
        }
        st.quote_busy = true;
    }
    let default_name = quote_card::suggested_filename(&req.artist, &req.title);
    let rt = app.hub.rt.clone();
    let done = Arc::new(AtomicBool::new(false));
    let done_bg = Arc::clone(&done);

    rt.spawn_blocking(move || {
        let outcome: Result<(String, rc_ui_core::hub::ToastKind), String> = (|| {
            let card = quote_card::render_quote_card(&req).map_err(|e| e.to_string())?;
            if is_save {
                match quote_card::save_png_dialog(&default_name, &card.png_bytes)
                    .map_err(|e| e.to_string())?
                {
                    Some(path) => {
                        let fname = path
                            .file_name()
                            .map(|s| s.to_string_lossy().to_string())
                            .unwrap_or_else(|| "quote.png".to_string());
                        Ok((
                            format!("{}: {fname}", loc("Quote saved", "Цитата сохранена")),
                            rc_ui_core::hub::ToastKind::Save,
                        ))
                    }
                    None => Ok((String::new(), rc_ui_core::hub::ToastKind::Info)),
                }
            } else {
                quote_card::copy_png_to_clipboard(&card).map_err(|e| e.to_string())?;
                Ok((
                    loc(
                        "Quote card copied as PNG",
                        "Карточка цитаты скопирована (PNG)",
                    )
                    .into(),
                    rc_ui_core::hub::ToastKind::Success,
                ))
            }
        })();

        {
            let mut st = OVERLAY_UI.lock();
            st.quote_busy = false;
            match outcome {
                Ok((msg, kind)) if !msg.is_empty() => {
                    st.pending_toasts.push((msg, kind));
                }
                Ok(_) => {}
                Err(err) => {
                    st.pending_toasts.push((
                        format!("{}: {err}", loc("Quote error", "Ошибка карточки")),
                        rc_ui_core::hub::ToastKind::Error,
                    ));
                }
            }
        }
        done_bg.store(true, Ordering::Release);
    });

    let weak = cx.entity().downgrade();
    cx.spawn(async move |_entity, cx| {
        loop {
            cx.background_executor()
                .timer(Duration::from_millis(40))
                .await;
            if done.load(Ordering::Acquire) {
                break;
            }
        }
        cx.update(|cx| {
            if let Some(entity) = weak.upgrade() {
                entity.update(cx, |this, cx| {
                    drain_pending_overlay_toasts(this);
                    cx.notify();
                });
            }
        });
    })
    .detach();
}

#[inline]
fn smoothstep(x: f32) -> f32 {
    let t = x.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn mix_u8(a: [u8; 3], b: [u8; 3], t: f32) -> [u8; 3] {
    let t = t.clamp(0.0, 1.0);
    [
        (a[0] as f32 + (b[0] as f32 - a[0] as f32) * t).round() as u8,
        (a[1] as f32 + (b[1] as f32 - a[1] as f32) * t).round() as u8,
        (a[2] as f32 + (b[2] as f32 - a[2] as f32) * t).round() as u8,
    ]
}

fn mix_rgba(a: gpui::Rgba, b: gpui::Rgba, t: f32) -> gpui::Rgba {
    let t = t.clamp(0.0, 1.0);
    gpui::Rgba {
        r: a.r + (b.r - a.r) * t,
        g: a.g + (b.g - a.g) * t,
        b: a.b + (b.b - a.b) * t,
        a: a.a + (b.a - a.a) * t,
    }
}

#[derive(Default)]
struct KaraokeHeightCache {
    key: (u64, u32, u32), // (track_id, width_bucket_px, font_sz_x10)
    heights: std::collections::HashMap<usize, f32>,
}

fn karaoke_height_cache() -> &'static parking_lot::Mutex<KaraokeHeightCache> {
    static CACHE: std::sync::OnceLock<parking_lot::Mutex<KaraokeHeightCache>> =
        std::sync::OnceLock::new();
    CACHE.get_or_init(|| parking_lot::Mutex::new(KaraokeHeightCache::default()))
}

fn karaoke_cached_height(
    track_id: u64,
    width_bucket: u32,
    font_sz_x10: u32,
    idx: usize,
) -> Option<f32> {
    let st = karaoke_height_cache().lock();
    if st.key == (track_id, width_bucket, font_sz_x10) {
        st.heights.get(&idx).copied()
    } else {
        None
    }
}

fn karaoke_store_height(
    track_id: u64,
    width_bucket: u32,
    font_sz_x10: u32,
    idx: usize,
    height_px: f32,
) {
    if !height_px.is_finite() || height_px < 4.0 {
        return;
    }
    let mut st = karaoke_height_cache().lock();
    let k = (track_id, width_bucket, font_sz_x10);
    if st.key != k {
        st.key = k;
        st.heights.clear();
    }
    st.heights.insert(idx, height_px);
}

/// Renders a synced Karaoke lyric line with **constant** font size, weight, and token layout
/// across active and inactive states so wrapped line heights never jump mid-scroll.
fn render_stable_lyric_line(
    text: &str,
    word_fills: Option<&[f32]>,
    main_col: gpui::Rgba,
    adlib_col: gpui::Rgba,
    font_size_px: f32,
    is_light: bool,
) -> AnyElement {
    let adlib_sz = (font_size_px * 0.78).clamp(12.0, 19.0);
    let dim_alpha = if is_light { 0.36_f32 } else { 0.40_f32 };
    let mut row = div()
        .w_full()
        .min_w_0()
        .flex()
        .flex_wrap()
        .items_center()
        .gap_x(px(7.0))
        .gap_y(px(3.0));

    let mut paren_depth: usize = 0;
    for (idx, tok) in text.split_whitespace().enumerate() {
        let opens = tok.chars().filter(|&c| c == '(').count();
        let closes = tok.chars().filter(|&c| c == ')').count();
        let is_adlib = paren_depth > 0 || (tok.starts_with('(') && tok.contains(')')) || opens > 0;
        paren_depth = paren_depth.saturating_add(opens).saturating_sub(closes);

        let base = if is_adlib { adlib_col } else { main_col };
        let col = if let Some(fills) = word_fills {
            let fill = fills.get(idx).copied().unwrap_or(1.0).clamp(0.0, 1.0);
            let alpha = dim_alpha + (1.0 - dim_alpha) * fill;
            gpui::Rgba {
                r: base.r,
                g: base.g,
                b: base.b,
                a: (base.a * alpha).clamp(0.0, 1.0),
            }
        } else {
            base
        };
        row = row.child(
            div()
                .max_w_full()
                .text_size(px(if is_adlib { adlib_sz } else { font_size_px }))
                .font_weight(if is_adlib {
                    FontWeight::MEDIUM
                } else {
                    FontWeight::BOLD
                })
                .text_color(col)
                .child(tok.to_string()),
        );
    }
    row.into_any_element()
}

/// Renders a real word-synced (ELRC) Karaoke lyric line with **constant** font size, weight,
/// and spacing across active and inactive states (ZERO layout jitter), plus per-word click seeking.
#[allow(clippy::too_many_arguments)]
fn render_word_synced_lyric_line(
    line_idx: usize,
    track_id: u64,
    line: &rc_core::LyricLine,
    offset_secs: f64,
    eff_pos: f64,
    is_active: bool,
    main_col: gpui::Rgba,
    adlib_col: gpui::Rgba,
    font_size_px: f32,
    is_light: bool,
    entity: gpui::Entity<NimbusGpuiApp>,
) -> AnyElement {
    let adlib_sz = (font_size_px * 0.78).clamp(12.0, 19.0);
    let dim_alpha = if is_light { 0.34_f32 } else { 0.38_f32 };
    let mut row = div()
        .w_full()
        .min_w_0()
        .flex()
        .flex_wrap()
        .items_center()
        .gap_x(px(7.0))
        .gap_y(px(3.0));

    let mut paren_depth: usize = 0;
    for (w_idx, word) in line.words.iter().enumerate() {
        let tok = word.text.trim();
        if tok.is_empty() {
            continue;
        }
        let opens = tok.chars().filter(|&c| c == '(').count();
        let closes = tok.chars().filter(|&c| c == ')').count();
        let is_adlib = paren_depth > 0 || (tok.starts_with('(') && tok.contains(')')) || opens > 0;
        paren_depth = paren_depth.saturating_add(opens).saturating_sub(closes);

        let base = if is_adlib { adlib_col } else { main_col };
        let col = if is_active {
            let dur = (word.end_secs - word.start_secs).max(0.09);
            let fill = smoothstep(((eff_pos - word.start_secs) / dur).clamp(0.0, 1.0) as f32);
            let alpha = dim_alpha + (1.0 - dim_alpha) * fill;
            gpui::Rgba {
                r: base.r,
                g: base.g,
                b: base.b,
                a: (base.a * alpha).clamp(0.0, 1.0),
            }
        } else {
            base
        };

        let seek_word_t = (word.start_secs - offset_secs).max(0.0);
        let e_word = entity.clone();
        let wid = line_idx.wrapping_mul(1 << 16) | (w_idx & 0xFFFF);
        row = row.child(
            div()
                .id(("kar_w", wid))
                .cursor_pointer()
                .text_size(px(if is_adlib { adlib_sz } else { font_size_px }))
                .font_weight(if is_adlib {
                    FontWeight::MEDIUM
                } else {
                    FontWeight::BOLD
                })
                .text_color(col)
                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                    cx.stop_propagation();
                })
                .on_click(move |ev: &ClickEvent, _, cx| {
                    cx.stop_propagation();
                    let shift = ev.modifiers().shift;
                    let handled_quote = {
                        let mut st = OVERLAY_UI.lock();
                        if shift || st.quote_mode {
                            select_quote_line(&mut st, track_id, line_idx, shift);
                            true
                        } else {
                            false
                        }
                    };
                    if handled_quote {
                        e_word.update(cx, |_, cx| {
                            cx.notify();
                        });
                    } else {
                        e_word.update(cx, |this, cx| {
                            this.player_seek_seconds(seek_word_t);
                            cx.notify();
                        });
                    }
                })
                .child(tok.to_string()),
        );
    }
    row.into_any_element()
}

/// Clean rounded playlist mini cover with soft neutral fallback and no dark border corners.
fn playlist_mini_cover(
    art: Option<Arc<gpui::Image>>,
    size_px: f32,
    rounding: f32,
    pal: &GpuiPalette,
) -> AnyElement {
    let fallback_bg = if pal.is_light {
        rgba_u8(15, 23, 42, 16)
    } else {
        rgba_u8(255, 255, 255, 16)
    };
    let mut base = div()
        .relative()
        .w(px(size_px))
        .h(px(size_px))
        .flex_shrink_0()
        .rounded(px(rounding))
        .overflow_hidden()
        .bg(fallback_bg)
        .flex()
        .items_center()
        .justify_center()
        .child(
            icon_svg("icons/library.svg")
                .size(px((size_px * 0.44).clamp(12.0, 22.0)))
                .text_color(pal.text_muted),
        );
    if let Some(image) = art {
        base = base.child(
            gpui::img(image)
                .absolute()
                .inset_0()
                .w(px(size_px))
                .h(px(size_px))
                .rounded(px(rounding)),
        );
    }
    base.into_any_element()
}

/// Single-line text input with visual UTF-8 selection highlight and caret rendered via
/// `crate::text_input::render_parts`, focusing through `this.focus_text_field(field)`.
fn render_selectable_text_input(
    app: &NimbusGpuiApp,
    id: impl Into<ElementId>,
    field: ActiveTextField,
    value: &str,
    placeholder: &str,
    pal: &GpuiPalette,
    cx: &mut Context<NimbusGpuiApp>,
) -> gpui::Stateful<gpui::Div> {
    let border_col = if app.active_field == field {
        rgba_u8(pal.accent_rgb[0], pal.accent_rgb[1], pal.accent_rgb[2], 185)
    } else {
        pal.border
    };
    render_selectable_text_input_styled(
        app,
        id,
        field,
        value,
        placeholder,
        pal.surface,
        border_col,
        pal.btn_rounding,
        pal,
        cx,
    )
}

#[allow(clippy::too_many_arguments)]
fn render_selectable_text_input_styled(
    app: &NimbusGpuiApp,
    id: impl Into<ElementId>,
    field: ActiveTextField,
    value: &str,
    placeholder: &str,
    bg_col: gpui::Rgba,
    border_col: gpui::Rgba,
    radius_px: f32,
    pal: &GpuiPalette,
    cx: &mut Context<NimbusGpuiApp>,
) -> gpui::Stateful<gpui::Div> {
    let focused = app.active_field == field;
    let sel_bg = rgba_u8(
        pal.accent_rgb[0],
        pal.accent_rgb[1],
        pal.accent_rgb[2],
        if pal.is_light { 72 } else { 96 },
    );
    let state = app
        .text_edits
        .get(field)
        .copied()
        .unwrap_or_else(|| TextInputState::at_end(value));
    let parts = render_parts(value, &state);

    let mut content = div()
        .flex()
        .items_center()
        .min_w_0()
        .overflow_hidden()
        .whitespace_nowrap()
        .text_sm();

    if value.is_empty() {
        if focused {
            content = content.child(
                div()
                    .w(px(1.5))
                    .h(px(15.0))
                    .mr(px(1.0))
                    .flex_shrink_0()
                    .rounded(px(1.0))
                    .bg(pal.accent),
            );
        }
        content = content.child(
            div()
                .text_color(pal.text_muted)
                .child(placeholder.to_string()),
        );
    } else if focused {
        if !parts.before_sel.is_empty() {
            content = content.child(
                div()
                    .text_color(pal.text_primary)
                    .child(parts.before_sel.to_string()),
            );
        }
        if !parts.selected.is_empty() {
            content = content.child(
                div()
                    .rounded(px(2.5))
                    .bg(sel_bg)
                    .text_color(pal.text_primary)
                    .child(parts.selected.to_string()),
            );
        } else {
            content = content.child(
                div()
                    .w(px(1.5))
                    .h(px(15.0))
                    .flex_shrink_0()
                    .rounded(px(1.0))
                    .bg(pal.accent),
            );
        }
        if !parts.after_sel.is_empty() {
            content = content.child(
                div()
                    .text_color(pal.text_primary)
                    .child(parts.after_sel.to_string()),
            );
        }
    } else {
        content = content.child(div().text_color(pal.text_primary).child(value.to_string()));
    }

    div()
        .id(id)
        .h(px(36.0))
        .px(px(12.0))
        .rounded(px(radius_px))
        .bg(bg_col)
        .border_1()
        .border_color(border_col)
        .flex()
        .items_center()
        .overflow_hidden()
        .cursor_text()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, _, _, cx| {
                this.focus_text_field(field);
                cx.stop_propagation();
                cx.notify();
            }),
        )
        .on_click(|_, _, cx| {
            cx.stop_propagation();
        })
        .child(content)
}

fn render_comment_avatar(
    avatar: Option<Arc<gpui::Image>>,
    name: &str,
    size_px: f32,
    pal: &GpuiPalette,
) -> AnyElement {
    let initial = name
        .trim()
        .chars()
        .next()
        .map(|c| c.to_uppercase().to_string())
        .unwrap_or_else(|| "♪".to_string());
    let acc = pal.accent_rgb;
    let fallback_bg = if pal.is_light {
        rgba_u8(acc[0], acc[1], acc[2], 38)
    } else {
        rgba_u8(acc[0], acc[1], acc[2], 58)
    };
    let rim_col = if pal.is_light {
        rgba_u8(15, 23, 42, 26)
    } else {
        rgba_u8(255, 255, 255, 34)
    };
    let mut box_el = div()
        .relative()
        .w(px(size_px))
        .h(px(size_px))
        .flex_shrink_0()
        .rounded(px(size_px * 0.5))
        .overflow_hidden()
        .bg(fallback_bg)
        .border_1()
        .border_color(rim_col)
        .flex()
        .items_center()
        .justify_center()
        .font_family("Golos Text")
        .text_size(px((size_px * 0.44).max(10.0)))
        .font_weight(FontWeight::BOLD)
        .text_color(if pal.is_light {
            pal.text_primary
        } else {
            rgba_u8(248, 250, 255, 235)
        })
        .child(initial);
    if let Some(image) = avatar {
        box_el = box_el
            .child(
                gpui::img(image)
                    .absolute()
                    .inset_0()
                    .w(px(size_px))
                    .h(px(size_px))
                    .rounded(px(size_px * 0.5)),
            )
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .rounded(px(size_px * 0.5))
                    .border_1()
                    .border_color(rim_col),
            );
    }
    box_el.into_any_element()
}

fn apply_fx_preset(current: &DspConfig, preset: DspPreset) -> DspConfig {
    let mut next = DspConfig::from_preset(preset);
    next.normalize_loudness = current.normalize_loudness;
    next.target_lufs = current.target_lufs;
    next.crossfade_secs = current.crossfade_secs;
    next.skip_silence = current.skip_silence;
    next.sweet_fades = current.sweet_fades;
    next.auto_headroom = current.auto_headroom;
    next.wasapi_exclusive = current.wasapi_exclusive;
    next
}

fn apply_fx_slider_value(this: &mut NimbusGpuiApp, slider_id: u8, frac: f32) {
    let frac = frac.clamp(0.0, 1.0);
    let mut cfg = this.audio.dsp_config();
    match slider_id {
        0 => {
            cfg.speed = (0.50 + (frac * 20.0).round() * 0.05).clamp(0.50, 1.50);
        }
        1 => {
            cfg.reverb_wet = frac;
            cfg.reverb_enabled = frac > 0.005;
        }
        2 => {
            cfg.reverb_room = (0.15 + frac * (0.96 - 0.15)).clamp(0.15, 0.96);
        }
        3 => {
            cfg.muffled_amount = if frac < 0.015 { 0.0 } else { frac };
        }
        4 => {
            cfg.vinyl_amount = if frac < 0.015 { 0.0 } else { frac };
        }
        _ => return,
    }
    let is_flat = (cfg.speed - 1.0).abs() < 0.005
        && !cfg.preserve_pitch
        && !cfg.reverb_enabled
        && cfg.reverb_wet <= 0.005
        && cfg.muffled_amount <= 0.005
        && cfg.vinyl_amount <= 0.005
        && !cfg.eq_enabled
        && cfg.bass_boost_db.abs() < 0.05
        && cfg.treble_boost_db.abs() < 0.05;
    cfg.preset = if is_flat {
        DspPreset::Flat
    } else {
        DspPreset::Custom
    };
    this.audio.update_dsp(cfg);
}

/// Resolves synced `TrackLyrics` for `track_id` from live Karaoke state or SQLite lyrics cache.
fn resolve_track_lyrics_for_snippet(
    app: &NimbusGpuiApp,
    track_id: u64,
) -> Option<Arc<TrackLyrics>> {
    if let Some(ref cur) = app.hub.current_lyrics
        && cur.track_id == track_id
        && !cur.synced.is_empty()
    {
        return Some(Arc::new(cur.clone()));
    }
    let parsed = app.hub.api.storage().load_cached_lyrics(track_id)?;
    if parsed.synced.is_empty() {
        return None;
    }
    Some(Arc::new(parsed))
}

/// Slices synced lyrics for `[start_ms..end_ms]` while preserving generous surrounding context lines
/// (past lines above and upcoming lines below) and per-word ELRC timestamps.
fn slice_snippet_lyrics(
    lyr: &TrackLyrics,
    start_ms: u64,
    end_ms: u64,
) -> Vec<SnippetLyricLine> {
    if lyr.synced.is_empty() {
        return Vec::new();
    }
    let offset_ms = (lyr.offset_secs * 1000.0).round() as i64;
    let clip_start = start_ms as i64;
    let clip_end = end_ms as i64;
    let pad_before = 24_000_i64;
    let pad_after = 24_000_i64;

    let abs_start = |idx: usize| -> i64 {
        (lyr.synced[idx].time_secs * 1000.0).round() as i64 - offset_ms
    };
    let abs_end = |idx: usize| -> i64 {
        if let Some(es) = lyr.synced[idx].end_secs {
            (es * 1000.0).round() as i64 - offset_ms
        } else if idx + 1 < lyr.synced.len() {
            abs_start(idx + 1)
        } else {
            abs_start(idx) + 3_500
        }
    };

    let mut out = Vec::new();
    for (i, line) in lyr.synced.iter().enumerate() {
        if line.text.trim().is_empty() {
            continue;
        }
        let s_abs = abs_start(i);
        let e_abs = abs_end(i).max(s_abs + 400);
        if e_abs < clip_start - pad_before || s_abs > clip_end + pad_after {
            continue;
        }
        let rel_s = s_abs - clip_start;
        let rel_e = (e_abs - clip_start).max(rel_s + 400);
        let words: Vec<SnippetLyricWord> = line
            .words
            .iter()
            .filter(|w| !w.text.trim().is_empty())
            .map(|w| {
                let ws = (w.start_secs * 1000.0).round() as i64 - offset_ms - clip_start;
                let we = ((w.end_secs * 1000.0).round() as i64 - offset_ms - clip_start)
                    .max(ws + 90);
                SnippetLyricWord {
                    start_ms: ws,
                    end_ms: we,
                    text: w.text.trim().to_string(),
                }
            })
            .collect();
        out.push(SnippetLyricLine {
            start_ms: rel_s,
            end_ms: rel_e,
            text: line.text.trim().to_string(),
            words,
        });
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn open_snippet_modal_for_track(
    app: &mut NimbusGpuiApp,
    track: Track,
    start_ms: u64,
    end_ms: u64,
    from_karaoke: bool,
    lyrics_source: Option<Arc<TrackLyrics>>,
    accent_rgb: [u8; 3],
    cover_bytes: Option<Vec<u8>>,
) {
    let data_dir = app.audio.data_dir();
    {
        let mut job = SNIPPET_JOB.lock();
        if !job.busy && !job.downloading_ffmpeg {
            job.error = None;
            job.output_path = None;
            job.progress = 0.0;
            job.status.clear();
        }
        if !job.ffmpeg_checked || job.ffmpeg_path.as_ref().is_none_or(|p| !p.is_file()) {
            job.ffmpeg_path = find_ffmpeg(Some(&data_dir));
            job.ffmpeg_checked = true;
        }
    }
    let dur = track.duration_ms().max(15_000);
    let safe_start = start_ms.min(dur.saturating_sub(5_000));
    let safe_end = end_ms
        .max(safe_start + 5_000)
        .min(safe_start + 30_000)
        .min(dur);
    let final_start = if safe_end > safe_start { safe_start } else { 0 };
    let final_end = if safe_end > final_start {
        safe_end
    } else {
        dur.min(15_000)
    };
    let resolved_lyrics = lyrics_source.or_else(|| resolve_track_lyrics_for_snippet(app, track.id));
    app.snippet_modal = Some(SnippetModalRequest {
        track,
        start_ms: final_start,
        end_ms: final_end,
        from_karaoke,
        format: SnippetFormat::Vertical9x16,
        apply_fx: true,
        lyrics_source: resolved_lyrics,
        accent_rgb,
        cover_bytes,
    });
}

fn safe_snippet_filename(artist: &str, title: &str) -> String {
    let raw = format!("{artist} - {title}");
    let clean: String = raw
        .chars()
        .map(|c| {
            if matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
                '_'
            } else {
                c
            }
        })
        .collect();
    let trimmed = clean.trim().trim_matches('.');
    let clipped: String = trimmed.chars().take(64).collect();
    if clipped.is_empty() {
        "nimbus-snippet.mp4".to_string()
    } else {
        format!("{clipped} - snippet.mp4")
    }
}

fn launch_ffmpeg_download_job(app: &mut NimbusGpuiApp, cx: &mut Context<NimbusGpuiApp>) {
    let cancel = Arc::new(AtomicBool::new(false));
    {
        let mut job = SNIPPET_JOB.lock();
        if job.downloading_ffmpeg || job.busy {
            return;
        }
        job.downloading_ffmpeg = true;
        job.progress = 0.02;
        job.status = loc("Downloading FFmpeg…", "Скачивание FFmpeg…").to_string();
        job.error = None;
        job.cancel = Some(cancel.clone());
    }
    let net = app.audio.net_client();
    let data_dir = app.audio.data_dir();
    let waker = app.hub.wake_slot();
    let rt = app.hub.rt.clone();
    rt.spawn(async move {
        let w_prog = waker.clone();
        let res = download_ffmpeg_to_dir(&net, &data_dir, cancel, move |frac, msg| {
            {
                let mut j = SNIPPET_JOB.lock();
                j.progress = frac.clamp(0.0, 1.0);
                j.status = msg.to_string();
            }
            rc_ui_core::wake_ui(&w_prog);
        })
        .await;
        {
            let mut j = SNIPPET_JOB.lock();
            j.downloading_ffmpeg = false;
            j.cancel = None;
            match res {
                Ok(path) => {
                    j.ffmpeg_path = Some(path);
                    j.ffmpeg_checked = true;
                    j.progress = 1.0;
                    j.status = loc("FFmpeg ready", "FFmpeg готов").to_string();
                    j.error = None;
                }
                Err(e) => {
                    j.error = Some(e.to_string());
                    j.status.clear();
                }
            }
        }
        rc_ui_core::wake_ui(&waker);
    });
    cx.notify();
}

fn launch_video_snippet_export(
    app: &mut NimbusGpuiApp,
    req_ui: SnippetModalRequest,
    cx: &mut Context<NimbusGpuiApp>,
) {
    let ffmpeg_opt = SNIPPET_JOB.lock().ffmpeg_path.clone();
    let Some(ffmpeg_path) = ffmpeg_opt.filter(|p| p.is_file()) else {
        let mut j = SNIPPET_JOB.lock();
        j.error = Some(
            loc("FFmpeg is required to export MP4", "Для экспорта MP4 нужен FFmpeg").to_string(),
        );
        cx.notify();
        return;
    };

    let cancel = Arc::new(AtomicBool::new(false));
    {
        let mut j = SNIPPET_JOB.lock();
        if j.busy || j.downloading_ffmpeg {
            return;
        }
        j.busy = true;
        j.progress = 0.01;
        j.status = loc("Choose save location…", "Выбери место сохранения…").to_string();
        j.error = None;
        j.output_path = None;
        j.cancel = Some(cancel.clone());
    }

    let default_name = safe_snippet_filename(req_ui.track.user.display_name(), &req_ui.track.title);
    let out_dir = dirs_video_fallback();
    let audio = app.audio.clone();
    let dsp_config = audio.dsp_config();
    let waker = app.hub.wake_slot();
    let rt_handle = app.hub.rt.clone();
    let font_blobs = vec![
        Arc::new(GOLOS_REGULAR.to_vec()),
        Arc::new(GOLOS_MEDIUM.to_vec()),
        Arc::new(GOLOS_SEMIBOLD.to_vec()),
        Arc::new(GOLOS_BOLD.to_vec()),
    ];

    // CRITICAL: Run the native Win32 save dialog on a dedicated background thread (8 MB stack).
    // Calling `rfd::FileDialog::save_file()` directly inside a GPUI `on_click` handler runs a
    // nested modal message loop while GPUI holds `AppCell::borrow_mut()`, triggering a re-entrant
    // borrow panic across FFI (`panic_cannot_unwind` -> abort).
    let spawn_res = std::thread::Builder::new()
        .name("nimbus-snippet-export".into())
        .stack_size(8 * 1024 * 1024)
        .spawn(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| -> anyhow::Result<Option<PathBuf>> {
                let picked = rfd::FileDialog::new()
                    .set_title(loc("Save video snippet", "Сохранить видео-сниппет"))
                    .set_directory(&out_dir)
                    .set_file_name(&default_name)
                    .add_filter("MP4 Video", &["mp4"])
                    .save_file();
                let Some(raw_dest) = picked else {
                    return Ok(None);
                };
                let dest = if raw_dest.extension().is_none() {
                    raw_dest.with_extension("mp4")
                } else {
                    raw_dest
                };

                {
                    let mut j = SNIPPET_JOB.lock();
                    j.progress = 0.04;
                    j.status = loc("Preparing audio…", "Подготовка аудио…").to_string();
                }
                rc_ui_core::wake_ui(&waker);

                let (sr, stereo_pcm) = rt_handle.block_on(audio.fetch_track_pcm_range(
                    req_ui.track.clone(),
                    req_ui.start_ms,
                    req_ui.end_ms,
                    cancel.clone(),
                ))?;

                let cover_rgba = req_ui.cover_bytes.as_deref().and_then(|bytes| {
                    let dec = image::load_from_memory(bytes).ok()?;
                    let rgba = dec
                        .resize_to_fill(512, 512, image::imageops::FilterType::CatmullRom)
                        .to_rgba8();
                    Some((rgba.width(), rgba.height(), Arc::new(rgba.into_raw())))
                });

                let sliced_lyrics = req_ui
                    .lyrics_source
                    .as_deref()
                    .map(|l| slice_snippet_lyrics(l, req_ui.start_ms, req_ui.end_ms))
                    .unwrap_or_default();

                let export_req = VideoExportRequest {
                    output_path: dest,
                    format: req_ui.format,
                    title: req_ui.track.title.clone(),
                    artist: req_ui.track.user.display_name().to_string(),
                    accent_rgb: req_ui.accent_rgb,
                    cover_rgba,
                    lyrics: sliced_lyrics,
                    sample_rate: sr,
                    stereo_pcm,
                    apply_fx: req_ui.apply_fx,
                    dsp_config,
                    ffmpeg_path,
                    font_family: "Golos Text".to_string(),
                    font_blobs,
                };

                let w_prog = waker.clone();
                let out_path = export_video_snippet(&export_req, cancel.clone(), |prog| {
                    {
                        let mut j = SNIPPET_JOB.lock();
                        match prog {
                            ExportProgress::AudioProcessing => {
                                j.progress = 0.08;
                                j.status = loc("Processing audio & FX…", "Обработка аудио и FX…")
                                    .to_string();
                            }
                            ExportProgress::RenderingFrame { done, total } => {
                                let f = (done as f32) / (total.max(1) as f32);
                                j.progress = 0.14 + f * 0.80;
                                j.status = format!(
                                    "{} {done}/{total}",
                                    loc("Rendering frame", "Рендер кадра")
                                );
                            }
                            ExportProgress::Finalizing => {
                                j.progress = 0.96;
                                j.status = loc("Finalizing MP4…", "Сборка MP4…").to_string();
                            }
                        }
                    }
                    rc_ui_core::wake_ui(&w_prog);
                })?;

                Ok(Some(out_path))
            }));

            let mut toast_msg: Option<(String, rc_ui_core::hub::ToastKind)> = None;
            {
                let mut j = SNIPPET_JOB.lock();
                j.busy = false;
                j.cancel = None;
                match result {
                    Ok(Ok(Some(path))) => {
                        j.progress = 1.0;
                        j.output_path = Some(path);
                        j.status = loc("Snippet ready!", "Видео-сниппет готов!").to_string();
                        j.error = None;
                        toast_msg = Some((
                            loc("Video snippet saved", "Видео-сниппет сохранён").to_string(),
                            rc_ui_core::hub::ToastKind::Save,
                        ));
                    }
                    Ok(Ok(None)) => {
                        // User cancelled save dialog
                        j.progress = 0.0;
                        j.status.clear();
                        j.error = None;
                    }
                    Ok(Err(e)) => {
                        let msg = e.to_string();
                        j.error = Some(msg.clone());
                        j.status.clear();
                        toast_msg = Some((format!("MP4: {msg}"), rc_ui_core::hub::ToastKind::Error));
                    }
                    Err(_) => {
                        let msg = loc(
                            "Unexpected error while exporting MP4",
                            "Непредвиденная ошибка при экспорте MP4",
                        )
                        .to_string();
                        j.error = Some(msg.clone());
                        j.status.clear();
                        toast_msg = Some((msg, rc_ui_core::hub::ToastKind::Error));
                    }
                }
            }
            if let Some(t) = toast_msg {
                OVERLAY_UI.lock().pending_toasts.push(t);
            }
            rc_ui_core::wake_ui(&waker);
        });

    if let Err(e) = spawn_res {
        let mut j = SNIPPET_JOB.lock();
        j.busy = false;
        j.cancel = None;
        j.error = Some(format!(
            "{}: {e}",
            loc("Failed to start export thread", "Не удалось запустить поток экспорта")
        ));
        j.status.clear();
    }
    cx.notify();
}

fn dirs_video_fallback() -> PathBuf {
    if let Some(profile) = std::env::var_os("USERPROFILE") {
        let p = PathBuf::from(&profile).join("Videos");
        if p.is_dir() {
            return p;
        }
        let d = PathBuf::from(&profile).join("Desktop");
        if d.is_dir() {
            return d;
        }
    }
    std::env::temp_dir()
}

/// Reusable Anti-Garbage filter editor shared between the «Настроить волну» popover and Settings.
pub fn render_antigarbage_controls(
    app: &mut NimbusGpuiApp,
    pal: &GpuiPalette,
    id_prefix: &'static str,
    cx: &mut Context<NimbusGpuiApp>,
) -> AnyElement {
    let blocked_tags = app.hub.blocklist.blocked_tags.clone();
    let hidden_channels = app.hub.blocklist.hidden_channels.clone();
    let whole_word_only = app.hub.blocklist.whole_word_only;
    let allowed_tracks = app.hub.blocklist.allowed_tracks.clone();
    let tag_input_val = app.wave_block_tag_input.clone();

    let whole_word_row = div()
        .w_full()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(8.0))
        .child(
            div()
                .id((id_prefix, 902usize))
                .px(px(10.0))
                .py(px(4.5))
                .rounded(px(999.0))
                .bg(if whole_word_only {
                    pal.accent_soft
                } else {
                    pal.surface
                })
                .border_1()
                .border_color(if whole_word_only {
                    pal.accent
                } else {
                    pal.border
                })
                .flex()
                .items_center()
                .gap(px(5.0))
                .text_xs()
                .font_weight(FontWeight::MEDIUM)
                .text_color(if whole_word_only {
                    pal.accent
                } else {
                    pal.text_secondary
                })
                .cursor_pointer()
                .hover(|s| {
                    s.bg(if whole_word_only {
                        pal.accent_soft
                    } else {
                        pal.surface_hover
                    })
                })
                .on_click(cx.listener(|this, _, _, cx| {
                    this.hub.toggle_blocklist_whole_word();
                    cx.notify();
                }))
                .when(whole_word_only, |el| {
                    el.child(
                        icon_svg("icons/check.svg")
                            .size(px(11.0))
                            .text_color(pal.accent),
                    )
                })
                .child(loc("Whole words only", "Только целые слова")),
        )
        .child(
            div()
                .text_size(px(11.0))
                .text_color(pal.text_muted)
                .child(loc(
                    "Won't match inside words",
                    "Не трогает части слов",
                )),
        );

    let mut chips = div().flex().flex_wrap().gap(px(6.0));
    for (idx, &tag) in PRESET_BLOCK_TAGS.iter().enumerate() {
        let active = blocked_tags.iter().any(|t| t == tag);
        let tag_s = tag.to_string();
        chips = chips.child(
            div()
                .id((id_prefix, idx))
                .px(px(10.0))
                .py(px(4.5))
                .rounded(px(999.0))
                .bg(if active { pal.accent_soft } else { pal.surface })
                .border_1()
                .border_color(if active { pal.accent } else { pal.border })
                .text_xs()
                .font_weight(FontWeight::MEDIUM)
                .text_color(if active {
                    pal.accent
                } else {
                    pal.text_secondary
                })
                .cursor_pointer()
                .hover(|s| s.bg(if active { pal.accent_soft } else { pal.surface_hover }))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.hub.toggle_blocked_tag(&tag_s);
                    cx.notify();
                }))
                .child(tag),
        );
    }

    // Also render any custom user-added tags outside preset list with removable `×`
    let custom_tags: Vec<String> = blocked_tags
        .iter()
        .filter(|t| !PRESET_BLOCK_TAGS.contains(&t.as_str()))
        .cloned()
        .collect();
    if !custom_tags.is_empty() {
        for (i, ctag) in custom_tags.into_iter().enumerate() {
            let rm_tag = ctag.clone();
            chips = chips.child(
                div()
                    .id((id_prefix, 100 + i))
                    .px(px(10.0))
                    .py(px(4.5))
                    .rounded(px(999.0))
                    .bg(pal.accent_soft)
                    .border_1()
                    .border_color(pal.accent)
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .text_xs()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(pal.accent)
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.hub.remove_blocked_tag(&rm_tag);
                        cx.notify();
                    }))
                    .child(ctag)
                    .child("×"),
            );
        }
    }

    let add_row = div()
        .w_full()
        .flex()
        .items_center()
        .gap(px(8.0))
        .child(
            render_selectable_text_input(
                app,
                (id_prefix, 900usize),
                ActiveTextField::WaveBlockTag,
                &tag_input_val,
                loc("Custom word or tag…", "Своё слово или тег…"),
                pal,
                cx,
            )
            .flex_1()
            .min_w_0(),
        )
        .child(
            action_pill(
                (id_prefix, 901usize),
                loc("Add", "Добавить"),
                pal.surface,
                pal.text_primary,
                pal,
            )
            .flex_shrink_0()
            .on_click(cx.listener(|this, _, _, cx| {
                let tag = this.wave_block_tag_input.trim().to_string();
                if !tag.is_empty() {
                    this.hub.add_blocked_tag(&tag);
                    this.wave_block_tag_input.clear();
                    cx.notify();
                }
            })),
        );

    let mut root = div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(8.0))
        .child(
            div()
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(pal.text_primary)
                .child(loc("Anti-junk filter", "Анти-мусор")),
        )
        .child(
            div()
                .text_size(px(11.0))
                .text_color(pal.text_muted)
                .child(loc(
                    "Filters My Wave, Feed, and Similar tracks",
                    "Скрывает совпадения в «Моей волне», «Ленте» и «Похожих»",
                )),
        )
        .child(whole_word_row)
        .child(chips)
        .child(add_row);

    if !hidden_channels.is_empty() {
        let mut ch_list = div().w_full().flex().flex_wrap().gap(px(6.0));
        for (idx, ch) in hidden_channels.into_iter().enumerate() {
            let uid = ch.user_id;
            ch_list = ch_list.child(
                div()
                    .id((id_prefix, 500 + idx))
                    .px(px(10.0))
                    .py(px(4.0))
                    .rounded(px(999.0))
                    .bg(pal.surface)
                    .border_1()
                    .border_color(pal.border)
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .text_xs()
                    .text_color(pal.text_secondary)
                    .cursor_pointer()
                    .hover(|s| s.bg(pal.surface_hover))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.hub.unhide_channel(uid);
                        cx.notify();
                    }))
                    .child(ch.username)
                    .child(div().text_color(pal.text_muted).child("×")),
            );
        }
        root = root
            .child(
                div()
                    .pt(px(2.0))
                    .text_size(px(11.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(pal.text_secondary)
                    .child(loc("Hidden channels", "Скрытые каналы")),
            )
            .child(ch_list);
    }

    if !allowed_tracks.is_empty() {
        let mut allow_list = div().w_full().flex().flex_wrap().gap(px(6.0));
        for (idx, at) in allowed_tracks.into_iter().enumerate() {
            let tid = at.track_id;
            allow_list = allow_list.child(
                div()
                    .id((id_prefix, 700 + idx))
                    .max_w(px(280.0))
                    .px(px(10.0))
                    .py(px(4.0))
                    .rounded(px(999.0))
                    .bg(pal.surface)
                    .border_1()
                    .border_color(pal.border)
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .text_xs()
                    .text_color(pal.text_secondary)
                    .cursor_pointer()
                    .hover(|s| s.bg(pal.surface_hover))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.hub.remove_allowed_track(tid);
                        cx.notify();
                    }))
                    .child(
                        div()
                            .min_w_0()
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .truncate()
                            .child(at.label),
                    )
                    .child(div().flex_shrink_0().text_color(pal.text_muted).child("×")),
            );
        }
        root = root
            .child(
                div()
                    .pt(px(2.0))
                    .text_size(px(11.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(pal.text_secondary)
                    .child(loc(
                        "Track exceptions (never hidden)",
                        "Исключения (не скрываются)",
                    )),
            )
            .child(allow_list);
    }

    root.into_any_element()
}

/// Apple Music–inspired full-window «Караоке» view with smoothly lerped cover pigment,
/// kinetic synced lyrics, ad-libs, sleek scrubber, and organic audio ribbon.
pub fn render_karaoke_view(
    app: &mut NimbusGpuiApp,
    snap: &PlaybackSnapshot,
    pal: &GpuiPalette,
    cx: &mut Context<NimbusGpuiApp>,
) -> AnyElement {
    let cur = snap.current_track.clone();
    let cur_tid = cur.as_ref().map(|t| t.id).unwrap_or(0);
    let lyrics = app.hub.current_lyrics.clone();
    let win_w = app.viewport_size[0].max(900.0);
    let win_h = app.viewport_size[1].max(600.0);
    let art_sz = (win_h * 0.40).min(win_w * 0.26).clamp(248.0, 356.0).round();
    let playing = snap.state.is_active();
    let is_loading = snap.state == rc_audio::PlayState::Loading;
    let transp = rgba_u8(0, 0, 0, 0);
    let anim_on = app.hub.prefs.animations_enabled;
    let display_pos = if is_loading && snap.position_secs <= 0.001 {
        0.0
    } else {
        snap.position_secs
    };
    let prog = if (!is_loading || snap.position_secs > 0.001) && snap.duration_secs > 0.1 {
        (snap.position_secs / snap.duration_secs).clamp(0.0, 1.0) as f32
    } else {
        0.0
    };

    drain_pending_overlay_toasts(app);

    // Step Karaoke-local UI animations & comment minimum display / cooldown state machine
    let desired_comment = if app.hub.prefs.show_waveform_comments {
        app.karaoke_comment_active.clone()
    } else {
        None
    };
    let (
        offset_expanded,
        offset_anim,
        quote_mode,
        quote_range,
        quote_bar_anim,
        quote_busy,
        shown_comment,
        comment_alpha,
        comment_y,
        need_tick,
    ) = {
        let mut st = OVERLAY_UI.lock();
        let now = Instant::now();
        let dt_s = now.duration_since(st.last_tick).as_secs_f32().clamp(0.001, 0.05);
        st.last_tick = now;

        if st.quote_track_id != cur_tid {
            st.quote_track_id = cur_tid;
            st.quote_mode = false;
            st.quote_range = None;
            st.quote_anchor = None;
        }
        let mut active = false;
        let offset_expanded = st.offset_expanded;
        active |= step_anim(&mut st.offset_anim, offset_expanded, dt_s, anim_on);
        let bar_target_open = st.quote_mode || st.quote_range.is_some();
        active |= step_anim(&mut st.quote_bar_anim, bar_target_open, dt_s, anim_on);

        // Reset floating comment cleanly on track change
        if st.kar_cm_track_id != cur_tid {
            st.kar_cm_track_id = cur_tid;
            st.kar_cm_active = None;
            st.kar_cm_shown_at = None;
            st.kar_cm_cooldown_until = None;
            st.kar_cm_alpha = 0.0;
            st.kar_cm_y = 0.0;
        }

        let min_elapsed = st
            .kar_cm_shown_at
            .is_some_and(|t| now.duration_since(t) >= KARAOKE_COMMENT_MIN_DISPLAY);
        let in_cooldown = st
            .kar_cm_cooldown_until
            .is_some_and(|until| now < until);

        let cur_cm_id = st.kar_cm_active.as_ref().map(|c| c.id);
        let des_cm_id = desired_comment.as_ref().map(|c| c.id);

        if st.kar_cm_active.is_some() {
            // Keep displayed comment visible for at least 4.8s (even if source flickers)
            let want_swap = min_elapsed && des_cm_id != cur_cm_id;
            if want_swap {
                if anim_on && st.kar_cm_alpha > 0.02 {
                    let k = 1.0 - (-12.0 * dt_s).exp();
                    st.kar_cm_alpha += (0.0 - st.kar_cm_alpha) * k;
                    st.kar_cm_y += (-5.0 - st.kar_cm_y) * k;
                    active = true;
                } else {
                    st.kar_cm_active = None;
                    st.kar_cm_shown_at = None;
                    st.kar_cm_alpha = 0.0;
                    st.kar_cm_y = 0.0;
                    st.kar_cm_cooldown_until = Some(now + KARAOKE_COMMENT_COOLDOWN);
                    if desired_comment.is_some() {
                        active = true;
                    }
                }
            } else {
                if !min_elapsed {
                    active = true;
                }
                if anim_on && (st.kar_cm_alpha < 0.996 || st.kar_cm_y.abs() > 0.05) {
                    let k = 1.0 - (-9.5 * dt_s).exp();
                    st.kar_cm_alpha += (1.0 - st.kar_cm_alpha) * k;
                    st.kar_cm_y += (0.0 - st.kar_cm_y) * k;
                    active = true;
                } else {
                    st.kar_cm_alpha = 1.0;
                    st.kar_cm_y = 0.0;
                }
            }
        } else if let Some(next_cm) = desired_comment {
            if !in_cooldown {
                st.kar_cm_active = Some(next_cm);
                st.kar_cm_shown_at = Some(now);
                st.kar_cm_alpha = if anim_on { 0.0 } else { 1.0 };
                st.kar_cm_y = if anim_on { 6.0 } else { 0.0 };
                active = true;
            } else {
                active = true;
            }
        }

        (
            st.offset_expanded,
            st.offset_anim,
            st.quote_mode,
            st.quote_range,
            st.quote_bar_anim,
            st.quote_busy,
            st.kar_cm_active.clone(),
            st.kar_cm_alpha,
            st.kar_cm_y,
            active,
        )
    };
    if need_tick {
        schedule_overlay_tick(cx, 16);
    }

    // Cover-tinted fluid ambient backdrop over D3D11 Aurora
    let acc = pal.accent_rgb;
    let (bg_top, bg_bot) = if pal.is_light {
        let t = mix_u8([236, 240, 249], acc, 0.30);
        let b = mix_u8([226, 232, 244], acc, 0.16);
        (
            rgba_u8(t[0], t[1], t[2], 188),
            rgba_u8(b[0], b[1], b[2], 210),
        )
    } else {
        let t = mix_u8([10, 12, 18], acc, 0.34);
        let b = mix_u8([6, 8, 13], acc, 0.16);
        (
            rgba_u8(t[0], t[1], t[2], 178),
            rgba_u8(b[0], b[1], b[2], 214),
        )
    };

    // Unified tactile capsule scrubber (matches bottom dock & Dynamic Island)
    let scrubber = crate::views::render_timeline_scrubber(
        app,
        "karaoke_scrubber",
        prog,
        if is_loading {
            0.0
        } else {
            snap.buffered_fraction.clamp(0.0, 1.0)
        },
        snap.duration_secs,
        is_loading,
        app.hub.jam_is_guest(),
        pal,
        anim_on,
        cx,
    );

    // Left column: Artwork, Meta, Scrubber, Transport
    let liked = cur
        .as_ref()
        .is_some_and(|t| app.hub.liked_ids.contains(&t.id));
    let cur_like = cur.clone();
    let artist_id = cur.as_ref().map(|t| t.user.id);
    let left_col = div()
        .w(px(art_sz + 32.0))
        .flex_shrink_0()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(16.0))
        .child(
            div()
                .rounded(px(22.0))
                .shadow(vec![gpui::BoxShadow {
                    color: rgba_u8(0, 0, 0, if pal.is_light { 42 } else { 145 }).into(),
                    offset: point(px(0.0), px(22.0)),
                    blur_radius: px(54.0),
                    spread_radius: px(0.0),
                    inset: false,
                }])
                .child(crate::views::shell::render_karaoke_ambient_cover(
                    app,
                    snap,
                    art_sz,
                    22.0,
                    pal,
                    cx,
                )),
        )
        .child(
            div()
                .w(px(art_sz))
                .flex()
                .items_center()
                .justify_between()
                .gap(px(10.0))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .child(
                            div()
                                .w_full()
                                .text_size(px(22.0))
                                .font_weight(FontWeight::BOLD)
                                .text_color(pal.text_primary)
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .truncate()
                                .child(cur.as_ref().map(|t| t.title.clone()).unwrap_or_else(
                                    || loc("No track playing", "Ничего не играет").into(),
                                )),
                        )
                        .child(
                            div()
                                .w_full()
                                .min_w_0()
                                .flex()
                                .items_center()
                                .child(crate::views::artist_name_link_with(
                                    "karaoke_artist",
                                    crate::views::hover_key_str("karaoke_artist"),
                                    cur.as_ref()
                                        .map(|t| t.user.display_name().to_string())
                                        .unwrap_or_default(),
                                    artist_id.is_some_and(|id| id > 0),
                                    15.0,
                                    FontWeight::MEDIUM,
                                    pal.text_secondary,
                                    pal.text_primary,
                                    pal,
                                    app.hub.prefs.animations_enabled
                                        && !app.hub.prefs.performance_profile.is_lite(),
                                    cx,
                                    move |this, cx| {
                                        if let Some(aid) = artist_id {
                                            this.set_karaoke_mode(false);
                                            this.hub.open_artist(aid);
                                            cx.notify();
                                        }
                                    },
                                )),
                        ),
                )
                .children(cur_like.map(|tr| {
                    let kh_hkey = crate::views::hover_key_str("karaoke_heart");
                    let (kh_dip, kh_flash) = crate::views::btn_press_envelope(kh_hkey, anim_on);
                    crate::views::icon_btn_smooth(
                        "karaoke_heart",
                        "karaoke_heart",
                        if liked {
                            "icons/heart_filled.svg"
                        } else {
                            "icons/heart.svg"
                        },
                        36.0,
                        (19.0 + kh_dip * 3.4).clamp(15.0, 23.0),
                        if liked {
                            pal.heart_red
                        } else {
                            pal.text_secondary
                        },
                        if liked {
                            pal.heart_red
                        } else {
                            pal.text_primary
                        },
                        mix_rgba(
                            transp,
                            rgba_u8(acc[0], acc[1], acc[2], if pal.is_light { 36 } else { 48 }),
                            kh_flash * 0.7,
                        ),
                        neutral_tint(pal.is_light, 28, 20),
                        0.12,
                        anim_on,
                        cx,
                    )
                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                        cx.stop_propagation();
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        crate::views::trigger_btn_press(kh_hkey);
                        this.trigger_like(&tr);
                        cx.notify();
                    }))
                })),
        )
        .child(
            div()
                .w(px(art_sz))
                .flex()
                .items_center()
                .gap(px(10.0))
                .child(crate::views::render_tabular_time(
                    format_time_secs(display_pos),
                    36.0,
                    pal.text_secondary,
                    false,
                ))
                .child(scrubber)
                .child(crate::views::render_tabular_time(
                    format_time_secs(snap.duration_secs),
                    36.0,
                    pal.text_secondary,
                    true,
                )),
        )
        .child(
            div()
                .pt(px(2.0))
                .pb(px(2.0))
                .flex()
                .items_center()
                .justify_center()
                .gap(px(20.0))
                .child({
                    let kprev_hkey = crate::views::hover_key_str("karaoke_prev");
                    let (kp_dip, kp_flash) = crate::views::btn_press_envelope(kprev_hkey, anim_on);
                    crate::views::icon_btn_smooth(
                        "karaoke_prev",
                        "karaoke_prev",
                        "icons/prev.svg",
                        44.0,
                        (20.0 + kp_dip * 3.2).clamp(16.0, 24.0),
                        pal.text_secondary,
                        pal.text_primary,
                        mix_rgba(
                            transp,
                            rgba_u8(acc[0], acc[1], acc[2], if pal.is_light { 36 } else { 48 }),
                            kp_flash * 0.7,
                        ),
                        neutral_tint(pal.is_light, 28, 20),
                        0.12,
                        anim_on,
                        cx,
                    )
                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                        cx.stop_propagation();
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        crate::views::trigger_btn_press(kprev_hkey);
                        this.player_prev_track();
                        cx.notify();
                    }))
                })
                .child({
                    let kplay_hkey = crate::views::hover_key_str("karaoke_play");
                    let kplay_ht = crate::views::hover_progress(kplay_hkey, 135.0, anim_on);
                    let (kplay_dip, kplay_flash) =
                        crate::views::btn_press_envelope(kplay_hkey, anim_on);
                    let k_bg: gpui::Background = if pal.is_light {
                        let top_c = rc_ui_core::theme::adaptive_tint_rgb(38, acc, 0.24, None);
                        let bot_c = rc_ui_core::theme::adaptive_tint_rgb(18, acc, 0.18, None);
                        linear_gradient(
                            145.0,
                            linear_color_stop(
                                rgba_u8(
                                    top_c[0],
                                    top_c[1],
                                    top_c[2],
                                    (198.0 + kplay_ht * 30.0 + kplay_flash * 26.0).min(255.0) as u8,
                                ),
                                0.0,
                            ),
                            linear_color_stop(
                                rgba_u8(
                                    bot_c[0],
                                    bot_c[1],
                                    bot_c[2],
                                    (222.0 + kplay_ht * 22.0 + kplay_flash * 20.0).min(255.0) as u8,
                                ),
                                1.0,
                            ),
                        )
                    } else {
                        let top_c = rc_ui_core::theme::adaptive_tint_rgb(245, acc, 0.24, None);
                        let bot_c = rc_ui_core::theme::adaptive_tint_rgb(212, acc, 0.30, None);
                        linear_gradient(
                            145.0,
                            linear_color_stop(
                                rgba_u8(
                                    top_c[0],
                                    top_c[1],
                                    top_c[2],
                                    (54.0 + kplay_ht * 36.0 + kplay_flash * 56.0).min(255.0) as u8,
                                ),
                                0.0,
                            ),
                            linear_color_stop(
                                rgba_u8(
                                    bot_c[0],
                                    bot_c[1],
                                    bot_c[2],
                                    (26.0 + kplay_ht * 26.0 + kplay_flash * 36.0).min(255.0) as u8,
                                ),
                                1.0,
                            ),
                        )
                    };
                    let k_rim = rgba_u8(
                        255,
                        255,
                        255,
                        (76.0 + kplay_ht * 48.0 + kplay_flash * 92.0).min(255.0) as u8,
                    );
                    let k_fg = rgba_u8(248, 250, 255, 252);
                    let kw = (64.0 + kplay_dip * 5.5).clamp(56.0, 70.0);
                    let kh = (54.0 + kplay_dip * 4.5).clamp(47.0, 59.0);
                    let ki = (22.0 + kplay_ht * 1.6 + kplay_dip * 4.2).clamp(16.0, 27.0);
                    div()
                        .id("karaoke_play")
                        .w(px(kw))
                        .h(px(kh))
                        .rounded(px(18.0 + kplay_dip * 2.0))
                        .bg(k_bg)
                        .border_1()
                        .border_color(k_rim)
                        .shadow(vec![
                            gpui::BoxShadow {
                                color: rgba_u8(
                                    acc[0],
                                    acc[1],
                                    acc[2],
                                    (if pal.is_light { 32.0 } else { 42.0 }
                                        + kplay_ht * 48.0
                                        + kplay_flash * 96.0)
                                        .min(220.0) as u8,
                                )
                                .into(),
                                offset: point(px(0.0), px(6.0)),
                                blur_radius: px(22.0 + kplay_ht * 10.0 + kplay_flash * 14.0),
                                spread_radius: px(kplay_flash * 3.0),
                                inset: false,
                            },
                            gpui::BoxShadow {
                                color: rgba_u8(0, 0, 0, if pal.is_light { 26 } else { 112 }).into(),
                                offset: point(px(0.0), px(10.0)),
                                blur_radius: px(26.0),
                                spread_radius: px(0.0),
                                inset: false,
                            },
                        ])
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .on_hover(cx.listener(move |_, hovered: &bool, _, cx| {
                            crate::views::set_hover_state(kplay_hkey, *hovered);
                            cx.notify();
                        }))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                            cx.stop_propagation();
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            crate::views::trigger_btn_press(kplay_hkey);
                            this.player_toggle_play_pause();
                            cx.notify();
                        }))
                        .child(if is_loading {
                            crate::views::render_loading_spinner(
                                ki,
                                k_fg,
                                app.anim_elapsed_secs(),
                            )
                        } else {
                            icon_svg(if playing {
                                "icons/pause.svg"
                            } else {
                                "icons/play.svg"
                            })
                            .size(px(ki))
                            .opacity(1.0 - kplay_flash * 0.22)
                            .text_color(k_fg)
                            .into_any_element()
                        })
                })
                .child({
                    let knext_hkey = crate::views::hover_key_str("karaoke_next");
                    let (kn_dip, kn_flash) = crate::views::btn_press_envelope(knext_hkey, anim_on);
                    crate::views::icon_btn_smooth(
                        "karaoke_next",
                        "karaoke_next",
                        "icons/next.svg",
                        44.0,
                        (20.0 + kn_dip * 3.2).clamp(16.0, 24.0),
                        pal.text_secondary,
                        pal.text_primary,
                        mix_rgba(
                            transp,
                            rgba_u8(acc[0], acc[1], acc[2], if pal.is_light { 36 } else { 48 }),
                            kn_flash * 0.7,
                        ),
                        neutral_tint(pal.is_light, 28, 20),
                        0.12,
                        anim_on,
                        cx,
                    )
                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                        cx.stop_propagation();
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        crate::views::trigger_btn_press(knext_hkey);
                        this.player_next_track();
                        cx.notify();
                    }))
                }),
        )
        // Single-row ghost action bar matched to cover width (`Sync`, `Quote`, `Snippet`),
        // with expandable offset controls revealed cleanly on a slim sub-row underneath.
        .child({
            let ghost_bg = neutral_tint(pal.is_light, 12, 9);
            let ghost_bg_active = neutral_tint(pal.is_light, 28, 20);
            let ghost_hov = neutral_tint(pal.is_light, 24, 17);
            let ghost_border = neutral_tint(pal.is_light, 22, 16);
            let lyr_for_cur = lyrics
                .as_ref()
                .filter(|lyr| cur.as_ref().is_some_and(|t| t.id == lyr.track_id));
            let has_synced_ctrl = lyr_for_cur.is_some_and(|l| !l.synced.is_empty());
            let offset_ms = lyr_for_cur
                .map(|l| (l.offset_secs * 1000.0).round() as i64)
                .unwrap_or(0);
            let has_offset = offset_ms != 0;
            let off_eased = ease_out_cubic(offset_anim);

            let mut wrapper = div()
                .w(px(art_sz))
                .flex()
                .flex_col()
                .items_center()
                .gap(px(6.0));

            let mut row = div()
                .w_full()
                .flex()
                .flex_nowrap()
                .items_center()
                .justify_between()
                .gap(px(6.0));

            if has_synced_ctrl {
                let off_label = if has_offset {
                    format!("{:+.2}s", offset_ms as f64 / 1000.0)
                } else {
                    loc("Sync", "Синхр.").to_string()
                };
                let off_hkey = crate::views::hover_key_str("kar_offset_toggle_btn");
                let off_ht = crate::views::hover_progress(off_hkey, 135.0, anim_on);
                let (off_dip, off_flash) = crate::views::btn_press_envelope(off_hkey, anim_on);
                let off_base_bg = if offset_expanded || has_offset {
                    ghost_bg_active
                } else {
                    ghost_bg
                };
                let off_bg = mix_rgba(
                    mix_rgba(off_base_bg, ghost_hov, off_ht),
                    rgba_u8(acc[0], acc[1], acc[2], if pal.is_light { 44 } else { 58 }),
                    off_flash * 0.65,
                );
                let off_border = mix_rgba(
                    if offset_expanded || has_offset {
                        rgba_u8(pal.accent_rgb[0], pal.accent_rgb[1], pal.accent_rgb[2], 125)
                    } else {
                        ghost_border
                    },
                    rgba_u8(255, 255, 255, if pal.is_light { 62 } else { 78 }),
                    off_ht * 0.72 + off_flash * 0.28,
                );
                let off_fg = if has_offset {
                    pal.accent
                } else {
                    mix_rgba(
                        if offset_expanded { pal.text_primary } else { pal.text_secondary },
                        pal.text_primary,
                        off_ht.max(off_flash * 0.8),
                    )
                };
                row = row.child(
                    div()
                        .id("kar_offset_toggle_btn")
                        .flex_1()
                        .min_w_0()
                        .h(px((29.0 + off_dip * 2.0).clamp(25.0, 32.0)))
                        .px(px(8.0))
                        .rounded(px(999.0))
                        .bg(off_bg)
                        .border_1()
                        .border_color(off_border)
                        .shadow(vec![gpui::BoxShadow {
                            color: rgba_u8(
                                acc[0],
                                acc[1],
                                acc[2],
                                (off_ht * 34.0 + off_flash * 52.0).round() as u8,
                            )
                            .into(),
                            offset: point(px(0.0), px(2.0)),
                            blur_radius: px(10.0 + off_ht * 6.0),
                            spread_radius: px(0.0),
                            inset: false,
                        }])
                        .flex()
                        .items_center()
                        .justify_center()
                        .gap(px(5.0))
                        .cursor_pointer()
                        .text_size(px(11.0 + off_ht * 0.25))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(off_fg)
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .on_hover(cx.listener(move |_, hovered: &bool, _, cx| {
                            crate::views::set_hover_state(off_hkey, *hovered);
                            cx.notify();
                        }))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |_, _, _, cx| {
                            cx.stop_propagation();
                            crate::views::trigger_btn_press(off_hkey);
                            {
                                let mut st = OVERLAY_UI.lock();
                                st.offset_expanded = !st.offset_expanded;
                            }
                            cx.notify();
                        }))
                        .child(
                            icon_svg("icons/eq.svg")
                                .size(px(12.0 + off_ht * 1.1 + off_dip * 1.8))
                                .flex_shrink_0()
                                .text_color(if has_offset {
                                    pal.accent
                                } else {
                                    off_fg
                                }),
                        )
                        .child(off_label),
                );

                // Share quote card button
                let active_idx_for_btn = lyr_for_cur.and_then(|l| {
                    match l.playback_cursor(snap.position_secs, snap.duration_secs) {
                        Some(rc_core::lyrics::LyricCursor::ActiveLine { idx, .. }) => Some(idx),
                        _ => None,
                    }
                });
                let qt_hkey = crate::views::hover_key_str("kar_quote_btn");
                let qt_ht = crate::views::hover_progress(qt_hkey, 135.0, anim_on);
                let (qt_dip, qt_flash) = crate::views::btn_press_envelope(qt_hkey, anim_on);
                let qt_base_bg = if quote_mode { ghost_bg_active } else { ghost_bg };
                let qt_bg = mix_rgba(
                    mix_rgba(qt_base_bg, ghost_hov, qt_ht),
                    rgba_u8(acc[0], acc[1], acc[2], if pal.is_light { 44 } else { 58 }),
                    qt_flash * 0.65,
                );
                let qt_border = mix_rgba(
                    if quote_mode {
                        rgba_u8(pal.accent_rgb[0], pal.accent_rgb[1], pal.accent_rgb[2], 125)
                    } else {
                        ghost_border
                    },
                    rgba_u8(255, 255, 255, if pal.is_light { 62 } else { 78 }),
                    qt_ht * 0.72 + qt_flash * 0.28,
                );
                let qt_fg = mix_rgba(
                    if quote_mode { pal.text_primary } else { pal.text_secondary },
                    pal.text_primary,
                    qt_ht.max(qt_flash * 0.8),
                );
                row = row.child(
                    div()
                        .id("kar_quote_btn")
                        .flex_1()
                        .min_w_0()
                        .h(px((29.0 + qt_dip * 2.0).clamp(25.0, 32.0)))
                        .px(px(8.0))
                        .rounded(px(999.0))
                        .bg(qt_bg)
                        .border_1()
                        .border_color(qt_border)
                        .shadow(vec![gpui::BoxShadow {
                            color: rgba_u8(
                                acc[0],
                                acc[1],
                                acc[2],
                                (qt_ht * 34.0 + qt_flash * 52.0).round() as u8,
                            )
                            .into(),
                            offset: point(px(0.0), px(2.0)),
                            blur_radius: px(10.0 + qt_ht * 6.0),
                            spread_radius: px(0.0),
                            inset: false,
                        }])
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .justify_center()
                        .gap(px(5.0))
                        .text_size(px(11.0 + qt_ht * 0.25))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(qt_fg)
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .on_hover(cx.listener(move |_, hovered: &bool, _, cx| {
                            crate::views::set_hover_state(qt_hkey, *hovered);
                            cx.notify();
                        }))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |_, _, _, cx| {
                            cx.stop_propagation();
                            crate::views::trigger_btn_press(qt_hkey);
                            {
                                let mut st = OVERLAY_UI.lock();
                                st.quote_track_id = cur_tid;
                                if st.quote_mode {
                                    st.quote_mode = false;
                                    st.quote_range = None;
                                    st.quote_anchor = None;
                                } else {
                                    st.quote_mode = true;
                                    if let Some(ai) = active_idx_for_btn {
                                        st.quote_anchor = Some(ai);
                                        st.quote_range = Some((ai, ai));
                                    }
                                }
                            }
                            cx.notify();
                        }))
                        .child(
                            icon_svg("icons/lyrics.svg")
                                .size(px(12.0 + qt_ht * 1.1 + qt_dip * 1.8))
                                .flex_shrink_0()
                                .text_color(if quote_mode {
                                    pal.accent
                                } else {
                                    qt_fg
                                }),
                        )
                        .child(loc("Quote", "Цитата")),
                );
            }
            if let Some(ref cur_tr) = snap.current_track {
                let tr_snip = cur_tr.clone();
                let pos_ms = (snap.position_secs.max(0.0) * 1000.0).round() as u64;
                let accent_c = pal.accent_rgb;
                let sn_hkey = crate::views::hover_key_str("kar_snippet_btn");
                let sn_ht = crate::views::hover_progress(sn_hkey, 135.0, anim_on);
                let (sn_dip, sn_flash) = crate::views::btn_press_envelope(sn_hkey, anim_on);
                let sn_bg = mix_rgba(
                    mix_rgba(ghost_bg, ghost_hov, sn_ht),
                    rgba_u8(acc[0], acc[1], acc[2], if pal.is_light { 44 } else { 58 }),
                    sn_flash * 0.65,
                );
                let sn_border = mix_rgba(
                    ghost_border,
                    rgba_u8(255, 255, 255, if pal.is_light { 62 } else { 78 }),
                    sn_ht * 0.72 + sn_flash * 0.28,
                );
                let sn_fg = mix_rgba(pal.text_secondary, pal.text_primary, sn_ht.max(sn_flash * 0.8));
                row = row.child(
                    div()
                        .id("kar_snippet_btn")
                        .flex_1()
                        .min_w_0()
                        .h(px((29.0 + sn_dip * 2.0).clamp(25.0, 32.0)))
                        .px(px(8.0))
                        .rounded(px(999.0))
                        .bg(sn_bg)
                        .border_1()
                        .border_color(sn_border)
                        .shadow(vec![gpui::BoxShadow {
                            color: rgba_u8(
                                acc[0],
                                acc[1],
                                acc[2],
                                (sn_ht * 34.0 + sn_flash * 52.0).round() as u8,
                            )
                            .into(),
                            offset: point(px(0.0), px(2.0)),
                            blur_radius: px(10.0 + sn_ht * 6.0),
                            spread_radius: px(0.0),
                            inset: false,
                        }])
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .justify_center()
                        .gap(px(5.0))
                        .text_size(px(11.0 + sn_ht * 0.25))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(sn_fg)
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .on_hover(cx.listener(move |_, hovered: &bool, _, cx| {
                            crate::views::set_hover_state(sn_hkey, *hovered);
                            cx.notify();
                        }))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            crate::views::trigger_btn_press(sn_hkey);
                            let (mut s_ms, mut e_ms, mut from_kar) = (
                                pos_ms,
                                pos_ms.saturating_add(15_000),
                                false,
                            );
                            let lyr_arc = this
                                .hub
                                .current_lyrics
                                .clone()
                                .filter(|l| l.track_id == tr_snip.id && !l.synced.is_empty())
                                .map(Arc::new);
                            let offset_ms = lyr_arc
                                .as_ref()
                                .map_or(0i64, |l| (l.offset_secs * 1000.0).round() as i64);
                            if let Some(ref lyr) = lyr_arc {
                                let line_ms = |idx: usize| -> u64 {
                                    let t = (lyr.synced[idx].time_secs * 1000.0).round() as u64;
                                    t.saturating_add_signed(-offset_ms)
                                };
                                let line_end_ms = |idx: usize| -> u64 {
                                    if let Some(es) = lyr.synced[idx].end_secs {
                                        ((es * 1000.0).round() as u64)
                                            .saturating_add_signed(-offset_ms)
                                    } else if idx + 1 < lyr.synced.len() {
                                        line_ms(idx + 1)
                                    } else {
                                        line_ms(idx).saturating_add(3_500)
                                    }
                                };
                                let sel_range = {
                                    let st = OVERLAY_UI.lock();
                                    if st.quote_track_id == tr_snip.id {
                                        st.quote_range
                                    } else {
                                        None
                                    }
                                };
                                if let Some((lo, hi)) = sel_range {
                                    let lo_c = lo.min(lyr.synced.len() - 1);
                                    let hi_c = hi.min(lyr.synced.len() - 1).min(lo_c + 5);
                                    let first_t = line_ms(lo_c);
                                    let last_end = line_end_ms(hi_c);
                                    s_ms = first_t.saturating_sub(500);
                                    e_ms = last_end.saturating_add(500).max(s_ms + 4_000);
                                    from_kar = true;
                                }
                            }
                            let cover_b =
                                this.cover_cur_image.as_ref().map(|img| img.bytes().to_vec());
                            open_snippet_modal_for_track(
                                this,
                                tr_snip.clone(),
                                s_ms,
                                e_ms,
                                from_kar,
                                lyr_arc,
                                accent_c,
                                cover_b,
                            );
                            cx.notify();
                        }))
                        .child(
                            icon_svg("icons/reels.svg")
                                .size(px(12.0 + sn_ht * 1.1 + sn_dip * 1.8))
                                .flex_shrink_0()
                                .text_color(sn_fg),
                        )
                        .child(loc("Snippet", "Сниппет")),
                );
            }
            wrapper = wrapper.child(row);

            if has_synced_ctrl && off_eased > 0.02 {
                let off_tid = cur_tid;
                let off_btn_label = if has_offset {
                    format!("{:+.2}s", offset_ms as f64 / 1000.0)
                } else {
                    "0.00s".to_string()
                };
                let step_pill = |id: &'static str, label: &'static str, delta_ms: i64| {
                    div()
                        .id(id)
                        .h(px(20.0))
                        .px(px(7.0))
                        .rounded(px(999.0))
                        .flex()
                        .items_center()
                        .text_size(px(10.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(pal.text_primary)
                        .cursor_pointer()
                        .hover(move |s| s.bg(ghost_hov))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.hub.nudge_lyrics_offset_ms(off_tid, delta_ms);
                            cx.notify();
                        }))
                        .child(label)
                };
                let active_line_time_for_snap = lyr_for_cur.and_then(|l| {
                    let idx = match l.playback_cursor(snap.position_secs, snap.duration_secs) {
                        Some(rc_core::lyrics::LyricCursor::ActiveLine { idx, .. }) => idx,
                        _ => 0,
                    };
                    l.synced.get(idx).map(|ln| ln.time_secs)
                });
                let snap_pos_secs = snap.position_secs;
                let auto_synced_lines = lyr_for_cur.map(|l| l.synced.clone());
                wrapper = wrapper
                    .child(
                        div()
                            .id("kar_offset_subrow")
                            .opacity(off_eased)
                            .h(px(26.0))
                            .px(px(4.0))
                            .rounded(px(999.0))
                            .bg(ghost_bg_active)
                            .border_1()
                            .border_color(ghost_border)
                            .flex()
                            .items_center()
                            .gap(px(1.0))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .child(step_pill("kar_off_m500", "−0.5", -500))
                            .child(step_pill("kar_off_m100", "−0.1", -100))
                            .child(
                                div()
                                    .id("kar_off_zero")
                                    .h(px(20.0))
                                    .px(px(8.0))
                                    .rounded(px(999.0))
                                    .flex()
                                    .items_center()
                                    .text_size(px(10.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(if has_offset {
                                        pal.accent
                                    } else {
                                        pal.text_muted
                                    })
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(ghost_hov))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.hub.reset_lyrics_offset(off_tid);
                                        cx.notify();
                                    }))
                                    .child(off_btn_label),
                            )
                            .child(step_pill("kar_off_p100", "+0.1", 100))
                            .child(step_pill("kar_off_p500", "+0.5", 500)),
                    )
                    .child(
                        div()
                            .id("kar_offset_actions_row")
                            .opacity(off_eased)
                            .flex()
                            .items_center()
                            .justify_center()
                            .gap(px(5.0))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .children(active_line_time_for_snap.map(|line_t| {
                                div()
                                    .id("kar_off_snap_now")
                                    .h(px(22.0))
                                    .px(px(9.0))
                                    .rounded(px(999.0))
                                    .bg(ghost_bg)
                                    .border_1()
                                    .border_color(ghost_border)
                                    .flex()
                                    .items_center()
                                    .text_size(px(10.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pal.text_secondary)
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(ghost_hov).text_color(pal.text_primary))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.hub.align_lyrics_line_to_pos(
                                            off_tid,
                                            line_t,
                                            snap_pos_secs,
                                        );
                                        cx.notify();
                                    }))
                                    .child(loc("Now · Alt+Click", "Сейчас · Alt+клик"))
                            }))
                            .children(auto_synced_lines.map(|lines| {
                                div()
                                    .id("kar_off_auto_align")
                                    .h(px(22.0))
                                    .px(px(9.0))
                                    .rounded(px(999.0))
                                    .bg(ghost_bg)
                                    .border_1()
                                    .border_color(ghost_border)
                                    .flex()
                                    .items_center()
                                    .text_size(px(10.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pal.accent)
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(ghost_hov))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        match this.audio.estimate_lyrics_offset(off_tid, &lines, 8.0) {
                                            Some((shift, conf)) if shift.abs() >= 0.08 && conf >= 0.16 => {
                                                let ms = (shift * 1000.0).round() as i64;
                                                this.hub.set_lyrics_offset_ms(off_tid, ms);
                                                this.hub.push_toast_with_kind(
                                                    rc_ui_core::hub::ToastKind::Success,
                                                    format!(
                                                        "{}: {:+.2}s ({:.0}%)",
                                                        loc("Auto-sync", "Автовыравнивание"),
                                                        shift,
                                                        conf * 100.0
                                                    ),
                                                );
                                            }
                                            Some(_) => {
                                                this.hub.push_toast_with_kind(
                                                    rc_ui_core::hub::ToastKind::Info,
                                                    loc(
                                                        "Auto-sync: timing already looks aligned",
                                                        "Автовыравнивание: сдвиг не требуется",
                                                    )
                                                    .to_string(),
                                                );
                                            }
                                            None => {
                                                this.hub.push_toast_with_kind(
                                                    rc_ui_core::hub::ToastKind::Info,
                                                    loc(
                                                        "Wait for more audio to buffer first",
                                                        "Подожди загрузки аудио и попробуй ещё раз",
                                                    )
                                                    .to_string(),
                                                );
                                            }
                                        }
                                        cx.notify();
                                    }))
                                    .child(loc("Auto", "Авто"))
                            })),
                    );
            }
            wrapper
        })
        // Sleek whisper-frosted live timed comment capsule (strictly Golos Text, crisp hierarchy)
        .child({
            let alpha = comment_alpha.clamp(0.0, 1.0);
            let mut slot = div()
                .relative()
                .w(px(art_sz))
                .min_h(px(58.0))
                .pt(px(2.0))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center();
            if let Some(c) = shown_comment.as_ref()
                && alpha > 0.015
            {
                let av = c
                    .user_avatar
                    .as_deref()
                    .and_then(|u| app.images.get_or_load(u));
                let body_txt = c.body.trim().replace('\n', " ");
                let card_bg = if pal.is_light {
                    let bg_rgb = rc_ui_core::theme::adaptive_tint_rgb(252, acc, 0.14, None);
                    rgba_u8(bg_rgb[0], bg_rgb[1], bg_rgb[2], 164)
                } else {
                    let bg_rgb = rc_ui_core::theme::adaptive_tint_rgb(32, acc, 0.30, None);
                    rgba_u8(bg_rgb[0], bg_rgb[1], bg_rgb[2], 88)
                };
                let card_rim = if pal.is_light {
                    rgba_u8(acc[0], acc[1], acc[2], 44)
                } else {
                    let rim_rgb = rc_ui_core::theme::adaptive_tint_rgb(246, acc, 0.24, None);
                    rgba_u8(rim_rgb[0], rim_rgb[1], rim_rgb[2], 42)
                };
                let time_bg = if pal.is_light {
                    rgba_u8(acc[0], acc[1], acc[2], 32)
                } else {
                    rgba_u8(acc[0], acc[1], acc[2], 54)
                };
                let name_fg = if pal.is_light {
                    rgba_u8(18, 22, 30, 240)
                } else {
                    let n_rgb = rc_ui_core::theme::adaptive_tint_rgb(250, acc, 0.10, None);
                    rgba_u8(n_rgb[0], n_rgb[1], n_rgb[2], 244)
                };
                let time_fg = if pal.is_light {
                    pal.text_secondary
                } else {
                    let t_rgb = rc_ui_core::theme::adaptive_tint_rgb(242, acc, 0.24, None);
                    rgba_u8(t_rgb[0], t_rgb[1], t_rgb[2], 228)
                };
                let body_fg = if pal.is_light {
                    rgba_u8(36, 40, 52, 228)
                } else {
                    let b_rgb = rc_ui_core::theme::adaptive_tint_rgb(242, acc, 0.10, None);
                    rgba_u8(b_rgb[0], b_rgb[1], b_rgb[2], 226)
                };
                slot = slot.child(
                    div()
                        .relative()
                        .top(px(comment_y))
                        .w_full()
                        .px(px(12.0))
                        .py(px(9.0))
                        .rounded(px(16.0))
                        .bg(card_bg)
                        .border_1()
                        .border_color(card_rim)
                        .shadow(vec![
                            gpui::BoxShadow {
                                color: rgba_u8(acc[0], acc[1], acc[2], if pal.is_light { 12 } else { 22 }).into(),
                                offset: point(px(0.0), px(4.0)),
                                blur_radius: px(18.0),
                                spread_radius: px(0.0),
                                inset: false,
                            },
                            gpui::BoxShadow {
                                color: rgba_u8(0, 0, 0, if pal.is_light { 14 } else { 42 }).into(),
                                offset: point(px(0.0), px(8.0)),
                                blur_radius: px(22.0),
                                spread_radius: px(0.0),
                                inset: false,
                            },
                        ])
                        .opacity(alpha)
                        .flex()
                        .items_center()
                        .gap(px(10.0))
                        .child(render_comment_avatar(av, &c.user_name, 28.0, pal))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .flex()
                                .flex_col()
                                .gap(px(2.5))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(6.0))
                                        .child(
                                            div()
                                                .min_w_0()
                                                .font_family("Golos Text")
                                                .text_size(px(12.0))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .line_height(px(15.0))
                                                .text_color(name_fg)
                                                .whitespace_nowrap()
                                                .overflow_hidden()
                                                .truncate()
                                                .child(c.user_name.clone()),
                                        )
                                        .child(
                                            div()
                                                .flex_shrink_0()
                                                .px(px(6.0))
                                                .py(px(1.5))
                                                .rounded(px(99.0))
                                                .bg(time_bg)
                                                .font_family("Golos Text")
                                                .text_size(px(10.5))
                                                .font_weight(FontWeight::MEDIUM)
                                                .line_height(px(12.0))
                                                .text_color(time_fg)
                                                .child(format_time_ms(c.timestamp_ms)),
                                        ),
                                )
                                .child(
                                    div()
                                        .w_full()
                                        .max_h(px(36.0))
                                        .overflow_hidden()
                                        .font_family("Golos Text")
                                        .text_size(px(12.5))
                                        .font_weight(FontWeight::NORMAL)
                                        .line_height(px(17.0))
                                        .text_color(body_fg)
                                        .child(body_txt),
                                ),
                        ),
                );
            }
            slot
        });

    // Determine whether track has synced or plain lyrics; prepare fallback comments & manual search
    let stage_h = (win_h - 120.0).clamp(380.0, 780.0);
    let anim_t = app.karaoke_anim.clamp(0.0, 1.0);
    let lift_y = (1.0 - anim_t) * 24.0;
    let lyrics_for_cur = lyrics
        .as_ref()
        .filter(|lyr| cur.as_ref().is_some_and(|t| t.id == lyr.track_id));
    let has_synced = lyrics_for_cur.is_some_and(|l| !l.synced.is_empty());
    let has_plain =
        lyrics_for_cur.is_some_and(|l| l.plain.as_ref().is_some_and(|p| !p.trim().is_empty()));
    let no_lyrics_found = cur.is_some() && !app.hub.lyrics_loading && !has_synced && !has_plain;
    let mut track_comments: Vec<rc_core::TrackComment> = if no_lyrics_found {
        cur.as_ref()
            .and_then(|t| app.hub.comments.get(&t.id))
            .map(|list| {
                list.iter()
                    .filter(|c| !c.body.trim().is_empty())
                    .cloned()
                    .collect()
            })
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    if !track_comments.is_empty() {
        track_comments.sort_by_key(|c| c.timestamp_ms);
    }

    let build_manual_search = |app: &NimbusGpuiApp,
                               cur: &Option<rc_core::Track>,
                               max_w_px: f32,
                               pal: &GpuiPalette,
                               cx: &mut Context<NimbusGpuiApp>| {
        let tr_search = cur.clone();
        let tr_retry = cur.clone();
        div()
            .w_full()
            .max_w(px(max_w_px))
            .p(px(16.0))
            .rounded(px(18.0))
            .bg(neutral_tint(pal.is_light, 16, 12))
            .border_1()
            .border_color(neutral_tint(pal.is_light, 28, 22))
            .flex()
            .flex_col()
            .gap(px(10.0))
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(pal.text_secondary)
                    .child(loc(
                        "Lyrics weren't found for this track",
                        "Текст для этого трека не найден",
                    )),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        render_selectable_text_input(
                            app,
                            "karaoke_lyrics_manual",
                            ActiveTextField::LyricsManualQuery,
                            &app.lyrics_manual_query,
                            loc("Artist - Track", "Артист - Трек"),
                            pal,
                            cx,
                        )
                        .flex_1()
                        .min_w_0(),
                    )
                    .children(tr_search.map(|tr| {
                        action_pill(
                            "karaoke_search_manual",
                            loc("Search", "Найти"),
                            pal.pill_active_bg,
                            pal.pill_active_fg,
                            pal,
                        )
                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                            cx.stop_propagation();
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            let q = this.lyrics_manual_query.clone();
                            if !q.trim().is_empty() {
                                this.hub.search_lyrics_custom(&tr, &q);
                            }
                            cx.notify();
                        }))
                    }))
                    .children(tr_retry.map(|tr| {
                        action_pill(
                            "karaoke_retry_lyrics",
                            loc("Refresh", "Обновить"),
                            pal.surface,
                            pal.text_primary,
                            pal,
                        )
                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                            cx.stop_propagation();
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.hub.refresh_lyrics_for_track(&tr);
                            cx.notify();
                        }))
                    })),
            )
    };

    // Centered single-column fallback when neither lyrics nor timed comments exist
    let center_single_col = no_lyrics_found && track_comments.is_empty();

    // Right column: Apple Music kinetic synced lyrics (constant font size/weight -> ZERO jitter!)
    let lyrics_col: Option<AnyElement> = if center_single_col {
        None
    } else if let Some(lyr) = lyrics_for_cur
        && has_synced
    {
        let n = lyr.synced.len();
        let display_pos = app
            .lyrics_display_pos
            .clamp(0.0, n.saturating_sub(1) as f32);
        let active_sz = if win_w < 1100.0 { 22.0 } else { 26.0 };
        let cursor = lyr.playback_cursor(snap.position_secs, snap.duration_secs);
        let eff_pos = lyr.effective_pos(snap.position_secs);
        let active_idx: Option<usize> = match cursor.as_ref() {
            Some(rc_core::lyrics::LyricCursor::ActiveLine { idx, .. }) => Some(*idx),
            _ => None,
        };
        // Apple Music–style instrumental countdown only for intros/breaks > 3.0s
        let countdown: Option<(f32, f64)> = match cursor.as_ref() {
            Some(rc_core::lyrics::LyricCursor::BeforeFirstLine {
                secs_until_next,
                intro_progress,
                ..
            }) if lyr.synced.first().is_some_and(|l| l.time_secs > 3.0) => {
                Some((*intro_progress, *secs_until_next))
            }
            Some(rc_core::lyrics::LyricCursor::InstrumentalBreak {
                prev_idx,
                next_idx: Some(ni),
                gap_progress,
                secs_until_next: Some(rem),
            }) => {
                let eff_end = lyr.line_effective_end(*prev_idx, snap.duration_secs);
                let next_start = lyr.synced.get(*ni).map(|l| l.time_secs).unwrap_or(eff_end);
                (next_start - eff_end > 3.0).then_some((*gap_progress, *rem))
            }
            _ => None,
        };

        // Constant uniform gap between distinct lyric lines inside a single flexbox column,
        // eliminating guessed wrap-height holes and collisions completely!
        const KAR_LINE_GAP: f32 = 16.0;
        let est_stage_w = (win_w * 0.44).clamp(280.0, 720.0);
        let w_bucket = (est_stage_w as u32) / 16;
        let f_key = (active_sz * 10.0) as u32;
        let lyr_tid = lyr.track_id;

        let center_idx = display_pos.round() as usize;
        let start = center_idx.saturating_sub(6);
        let end = (center_idx + 9).min(n);
        let center_y = stage_h * 0.42;

        // Measure cumulative Y strictly over non-empty lines inside the rendered window.
        let mut tops: Vec<f32> = Vec::with_capacity(end - start);
        let mut heights: Vec<f32> = Vec::with_capacity(end - start);
        let mut cur_y = 0.0_f32;
        for (idx, line) in lyr.synced.iter().enumerate().take(end).skip(start) {
            let txt = line.text.trim();
            if txt.is_empty() {
                tops.push(cur_y);
                heights.push(0.0);
                continue;
            }
            let h = karaoke_cached_height(lyr_tid, w_bucket, f_key, idx).unwrap_or_else(|| {
                estimate_lyric_line_height(txt, est_stage_w, active_sz, 1.30) + 10.0
            });
            tops.push(cur_y);
            heights.push(h);
            cur_y += h + KAR_LINE_GAP;
        }
        let lo_i = (display_pos.floor() as usize).clamp(start, end.saturating_sub(1));
        let hi_i = (lo_i + 1).min(end.saturating_sub(1));
        let frac = (display_pos - lo_i as f32).clamp(0.0, 1.0);
        let lo_rel = lo_i - start;
        let hi_rel = hi_i - start;
        let lo_c = tops[lo_rel] + heights[lo_rel] * 0.5;
        let hi_c = tops[hi_rel] + heights[hi_rel] * 0.5;
        let focus_y = lo_c + (hi_c - lo_c) * frac;
        let win_top_y = center_y - focus_y;

        let entity = cx.entity().clone();
        let is_user_browsing = app.lyrics_user_scrolled_at.is_some()
            || app.lyrics_scroll_offset.abs() > 0.15;
        let max_scroll_lines = n.saturating_sub(1) as f32;
        let live_idx_f = active_idx.unwrap_or(0) as f32;
        let mut stage = div()
            .id("karaoke_lyrics_stage")
            .group("karaoke_lyrics_grp")
            .relative()
            .flex_1()
            .h(px(stage_h))
            .overflow_hidden()
            .on_scroll(cx.listener(move |this, ev: &gpui::ScrollEvent, _, cx| {
                let dy = f32::from(ev.delta.pixel_delta(px(46.0)).y);
                if dy.abs() > 0.25 {
                    let delta_lines = -dy / 48.0;
                    let min_off = -live_idx_f - 0.5;
                    let max_off = (max_scroll_lines - live_idx_f).max(0.0) + 0.5;
                    this.lyrics_scroll_target =
                        (this.lyrics_scroll_target + delta_lines).clamp(min_off, max_off);
                    this.lyrics_user_scrolled_at = Some(Instant::now());
                    cx.stop_propagation();
                    cx.notify();
                }
            }));

        // Yandex/Apple-style clean 3-2-1 large digit countdown only during intros/breaks > 3.0s
        // (no horizontal bar, hidden while scrolling through lyrics below).
        if !is_user_browsing
            && let Some((_iprog, rem_secs)) = countdown
            && rem_secs > 0.0
            && rem_secs <= 3.0
        {
            let digit = (rem_secs.ceil() as u8).clamp(1, 3);
            let frac = (digit as f64 - rem_secs).clamp(0.0, 1.0) as f32;
            let enter = smoothstep((frac / 0.16).clamp(0.0, 1.0));
            let exit = smoothstep(((1.0 - frac) / 0.28).clamp(0.0, 1.0));
            let digit_alpha = (enter * exit).clamp(0.0, 1.0);
            let col_a = (digit_alpha * if pal.is_light { 210.0 } else { 235.0 }) as u8;
            if col_a > 2 {
                let cue_rgb = if pal.is_light { [16, 20, 32] } else { [255, 255, 255] };
                let scale_sz = 42.0 - frac * 10.0;
                let cue_y = (center_y - 54.0).max(12.0);
                stage = stage.child(
                    div()
                        .absolute()
                        .left(px(12.0))
                        .top(px(cue_y))
                        .h(px(48.0))
                        .flex()
                        .items_center()
                        .text_size(px(scale_sz))
                        .font_weight(FontWeight::BOLD)
                        .text_color(rgba_u8(cue_rgb[0], cue_rgb[1], cue_rgb[2], col_a))
                        .child(digit.to_string()),
                );
            }
        }

        let active_adlib = rgba_u8(
            acc[0].saturating_add(55),
            acc[1].saturating_add(55),
            acc[2].saturating_add(55),
            225,
        );
        let sel_bg = neutral_tint(pal.is_light, 28, 18);
        let sel_border = neutral_tint(pal.is_light, 44, 30);
        let hover_line_tint = neutral_tint(pal.is_light, 14, 9);

        let mut stack = div()
            .absolute()
            .left(px(4.0))
            .right(px(8.0))
            .top(px(win_top_y))
            .flex()
            .flex_col()
            .gap(px(KAR_LINE_GAP));

        for (rel, idx) in (start..end).enumerate() {
            let line = &lyr.synced[idx];
            if line.text.trim().is_empty() {
                continue;
            }
            let rel_idx = idx as f32 - display_pos;
            let dist = rel_idx.abs();
            let top_y = win_top_y + tops[rel];
            let bot_y = top_y + heights[rel];
            let is_selected = quote_range.is_some_and(|(lo, hi)| idx >= lo && idx <= hi);
            let line_hkey = crate::views::hover_key("kar_ln_hov", idx);
            let line_ht = crate::views::hover_progress(line_hkey, 135.0, anim_on);
            let edge_fade_top = ((bot_y + 6.0) / 90.0).clamp(0.0, 1.0);
            let edge_fade_bot = ((stage_h - top_y - 16.0) / 105.0).clamp(0.0, 1.0);
            // Smooth continuous opacity curve & color blend (no discrete font-size or weight jump!)
            let focus_t = (1.0 - (dist / 0.85)).clamp(0.0, 1.0);
            let base_opacity = (0.14 + 0.86 * (-dist * 0.62).exp()).clamp(0.12, 1.0);
            let boosted_opacity = (base_opacity + line_ht * (0.94 - base_opacity).max(0.0)).min(1.0);
            let eff_opacity = if is_selected {
                (boosted_opacity.max(0.92) * edge_fade_top * edge_fade_bot).clamp(0.0, 1.0)
            } else if quote_mode && quote_range.is_some() {
                (boosted_opacity * 0.62 * edge_fade_top * edge_fade_bot).clamp(0.0, 1.0)
            } else {
                (boosted_opacity * edge_fade_top * edge_fade_bot).clamp(0.0, 1.0)
            };
            let main_col = mix_rgba(
                pal.text_secondary,
                pal.text_primary,
                if is_selected { 1.0 } else { focus_t.max(line_ht * 0.88) },
            );
            let adlib_col = mix_rgba(
                pal.text_muted,
                active_adlib,
                if is_selected { 0.85 } else { focus_t.max(line_ht * 0.55) },
            );
            let raw_line_time_secs = line.time_secs;
            let seek_t = (line.time_secs - lyr.offset_secs).max(0.0);
            let cur_pos_for_align = snap.position_secs;
            let is_active_line = active_idx == Some(idx);

            // Honest word-by-word ONLY for real ELRC lines; whole-line fade for line-only LRC.
            let line_el = if !line.words.is_empty() {
                render_word_synced_lyric_line(
                    idx,
                    lyr_tid,
                    line,
                    lyr.offset_secs,
                    eff_pos,
                    is_active_line,
                    main_col,
                    adlib_col,
                    active_sz,
                    pal.is_light,
                    entity.clone(),
                )
            } else {
                render_stable_lyric_line(
                    &line.text,
                    None,
                    main_col,
                    adlib_col,
                    active_sz,
                    pal.is_light,
                )
            };

            let row_bg = if is_selected {
                sel_bg
            } else if line_ht > 0.01 {
                gpui::Rgba {
                    r: hover_line_tint.r,
                    g: hover_line_tint.g,
                    b: hover_line_tint.b,
                    a: hover_line_tint.a * line_ht * 1.45,
                }
            } else {
                transp
            };
            let row_border = if is_selected {
                sel_border
            } else if line_ht > 0.01 {
                rgba_u8(255, 255, 255, (line_ht * if pal.is_light { 24.0 } else { 22.0 }) as u8)
            } else {
                transp
            };

            stack = stack.child(
                div()
                    .id(("kar_ln", idx))
                    .relative()
                    .w_full()
                    .min_w_0()
                    .pl(px(12.0 + line_ht * 4.5))
                    .pr(px(12.0))
                    .py(px(5.0))
                    .rounded(px(12.0))
                    .bg(row_bg)
                    .border_1()
                    .border_color(row_border)
                    .opacity(eff_opacity.max(0.0))
                    .cursor_pointer()
                    .active(|s| s.opacity(0.76))
                    .on_hover(cx.listener(move |_, hovered: &bool, _, cx| {
                        crate::views::set_hover_state(line_hkey, *hovered);
                        cx.notify();
                    }))
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .child(
                        div().absolute().inset_0().child(
                            gpui::canvas(
                                move |_, _, _| (),
                                move |bounds, (), _, _| {
                                    karaoke_store_height(
                                        lyr_tid,
                                        w_bucket,
                                        f_key,
                                        idx,
                                        f32::from(bounds.size.height),
                                    );
                                },
                            )
                            .size_full(),
                        ),
                    )
                    .children(is_selected.then(|| {
                        div()
                            .w(px(3.0))
                            .h(px(active_sz * 0.92))
                            .flex_shrink_0()
                            .rounded(px(999.0))
                            .bg(pal.accent)
                    }))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                        cx.stop_propagation();
                    })
                    .on_click(cx.listener(move |this, ev: &ClickEvent, _, cx| {
                        cx.stop_propagation();
                        if ev.modifiers().alt {
                            this.hub.align_lyrics_line_to_pos(
                                lyr_tid,
                                raw_line_time_secs,
                                cur_pos_for_align,
                            );
                            let off_s = (raw_line_time_secs - cur_pos_for_align).clamp(-30.0, 30.0);
                            this.hub.push_toast_with_kind(
                                rc_ui_core::hub::ToastKind::Success,
                                format!(
                                    "{}: {:+.2}s",
                                    loc("Line synced", "Строка привязана"),
                                    off_s
                                ),
                            );
                            cx.notify();
                            return;
                        }
                        let shift = ev.modifiers().shift;
                        let handled_quote = {
                            let mut st = OVERLAY_UI.lock();
                            if shift || st.quote_mode {
                                select_quote_line(&mut st, lyr_tid, idx, shift);
                                true
                            } else {
                                false
                            }
                        };
                        if !handled_quote {
                            this.lyrics_user_scrolled_at = None;
                            this.lyrics_scroll_target = 0.0;
                            this.lyrics_scroll_offset = 0.0;
                            this.player_seek_seconds(seek_t);
                        }
                        cx.notify();
                    }))
                    .child(div().flex_1().min_w_0().child(line_el)),
            );
        }
        stage = stage.child(stack);

        // Floating pill while user is manually scrolling through lyrics (auto-resumes after 8s of playback idle,
        // and stays pinned while paused or selecting quote/snippet lines).
        if is_user_browsing {
            let sync_hkey = crate::views::hover_key_str("kar_resync_btn");
            let sync_ht = crate::views::hover_progress(sync_hkey, 125.0, anim_on);
            let pill_bottom = if quote_bar_anim >= 0.05 { 72.0 } else { 14.0 };
            stage = stage.child(
                div()
                    .id("kar_resync_pill")
                    .absolute()
                    .bottom(px(pill_bottom))
                    .right(px(16.0))
                    .px(px(12.0))
                    .py(px(6.0))
                    .rounded(px(999.0))
                    .bg(crate::views::lerp_rgba(
                        pal.glass,
                        pal.glass_elevated,
                        sync_ht * 0.7,
                    ))
                    .border_1()
                    .border_color(pal.glass_rim)
                    .cursor_pointer()
                    .on_hover(cx.listener(move |_, hovered: &bool, _, cx| {
                        crate::views::set_hover_state(sync_hkey, *hovered);
                        cx.notify();
                    }))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(|this, _, _, cx| {
                        cx.stop_propagation();
                        this.lyrics_user_scrolled_at = None;
                        this.lyrics_scroll_target = 0.0;
                        cx.notify();
                    }))
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(
                        icon_svg("icons/lyrics.svg")
                            .size(px(12.0))
                            .text_color(pal.accent),
                    )
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(pal.text_primary)
                            .child(loc("Current line", "К текущей строке")),
                    ),
            );
        }

        // Compact floating quote card action bar (appears smoothly on selection or quote mode)
        let qbar_eased = ease_out_cubic(quote_bar_anim);
        if qbar_eased > 0.015 {
            let sel_count = quote_range.map(|(lo, hi)| hi - lo + 1).unwrap_or(0);
            let bar_bg = if pal.is_light {
                rgba_u8(255, 255, 255, 212)
            } else {
                rgba_u8(255, 255, 255, 22)
            };
            let bar_border = neutral_tint(pal.is_light, 38, 28);
            let btn_hov = neutral_tint(pal.is_light, 34, 22);
            let selected_lines: Vec<String> = quote_range
                .map(|(lo, hi)| {
                    let end_i = (hi + 1).min(lyr.synced.len());
                    lyr.synced[lo.min(end_i)..end_i]
                        .iter()
                        .map(|l| l.text.clone())
                        .collect()
                })
                .unwrap_or_default();

            let build_req = |cur: &Option<rc_core::Track>,
                             lines: Vec<String>,
                             pal: &GpuiPalette|
             -> QuoteCardRequest {
                QuoteCardRequest {
                    title: cur
                        .as_ref()
                        .map(|t| t.title.clone())
                        .unwrap_or_default(),
                    artist: cur
                        .as_ref()
                        .map(|t| t.user.display_name().to_string())
                        .unwrap_or_default(),
                    lines,
                    accent_rgb: pal.accent_rgb,
                    is_light: pal.is_light,
                    cover_rgba: None,
                    // Populated lazily inside `on_click` from `this.cover_cur_image` so we never
                    // copy 30-150 KB of cover bytes twice per render frame at 60-240 FPS.
                    cover_bytes: None,
                }
            };

            let req_copy = build_req(&cur, selected_lines.clone(), pal);
            let req_save = build_req(&cur, selected_lines, pal);
            let bar_slide_y = (1.0 - qbar_eased) * 14.0;

            let mut inner_row = div().flex().items_center().gap(px(8.0));
            inner_row = inner_row.child(
                div()
                    .px(px(8.0))
                    .text_xs()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(pal.text_secondary)
                    .child(if sel_count == 0 {
                        loc(
                            "Select 1-4 lines (Shift+click)",
                            "Выбери 1-4 строки (Shift+клик)",
                        )
                        .to_string()
                    } else if quote_busy {
                        loc("Rendering PNG…", "Создаём PNG…").to_string()
                    } else {
                        format!(
                            "{sel_count}/4 {}",
                            loc("selected", "выбр.")
                        )
                    }),
            );
            if sel_count > 0 {
                inner_row = inner_row
                    .child(
                        div()
                            .id("kar_quote_copy")
                            .h(px(28.0))
                            .px(px(12.0))
                            .rounded(px(999.0))
                            .bg(pal.pill_active_bg)
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .gap(px(5.0))
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(pal.pill_active_fg)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                let mut req = req_copy.clone();
                                req.cover_bytes = this
                                    .cover_cur_image
                                    .as_ref()
                                    .map(|img| img.bytes().to_vec());
                                launch_quote_card_job(this, req, false, cx);
                                cx.notify();
                            }))
                            .child(loc("Copy PNG", "Скопировать PNG")),
                    )
                    .child(
                        div()
                            .id("kar_quote_save")
                            .h(px(28.0))
                            .px(px(12.0))
                            .rounded(px(999.0))
                            .bg(neutral_tint(pal.is_light, 24, 16))
                            .border_1()
                            .border_color(bar_border)
                            .cursor_pointer()
                            .hover(move |s| s.bg(btn_hov))
                            .flex()
                            .items_center()
                            .gap(px(5.0))
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(pal.text_primary)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                let mut req = req_save.clone();
                                req.cover_bytes = this
                                    .cover_cur_image
                                    .as_ref()
                                    .map(|img| img.bytes().to_vec());
                                launch_quote_card_job(this, req, true, cx);
                                cx.notify();
                            }))
                            .child(loc("Save PNG", "Сохранить PNG")),
                    );
            }
            inner_row = inner_row.child(
                div()
                    .id("kar_quote_cancel")
                    .h(px(28.0))
                    .px(px(10.0))
                    .rounded(px(999.0))
                    .cursor_pointer()
                    .hover(move |s| s.bg(btn_hov))
                    .flex()
                    .items_center()
                    .text_xs()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(pal.text_secondary)
                    .on_click(cx.listener(|_, _, _, cx| {
                        cx.stop_propagation();
                        {
                            let mut st = OVERLAY_UI.lock();
                            st.quote_mode = false;
                            st.quote_range = None;
                            st.quote_anchor = None;
                        }
                        cx.notify();
                    }))
                    .child(loc("Cancel", "Отмена")),
            );

            let qbar = div()
                .id("kar_quote_bar")
                .absolute()
                .bottom(px(8.0 - bar_slide_y))
                .left(px(12.0))
                .right(px(12.0))
                .flex()
                .justify_center()
                .opacity(qbar_eased)
                .child(
                    div()
                        .px(px(10.0))
                        .py(px(6.0))
                        .rounded(px(999.0))
                        .bg(bar_bg)
                        .border_1()
                        .border_color(bar_border)
                        .shadow(vec![gpui::BoxShadow {
                            color: rgba_u8(0, 0, 0, if pal.is_light { 26 } else { 112 }).into(),
                            offset: point(px(0.0), px(10.0)),
                            blur_radius: px(28.0),
                            spread_radius: px(0.0),
                            inset: false,
                        }])
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(inner_row),
                );
            stage = stage.child(qbar);
        }

        Some(stage.into_any_element())
    } else if let Some(lyr) = lyrics_for_cur
        && let Some(ref plain) = lyr.plain
        && !plain.trim().is_empty()
    {
        let scroll_h = app.smooth_scroll.handle("karaoke_plain_scroll");
        let mut inner = div()
            .w_full()
            .py(px(36.0))
            .px(px(12.0))
            .flex()
            .flex_col()
            .gap(px(12.0))
            .on_scroll(cx.listener(|this, ev: &gpui::ScrollEvent, _, cx| {
                let dy = f32::from(ev.delta.pixel_delta(px(48.0)).y);
                this.smooth_scroll
                    .push_wheel_y("karaoke_plain_scroll", dy, None);
                cx.stop_propagation();
                cx.notify();
            }));
        for line in plain.lines() {
            let t = line.trim();
            if t.is_empty() {
                inner = inner.child(div().h(px(10.0)));
            } else {
                inner = inner.child(render_lyric_line_with_adlibs(
                    t,
                    pal.text_primary,
                    pal.text_secondary,
                    false,
                    19.0,
                ));
            }
        }
        Some(
            div()
                .id("karaoke_plain_scroll")
                .track_scroll(&scroll_h)
                .flex_1()
                .h(px(stage_h))
                .overflow_y_scroll()
                .child(inner)
                .into_any_element(),
        )
    } else if no_lyrics_found && !track_comments.is_empty() {
        // Non-empty right column: compact manual lyrics search + live timed comment feed
        let scroll_h = app.smooth_scroll.handle("kar_comments_scroll");
        let mut comments_list = div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .pb(px(18.0))
            .on_scroll(cx.listener(|this, ev: &gpui::ScrollEvent, _, cx| {
                let dy = f32::from(ev.delta.pixel_delta(px(48.0)).y);
                this.smooth_scroll
                    .push_wheel_y("kar_comments_scroll", dy, None);
                cx.stop_propagation();
                cx.notify();
            }));

        for (ci, c) in track_comments.iter().enumerate() {
            let t_c = c.timestamp_ms as f64 / 1000.0;
            let elapsed = snap.position_secs - t_c;
            let is_near = (0.0..=4.0).contains(&elapsed);
            let av = c
                .user_avatar
                .as_deref()
                .and_then(|u| app.images.get_or_load(u));
            comments_list = comments_list.child(
                div()
                    .id(("kar_cm_row", ci))
                    .w_full()
                    .px(px(12.0))
                    .py(px(10.0))
                    .rounded(px(14.0))
                    .bg(if is_near {
                        pal.accent_soft
                    } else {
                        neutral_tint(pal.is_light, 14, 10)
                    })
                    .border_1()
                    .border_color(if is_near {
                        rgba_u8(acc[0], acc[1], acc[2], 120)
                    } else {
                        neutral_tint(pal.is_light, 22, 18)
                    })
                    .cursor_pointer()
                    .hover(|s| s.bg(pal.surface_hover))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                        cx.stop_propagation();
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.player_seek_seconds(t_c);
                        cx.notify();
                    }))
                    .flex()
                    .items_start()
                    .gap(px(10.0))
                    .child(render_comment_avatar(av, &c.user_name, 26.0, pal))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.0))
                                    .child(
                                        div()
                                            .min_w_0()
                                            .font_family("Golos Text")
                                            .text_size(px(12.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(pal.text_primary)
                                            .whitespace_nowrap()
                                            .overflow_hidden()
                                            .truncate()
                                            .child(c.user_name.clone()),
                                    )
                                    .child(
                                        div()
                                            .flex_shrink_0()
                                            .px(px(6.0))
                                            .py(px(1.0))
                                            .rounded(px(99.0))
                                            .bg(neutral_tint(pal.is_light, 18, 14))
                                            .font_family("Golos Text")
                                            .text_size(px(10.5))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(if is_near {
                                                pal.accent
                                            } else {
                                                pal.text_muted
                                            })
                                            .child(format_time_ms(c.timestamp_ms)),
                                    ),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .font_family("Golos Text")
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::NORMAL)
                                    .line_height(px(17.5))
                                    .text_color(if pal.is_light {
                                        rgba_u8(28, 32, 42, 232)
                                    } else {
                                        rgba_u8(232, 236, 245, 232)
                                    })
                                    .child(c.body.trim().to_string()),
                            ),
                    ),
            );
        }

        Some(
            div()
                .flex_1()
                .min_w_0()
                .h(px(stage_h))
                .flex()
                .flex_col()
                .gap(px(14.0))
                .child(build_manual_search(app, &cur, 560.0, pal, cx))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .px(px(2.0))
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(pal.text_secondary)
                                .child(loc("Timed comments", "Таймкод-комментарии")),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(pal.text_muted)
                                .child(format!("{}", track_comments.len())),
                        ),
                )
                .child(
                    div()
                        .id("kar_comments_scroll")
                        .track_scroll(&scroll_h)
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .child(comments_list),
                )
                .into_any_element(),
        )
    } else {
        Some(
            div()
                .flex_1()
                .h(px(stage_h))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(18.0))
                .text_color(pal.text_secondary)
                .child(if app.hub.lyrics_loading {
                    loc("Searching lyrics…", "Ищем текст и эдлибы…")
                } else {
                    loc(
                        "Play a track to open Karaoke",
                        "Включи трек, чтобы открыть Караоке",
                    )
                })
                .into_any_element(),
        )
    };

    let stage_content = if center_single_col {
        div()
            .size_full()
            .max_w(px(620.0))
            .mx_auto()
            .px(px(32.0))
            .pt(px(44.0 + lift_y))
            .pb(px((44.0 - lift_y * 0.5).max(16.0)))
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(16.0))
            .child(left_col)
            .child(build_manual_search(app, &cur, art_sz, pal, cx))
    } else {
        let mut row = div()
            .size_full()
            .max_w(px(1280.0))
            .mx_auto()
            .px(px(48.0))
            .pt(px(44.0 + lift_y))
            .pb(px((44.0 - lift_y * 0.5).max(16.0)))
            .flex()
            .items_center()
            .justify_center()
            .gap(px(56.0))
            .child(left_col);
        if let Some(col) = lyrics_col {
            row = row.child(col);
        }
        row
    };

    div()
        .relative()
        .size_full()
        .opacity(anim_t)
        .bg(linear_gradient(
            160.0,
            linear_color_stop(bg_top, 0.0),
            linear_color_stop(bg_bot, 1.0),
        ))
        .on_mouse_down(MouseButton::Left, |_, window, _| {
            window.start_window_move();
            rc_ui_core::win_sys::start_window_drag(NimbusGpuiApp::window_hwnd(window));
        })
        .child(stage_content)
        .into_any_element()
}

/// Animated Liquid Glass Queue side drawer with album covers, artist links, durations & unavailable dimming.
pub fn render_queue_drawer(
    app: &mut NimbusGpuiApp,
    snap: &PlaybackSnapshot,
    pal: &GpuiPalette,
    cx: &mut Context<NimbusGpuiApp>,
) -> AnyElement {
    let jam_room_opt = app.hub.jam_room.clone();
    let in_jam = jam_room_opt.is_some();
    let is_jam_host = app.hub.jam_is_host();
    let queue: Arc<Vec<rc_core::Track>> = if let Some(ref room) = jam_room_opt {
        Arc::new(room.queue.iter().map(rc_core::JamTrack::to_stub_track).collect())
    } else {
        Arc::clone(&snap.queue)
    };
    let queue_origin = if in_jam {
        None
    } else {
        snap.queue_origin.clone()
    };
    let added_by_labels: Arc<Vec<Option<String>>> = if let Some(ref room) = jam_room_opt {
        Arc::new(room.queue.iter().map(|t| t.added_by_name.clone()).collect())
    } else {
        let base = queue_origin.as_deref();
        Arc::new(
            snap.queue_sources
                .iter()
                .map(|s| match s.as_deref() {
                    Some(src) if Some(src) != base => Some(src.to_string()),
                    _ => None,
                })
                .collect(),
        )
    };
    let q_idx = if in_jam { usize::MAX } else { snap.queue_index };
    let count = queue.len();
    let entity = cx.entity().clone();
    let pal_copy = *pal;
    let anim_t = app.queue_anim.clamp(0.0, 1.0);
    let eased_w = (336.0 * anim_t).max(1.0);
    let unavailable_flags: Vec<bool> = queue
        .iter()
        .map(|tr| !in_jam && snap.is_track_unavailable(tr.id))
        .collect();

    // Pre-warm visible queue thumbnails (current - 2 .. current + 16)
    let warm_start = if in_jam { 0 } else { q_idx.saturating_sub(2) };
    let warm_end = (warm_start + 18).min(count);
    for tr in &queue[warm_start..warm_end] {
        if let Some(u) = tr.small_artwork_url() {
            let _ = app.images.get_or_load(&u);
        }
    }

    let list = uniform_list("gpui_queue_ulist", count, move |range, _win, cx| {
        let mut out = Vec::with_capacity(range.len());
        for idx in range {
            let tr = &queue[idx];
            let tr_id = tr.id;
            let is_cur = idx == q_idx;
            let added_by = added_by_labels.get(idx).and_then(|s| s.clone());
            let unavailable = unavailable_flags.get(idx).copied().unwrap_or(false);
            let e_jump = entity.clone();
            let e_art = entity.clone();
            let e_ctx = entity.clone();
            let e_rem = entity.clone();
            let tr_ctx = tr.clone();
            let artist_id = tr.user.id;
            let art = entity.update(cx, |this, _| {
                tr.small_artwork_url()
                    .and_then(|u| this.images.get_or_load(&u))
            });
            let dur_str = format_time_ms(tr.duration_ms());
            let meta_suffix = if let Some(who) = added_by {
                format!("· {dur_str} · {who}")
            } else {
                format!("· {dur_str}")
            };
            let can_edit_row = !in_jam || is_jam_host;
            let row_opacity = if unavailable { 0.48 } else { 1.0 };
            let mut row = div()
                .id(("q_row", idx))
                .h(px(54.0))
                .w_full()
                .px(px(8.0))
                .mb(px(4.0))
                .rounded(px(12.0))
                .bg(if is_cur {
                    pal_copy.accent_soft
                } else {
                    rgba_u8(0, 0, 0, 0)
                })
                .cursor_pointer()
                .hover(move |s| s.bg(pal_copy.surface_hover))
                .on_mouse_down(MouseButton::Right, move |ev: &MouseDownEvent, _, cx| {
                    let tr_c = tr_ctx.clone();
                    let pos = ev.position;
                    e_ctx.update(cx, |this, cx| {
                        this.open_track_context_menu(tr_c, pos);
                        cx.notify();
                    });
                })
                .on_click(move |_, _, cx| {
                    e_jump.update(cx, |this, cx| {
                        this.player_jump_to_queue_index(idx, Some(tr_id));
                        cx.notify();
                    });
                })
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .opacity(row_opacity)
                        .flex()
                        .items_center()
                        .gap(px(10.0))
                        .child(artwork_box(art, 38.0, 8.0, &pal_copy))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .flex()
                                .flex_col()
                                .gap(px(1.0))
                                .child(
                                    div()
                                        .w_full()
                                        .text_xs()
                                        .font_weight(if is_cur {
                                            FontWeight::BOLD
                                        } else {
                                            FontWeight::MEDIUM
                                        })
                                        .text_color(if is_cur {
                                            pal_copy.accent
                                        } else {
                                            pal_copy.text_primary
                                        })
                                        .whitespace_nowrap()
                                        .overflow_hidden()
                                        .truncate()
                                        .child(tr.title.clone()),
                                )
                                .child(
                                    div()
                                        .w_full()
                                        .flex()
                                        .items_center()
                                        .gap(px(4.0))
                                        .overflow_hidden()
                                        .text_size(px(11.0))
                                        .text_color(pal_copy.text_secondary)
                                        .child({
                                            let q_art_hkey = crate::views::hover_key("q_art", idx);
                                            let q_art_anim = e_art.read(cx).hub.prefs.animations_enabled
                                                && !e_art.read(cx).hub.prefs.performance_profile.is_lite();
                                            let q_art_notify_id = e_art.entity_id();
                                            let q_art_ht = crate::views::hover_progress(q_art_hkey, 145.0, q_art_anim);
                                            let q_art_fg = crate::views::lerp_rgba(
                                                pal_copy.text_secondary,
                                                pal_copy.text_primary,
                                                q_art_ht,
                                            );
                                            let q_art_line = crate::views::lerp_rgba(
                                                pal_copy.text_primary,
                                                crate::views::readable_accent(&pal_copy),
                                                0.25,
                                            );
                                            div()
                                                .id(("q_art", idx))
                                                .relative()
                                                .min_w_0()
                                                .max_w(px(112.0))
                                                .flex()
                                                .flex_col()
                                                .pb(px(1.0))
                                                .cursor_pointer()
                                                .on_hover(move |hovered: &bool, _, cx| {
                                                    crate::views::set_hover_state(q_art_hkey, *hovered);
                                                    cx.notify(q_art_notify_id);
                                                })
                                                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                                    cx.stop_propagation();
                                                })
                                                .on_click(move |_, _, cx| {
                                                    cx.stop_propagation();
                                                    if artist_id != 0 {
                                                        e_art.update(cx, |this, cx| {
                                                            this.hub.open_artist(artist_id);
                                                            cx.notify();
                                                        });
                                                    }
                                                })
                                                .child(
                                                    div()
                                                        .max_w_full()
                                                        .min_w_0()
                                                        .whitespace_nowrap()
                                                        .overflow_hidden()
                                                        .truncate()
                                                        .text_color(q_art_fg)
                                                        .child(tr.user.display_name().to_string()),
                                                )
                                                .child(
                                                    div()
                                                        .absolute()
                                                        .left_0()
                                                        .bottom(px(0.0))
                                                        .h(px(1.0))
                                                        .w(gpui::relative(q_art_ht))
                                                        .bg(gpui::Rgba {
                                                            r: q_art_line.r,
                                                            g: q_art_line.g,
                                                            b: q_art_line.b,
                                                            a: q_art_ht * 0.85,
                                                        }),
                                                )
                                        })
                                        .child(
                                            div()
                                                .flex_shrink_0()
                                                .text_color(pal_copy.text_muted)
                                                .child(meta_suffix),
                                        ),
                                ),
                        ),
                )
                .children(unavailable.then(|| {
                    div()
                        .flex_shrink_0()
                        .px(px(6.0))
                        .py(px(2.0))
                        .rounded(px(999.0))
                        .bg(pal_copy.surface)
                        .text_size(px(9.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(pal_copy.text_muted)
                        .child(loc("Unavailable", "Недоступен"))
                }));
            if can_edit_row {
                row = row.child(
                    icon_btn(
                        ("q_rm", idx),
                        "icons/close.svg",
                        24.0,
                        11.5,
                        pal_copy.text_muted,
                        rgba_u8(0, 0, 0, 0),
                        pal_copy.surface_hover,
                    )
                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                        cx.stop_propagation();
                    })
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        e_rem.update(cx, |this, cx| {
                            this.player_remove_from_queue(idx, Some(tr_id));
                            cx.notify();
                        });
                    }),
                );
            }
            out.push(row);
        }
        out
    })
    .size_full();

    let card = div()
        .size_full()
        .p(px(16.0))
        .rounded(px(22.0))
        .bg(pal.glass)
        .border_1()
        .border_color(pal.glass_rim)
        .shadow(vec![
            gpui::BoxShadow {
                color: rgba_u8(0, 0, 0, if pal.is_light { 26 } else { 96 }).into(),
                offset: point(px(0.0), px(14.0)),
                blur_radius: px(36.0),
                spread_radius: px(0.0),
                inset: false,
            },
            gpui::BoxShadow {
                color: rgba_u8(255, 255, 255, if pal.is_light { 160 } else { 44 }).into(),
                offset: point(px(0.0), px(1.0)),
                blur_radius: px(1.5),
                spread_radius: px(0.0),
                inset: true,
            },
        ])
        .flex()
        .flex_col()
        .gap(px(10.0))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .flex()
                        .items_baseline()
                        .gap(px(6.0))
                        .child(
                            div()
                                .text_sm()
                                .font_weight(FontWeight::BOLD)
                                .text_color(pal.text_primary)
                                .child(if in_jam {
                                    loc("Jam Queue", "Очередь Jam")
                                } else {
                                    loc("Queue", "Очередь")
                                }),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(pal.text_muted)
                                .child(format!("{count}")),
                        )
                        .children(queue_origin.clone().map(|orig| {
                            div()
                                .max_w(px(148.0))
                                .px(px(7.0))
                                .py(px(1.5))
                                .rounded(px(999.0))
                                .bg(pal.surface)
                                .border_1()
                                .border_color(pal.border)
                                .text_size(px(10.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(pal.text_secondary)
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .truncate()
                                .child(orig)
                        })),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(4.0))
                        .children((!in_jam || is_jam_host).then(|| {
                            action_pill(
                                "q_clear_up",
                                loc("Clear", "Очистить"),
                                pal.surface,
                                pal.text_secondary,
                                pal,
                            )
                            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                cx.stop_propagation();
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                cx.stop_propagation();
                                this.player_clear_upcoming_queue();
                                cx.notify();
                            }))
                        }))
                        .child(
                            icon_btn(
                                "q_close_btn",
                                "icons/close.svg",
                                26.0,
                                13.0,
                                pal.text_secondary,
                                rgba_u8(0, 0, 0, 0),
                                pal.surface_hover,
                            )
                            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                cx.stop_propagation();
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                cx.stop_propagation();
                                this.queue_open = false;
                                cx.notify();
                            })),
                        ),
                ),
        )
        .child(div().flex_1().min_h_0().child(list));

    div()
        .w(px(eased_w))
        .h_full()
        .flex_shrink_0()
        .overflow_hidden()
        .px(px(12.0 * anim_t))
        .pt(px(70.0))
        .pb(px(104.0))
        .opacity(anim_t)
        .flex()
        .child(card)
        .into_any_element()
}

/// Floating popups, modals, Command Palette, Perf HUD, Import Review & Toasts.
pub fn render_overlays(
    app: &mut NimbusGpuiApp,
    snap: &PlaybackSnapshot,
    pal: &GpuiPalette,
    cx: &mut Context<NimbusGpuiApp>,
) -> Vec<AnyElement> {
    let mut layers: Vec<AnyElement> = Vec::new();
    let act_bg = pal.pill_active_bg;
    let act_fg = pal.pill_active_fg;
    let anim_on = app.hub.prefs.animations_enabled;

    drain_pending_overlay_toasts(app);

    // Step unified open/close animations for ALL overlays/popovers/modals
    let atp_open = app.hub.add_to_playlist_track.is_some();
    let cmd_open = app.command_palette_open;
    let auth_diag_open = app.hub.show_auth_diagnostics;
    let hud_open = app.hub.prefs.perf_hud_open;
    let import_open = app.hub.import_review.is_some();
    let fx_open = app.fx_popover_open && !app.karaoke_mode;
    let wave_tune_open = app.wave_tune_open && !app.karaoke_mode;
    let snippet_open = app.snippet_modal.is_some();
    let jam_open = app.jam_popover_open && !app.karaoke_mode;
    let whats_new_open = app.hub.whats_new_modal.is_some();

    let (
        atp_just_opened,
        atp_anim,
        atp_track_snapshot,
        cmd_anim,
        auth_diag_anim,
        hud_anim,
        import_anim,
        import_snapshot,
        fx_anim,
        wave_tune_anim,
        snippet_anim,
        snippet_snapshot,
        jam_anim,
        whats_new_anim,
        whats_new_snapshot,
        need_tick,
    ) = {
        let mut st = OVERLAY_UI.lock();
        let now = Instant::now();
        let dt_s = now.duration_since(st.last_tick).as_secs_f32().clamp(0.001, 0.05);
        st.last_tick = now;

        let just_opened = !st.atp_was_open && atp_open;
        st.atp_was_open = atp_open;
        if let Some(ref tr) = app.hub.add_to_playlist_track {
            st.atp_closing_track = Some(tr.clone());
        }
        if let Some(ref rep) = app.hub.import_review {
            st.import_closing = Some(rep.clone());
        }
        if let Some(ref req) = app.snippet_modal {
            st.snippet_closing = Some(req.clone());
        }
        if let Some(ref rel) = app.hub.whats_new_modal {
            st.whats_new_closing = Some((rel.clone(), app.hub.whats_new_is_update_preview));
        }

        let mut active = false;
        active |= step_anim(&mut st.atp_anim, atp_open, dt_s, anim_on);
        active |= step_anim(&mut st.cmd_anim, cmd_open, dt_s, anim_on);
        active |= step_anim(&mut st.auth_diag_anim, auth_diag_open, dt_s, anim_on);
        active |= step_anim(&mut st.hud_anim, hud_open, dt_s, anim_on);
        active |= step_anim(&mut st.import_anim, import_open, dt_s, anim_on);
        active |= step_anim(&mut st.fx_anim, fx_open, dt_s, anim_on);
        active |= step_anim(&mut st.wave_tune_anim, wave_tune_open, dt_s, anim_on);
        active |= step_anim(&mut st.snippet_anim, snippet_open, dt_s, anim_on);
        active |= step_anim_dur(&mut st.jam_anim, jam_open, dt_s, anim_on, 0.215, 0.145);
        active |= step_anim(&mut st.whats_new_anim, whats_new_open, dt_s, anim_on);

        if !atp_open && st.atp_anim <= 0.001 {
            st.atp_closing_track = None;
        }
        if !import_open && st.import_anim <= 0.001 {
            st.import_closing = None;
        }
        if !snippet_open && st.snippet_anim <= 0.001 {
            st.snippet_closing = None;
        }
        if !whats_new_open && st.whats_new_anim <= 0.001 {
            st.whats_new_closing = None;
        }

        (
            just_opened,
            st.atp_anim,
            app.hub
                .add_to_playlist_track
                .clone()
                .or_else(|| st.atp_closing_track.clone()),
            st.cmd_anim,
            st.auth_diag_anim,
            st.hud_anim,
            st.import_anim,
            app.hub
                .import_review
                .clone()
                .or_else(|| st.import_closing.clone()),
            st.fx_anim,
            st.wave_tune_anim,
            st.snippet_anim,
            app.snippet_modal
                .clone()
                .or_else(|| st.snippet_closing.clone()),
            st.jam_anim,
            st.whats_new_anim,
            app.hub
                .whats_new_modal
                .as_ref()
                .map(|r| (r.clone(), app.hub.whats_new_is_update_preview))
                .or_else(|| st.whats_new_closing.clone()),
            active,
        )
    };

    if atp_just_opened {
        app.focus_text_field(ActiveTextField::NewPlaylistTitle);
    }
    if need_tick {
        schedule_overlay_tick(cx, 16);
    }

    // 1. Add-to-Playlist Modal (unified with Nimbus Jam / Wave settings glass system)
    if atp_anim > 0.01
        && let Some(ref tr) = atp_track_snapshot
    {
        let eased = ease_out_cubic(atp_anim);
        let is_light = pal.is_light;
        let acc = pal.accent_rgb;
        let tid = tr.id;
        let tr_local = tr.clone();
        let track_art = tr
            .small_artwork_url()
            .and_then(|u| app.images.get_or_load(&u));
        let query = app.hub.new_playlist_title.trim().to_lowercase();
        let has_query = !query.is_empty();

        // Translucent adaptive-tinted deep graphite / pearl matching Jam popover
        let modal_rgb = if is_light {
            rc_ui_core::theme::adaptive_tint_rgb(249, acc, 0.05, None)
        } else {
            rc_ui_core::theme::adaptive_tint_rgb(19, acc, 0.06, None)
        };
        let modal_bg = rgba_u8(
            modal_rgb[0],
            modal_rgb[1],
            modal_rgb[2],
            (if is_light { 248.0 } else { 246.0 } * eased).round() as u8,
        );
        let outer_border = if is_light {
            rgba_u8(15, 23, 42, 22)
        } else {
            rgba_u8(255, 255, 255, 22)
        };
        let subtle_fill = if is_light {
            rgba_u8(15, 23, 42, 11)
        } else {
            rgba_u8(255, 255, 255, 11)
        };
        let subtle_fill_hover = if is_light {
            rgba_u8(15, 23, 42, 20)
        } else {
            rgba_u8(255, 255, 255, 20)
        };
        let row_hover = if is_light {
            rgba_u8(15, 23, 42, 11)
        } else {
            rgba_u8(255, 255, 255, 11)
        };
        let divider_col = if is_light {
            rgba_u8(15, 23, 42, 18)
        } else {
            rgba_u8(255, 255, 255, 16)
        };
        let input_focused = app.active_field == ActiveTextField::NewPlaylistTitle;
        let input_border = if input_focused {
            rgba_u8(acc[0], acc[1], acc[2], if is_light { 150 } else { 132 })
        } else if is_light {
            rgba_u8(15, 23, 42, 20)
        } else {
            rgba_u8(255, 255, 255, 20)
        };
        let create_bg = if has_query {
            rgba_u8(acc[0], acc[1], acc[2], if is_light { 42 } else { 54 })
        } else {
            subtle_fill_hover
        };
        let create_hover_bg = if has_query {
            rgba_u8(acc[0], acc[1], acc[2], if is_light { 62 } else { 78 })
        } else if is_light {
            rgba_u8(15, 23, 42, 28)
        } else {
            rgba_u8(255, 255, 255, 30)
        };
        let create_border = if has_query {
            rgba_u8(acc[0], acc[1], acc[2], if is_light { 96 } else { 104 })
        } else if is_light {
            rgba_u8(15, 23, 42, 18)
        } else {
            rgba_u8(255, 255, 255, 18)
        };
        let create_fg = if has_query {
            if is_light {
                pal.text_primary
            } else {
                rgba_u8(248, 250, 255, 255)
            }
        } else {
            pal.text_secondary
        };
        let backdrop_a = (if is_light { 76.0 } else { 116.0 } * eased) as u8;

        let mut filtered: Vec<(usize, &rc_core::Playlist)> = app
            .hub
            .playlists
            .iter()
            .enumerate()
            .filter(|(_, pl)| query.is_empty() || pl.title.to_lowercase().contains(&query))
            .collect();
        filtered.truncate(60);

        let atp_scroll_h = app.smooth_scroll.handle("atp_list_scroll");
        let mut pls_inner = div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(3.0))
            .pr(px(2.0))
            .on_scroll(cx.listener(|this, ev: &gpui::ScrollEvent, _, cx| {
                let dy = f32::from(ev.delta.pixel_delta(px(48.0)).y);
                this.smooth_scroll.push_wheel_y("atp_list_scroll", dy, None);
                cx.stop_propagation();
                cx.notify();
            }));

        if filtered.is_empty() {
            pls_inner = pls_inner.child(
                div()
                    .w_full()
                    .py(px(28.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_xs()
                    .text_color(pal.text_muted)
                    .child(if query.is_empty() {
                        loc("No playlists yet", "Плейлистов пока нет")
                    } else {
                        loc(
                            "No matches - click Create to start one",
                            "Ничего не найдено - нажми «Создать»",
                        )
                    }),
            );
        } else {
            for (i, pl) in filtered {
                let pid = pl.id;
                let pl_art = pl
                    .small_artwork_url()
                    .and_then(|u| app.images.get_or_load(&u));
                let has_track = pl.tracks.iter().any(|t| t.id == tid);
                let row_bg = if has_track {
                    rgba_u8(acc[0], acc[1], acc[2], if is_light { 20 } else { 24 })
                } else {
                    rgba_u8(0, 0, 0, 0)
                };
                let atp_hkey = crate::views::hover_key("atp_sc", i);
                let atp_ht = crate::views::hover_progress(atp_hkey, 120.0, anim_on);
                pls_inner = pls_inner.child(
                    div()
                        .id(("atp_sc", i))
                        .w_full()
                        .h(px(50.0))
                        .px(px(9.0))
                        .rounded(px(11.0))
                        .bg(crate::views::lerp_rgba(row_bg, row_hover, atp_ht))
                        .cursor_pointer()
                        .on_hover(cx.listener(move |_, hovered: &bool, _, cx| {
                            crate::views::set_hover_state(atp_hkey, *hovered);
                            cx.notify();
                        }))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                            cx.stop_propagation();
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.hub.add_track_to_playlist(pid, tid);
                            cx.notify();
                        }))
                        .flex()
                        .items_center()
                        .gap(px(11.0))
                        .child(playlist_mini_cover(pl_art, 36.0, 8.0, pal))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .flex()
                                .flex_col()
                                .gap(px(1.5))
                                .child(
                                    div()
                                        .w_full()
                                        .text_size(px(13.0))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(pal.text_primary)
                                        .whitespace_nowrap()
                                        .overflow_hidden()
                                        .truncate()
                                        .child(pl.title.clone()),
                                )
                                .child(
                                    div().text_size(px(11.0)).text_color(pal.text_muted).child(
                                        format!("{} {}", pl.track_count, loc("tracks", "тр.")),
                                    ),
                                ),
                        )
                        .child(if has_track {
                            div()
                                .w(px(20.0))
                                .h(px(20.0))
                                .flex_shrink_0()
                                .rounded(px(999.0))
                                .bg(pal.accent)
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(
                                    icon_svg("icons/check.svg")
                                        .size(px(12.0))
                                        .text_color(pal.accent_fg),
                                )
                        } else {
                            div()
                                .w(px(20.0))
                                .h(px(20.0))
                                .flex_shrink_0()
                                .rounded(px(999.0))
                                .border_1()
                                .border_color(if is_light {
                                    rgba_u8(15, 23, 42, 40)
                                } else {
                                    rgba_u8(255, 255, 255, 42)
                                })
                        }),
                );
            }
        }

        let pls_box = div()
            .id("atp_list_scroll")
            .track_scroll(&atp_scroll_h)
            .max_h(px(284.0))
            .overflow_y_scroll()
            .child(pls_inner);

        let eff_w = 408.0 - (1.0 - eased) * 14.0;
        let lift_y = (1.0 - eased) * 12.0;
        let modal = div()
            .id("atp_modal")
            .w(px(eff_w))
            .mt(px(lift_y))
            .p(px(20.0))
            .rounded(px(20.0))
            .bg(modal_bg)
            .border_1()
            .border_color(outer_border)
            .opacity(eased)
            .shadow(vec![
                gpui::BoxShadow {
                    color: rgba_u8(0, 0, 0, if is_light { 36 } else { 172 }).into(),
                    offset: point(px(0.0), px(22.0)),
                    blur_radius: px(56.0),
                    spread_radius: px(0.0),
                    inset: false,
                },
                gpui::BoxShadow {
                    color: rgba_u8(0, 0, 0, if is_light { 14 } else { 72 }).into(),
                    offset: point(px(0.0), px(4.0)),
                    blur_radius: px(14.0),
                    spread_radius: px(0.0),
                    inset: false,
                },
                gpui::BoxShadow {
                    color: rgba_u8(255, 255, 255, if is_light { 190 } else { 20 }).into(),
                    offset: point(px(0.0), px(1.0)),
                    blur_radius: px(0.0),
                    spread_radius: px(0.0),
                    inset: true,
                },
            ])
            .flex()
            .flex_col()
            .gap(px(13.0))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            // Header: framed 42×42 track cover + title/artist + quiet refresh & circular close
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .gap(px(12.0))
                    .child(
                        div()
                            .flex_shrink_0()
                            .p(px(1.0))
                            .rounded(px(11.0))
                            .border_1()
                            .border_color(outer_border)
                            .child(artwork_box(track_art, 40.0, 9.0, pal)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .flex()
                            .flex_col()
                            .gap(px(1.5))
                            .child(
                                div()
                                    .w_full()
                                    .text_size(px(13.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.text_primary)
                                    .whitespace_nowrap()
                                    .overflow_hidden()
                                    .truncate()
                                    .child(tr.title.clone()),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .text_xs()
                                    .text_color(pal.text_secondary)
                                    .whitespace_nowrap()
                                    .overflow_hidden()
                                    .truncate()
                                    .child(tr.user.display_name().to_string()),
                            ),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .child(
                                icon_btn(
                                    "atp_ref",
                                    "icons/refresh.svg",
                                    28.0,
                                    13.5,
                                    pal.text_muted,
                                    rgba_u8(0, 0, 0, 0),
                                    subtle_fill_hover,
                                )
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_click(cx.listener(|this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.hub.load_playlists();
                                    cx.notify();
                                })),
                            )
                            .child(
                                icon_btn(
                                    "atp_close",
                                    "icons/close.svg",
                                    28.0,
                                    13.0,
                                    pal.text_secondary,
                                    subtle_fill,
                                    subtle_fill_hover,
                                )
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_click(cx.listener(|this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.hub.add_to_playlist_track = None;
                                    if this.active_field == ActiveTextField::NewPlaylistTitle {
                                        this.active_field = ActiveTextField::None;
                                    }
                                    cx.notify();
                                })),
                            ),
                    ),
            )
            // Search / Create bar (recessed input + restrained Create pill)
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        render_selectable_text_input_styled(
                            app,
                            "atp_title",
                            ActiveTextField::NewPlaylistTitle,
                            &app.hub.new_playlist_title,
                            loc("Search or new playlist…", "Поиск или новый плейлист…"),
                            subtle_fill,
                            input_border,
                            11.0,
                            pal,
                            cx,
                        )
                        .flex_1()
                        .min_w_0(),
                    )
                    .child({
                        let create_hkey = crate::views::hover_key_str("atp_new_btn");
                        let create_ht = crate::views::hover_progress(create_hkey, 125.0, anim_on);
                        div()
                            .id("atp_new")
                            .h(px(36.0))
                            .px(px(13.0))
                            .flex_shrink_0()
                            .rounded(px(11.0))
                            .bg(crate::views::lerp_rgba(create_bg, create_hover_bg, create_ht))
                            .border_1()
                            .border_color(create_border)
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .gap(px(5.0))
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(create_fg)
                            .on_hover(cx.listener(move |_, hovered: &bool, _, cx| {
                                crate::views::set_hover_state(create_hkey, *hovered);
                                cx.notify();
                            }))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                let title = this.hub.new_playlist_title.clone();
                                this.hub.create_playlist_with_tracks(
                                    title,
                                    vec![tid],
                                    this.hub.new_playlist_public,
                                );
                                cx.notify();
                            }))
                            .child(icon_svg("icons/plus.svg").size(px(12.5)).text_color(create_fg))
                            .child(loc("Create", "Создать"))
                    }),
            )
            .child(pls_box)
            .child(div().w_full().h(px(1.0)).bg(divider_col))
            // Calm secondary offline playlist action with smooth hover transition
            .child({
                let loc_hkey = crate::views::hover_key_str("atp_local_new");
                let loc_ht = crate::views::hover_progress(loc_hkey, 125.0, anim_on);
                div()
                    .id("atp_local_new")
                    .w_full()
                    .h(px(36.0))
                    .px(px(12.0))
                    .rounded(px(10.0))
                    .bg(crate::views::lerp_rgba(subtle_fill, subtle_fill_hover, loc_ht))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap(px(7.0))
                    .text_xs()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(crate::views::lerp_rgba(pal.text_secondary, pal.text_primary, loc_ht))
                    .on_hover(cx.listener(move |_, hovered: &bool, _, cx| {
                        crate::views::set_hover_state(loc_hkey, *hovered);
                        cx.notify();
                    }))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        let title = if this.hub.new_playlist_title.trim().is_empty() {
                            format!("{} · {}", loc("Local", "Локальный"), tr_local.title)
                        } else {
                            this.hub.new_playlist_title.clone()
                        };
                        this.hub
                            .create_local_playlist(title, vec![tr_local.clone()]);
                        cx.notify();
                    }))
                    .child(
                        icon_svg("icons/download.svg")
                            .size(px(13.5))
                            .text_color(crate::views::lerp_rgba(pal.text_muted, pal.text_secondary, loc_ht)),
                    )
                    .child(loc(
                        "Save to local offline playlist",
                        "Сохранить в локальный офлайн-плейлист",
                    ))
            });

        let mut modal_backdrop = div()
            .id("atp_backdrop")
            .occlude()
            .absolute()
            .inset_0()
            .bg(rgba_u8(0, 0, 0, backdrop_a))
            .flex()
            .items_center()
            .justify_center();
        if atp_open {
            modal_backdrop = modal_backdrop.on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.hub.add_to_playlist_track = None;
                    if this.active_field == ActiveTextField::NewPlaylistTitle {
                        this.active_field = ActiveTextField::None;
                    }
                    cx.stop_propagation();
                    cx.notify();
                }),
            );
        }
        layers.push(modal_backdrop.child(modal).into_any_element());
    }

    // 2. Command Palette (Ctrl+K, smooth open/close fade + slide + smooth scroll)
    if cmd_anim > 0.01 {
        let eased = ease_out_cubic(cmd_anim);
        let q = app.command_palette_query.trim().to_lowercase();
        let commands: &[(&str, &str)] = &[
            ("play_pause", loc("Play / Pause (Space)", "Воспроизведение / Пауза (Space)")),
            ("next", loc("Next track", "Следующий трек")),
            ("prev", loc("Previous track", "Предыдущий трек")),
            ("shuffle", loc("Toggle Shuffle", "Переключить Shuffle")),
            ("repeat", loc("Toggle Repeat", "Переключить Repeat")),
            ("karaoke", loc("Karaoke mode (F11)", "Режим Караоке (F11)")),
            ("eq", loc("Equalizer (Settings)", "Эквалайзер (Настройки)")),
            ("queue", loc("Playback queue", "Очередь воспроизведения")),
            ("hud", loc("Performance monitor HUD (Ctrl+Shift+P)", "Монитор производительности HUD (Ctrl+Shift+P)")),
            ("settings", loc("Open Settings", "Открыть Настройки")),
            ("home", loc("Open Home", "Открыть Главную")),
            ("library", loc("Open Library", "Открыть Медиатеку")),
        ];
        let cmd_scroll_h = app.smooth_scroll.handle("cmd_palette_scroll");
        let mut list_inner = div()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .on_scroll(cx.listener(|this, ev: &gpui::ScrollEvent, _, cx| {
                let dy = f32::from(ev.delta.pixel_delta(px(48.0)).y);
                this.smooth_scroll
                    .push_wheel_y("cmd_palette_scroll", dy, None);
                cx.stop_propagation();
                cx.notify();
            }));
        for (idx, (id, title)) in commands
            .iter()
            .enumerate()
            .filter(|(_, (_, t))| q.is_empty() || t.to_lowercase().contains(&q))
        {
            let cmd = *id;
            list_inner = list_inner.child(
                action_pill(("cmd_i", idx), *title, pal.surface, pal.text_primary, pal)
                    .w_full()
                    .justify_start()
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.execute_palette_command(cmd, window);
                        cx.notify();
                    })),
            );
        }
        let list = div()
            .id("cmd_palette_scroll")
            .track_scroll(&cmd_scroll_h)
            .max_h(px(340.0))
            .overflow_y_scroll()
            .child(list_inner);

        let eff_w = 468.0 - (1.0 - eased) * 18.0;
        let slide_y = (1.0 - eased) * -10.0;
        layers.push(
            div()
                .id("cmd_palette_backdrop")
                .occlude()
                .absolute()
                .inset_0()
                .bg(rgba_u8(0, 0, 0, (68.0 * eased) as u8))
                .flex()
                .justify_center()
                .items_start()
                .pt(px(76.0 + slide_y))
                .when(cmd_open, |s| {
                    s.on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            this.command_palette_open = false;
                            if this.active_field == ActiveTextField::CommandPalette {
                                this.active_field = ActiveTextField::None;
                            }
                            cx.stop_propagation();
                            cx.notify();
                        }),
                    )
                })
                .child(
                    div()
                        .w(px(eff_w))
                        .opacity(eased)
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(
                            section_card(pal)
                                .bg(pal.glass_elevated)
                                .shadow(vec![gpui::BoxShadow {
                                    color: rgba_u8(0, 0, 0, if pal.is_light { 36 } else { 142 })
                                        .into(),
                                    offset: point(px(0.0), px(18.0)),
                                    blur_radius: px(46.0),
                                    spread_radius: px(0.0),
                                    inset: false,
                                }])
                                .child(render_selectable_text_input(
                                    app,
                                    "cmd_k_input",
                                    ActiveTextField::CommandPalette,
                                    &app.command_palette_query,
                                    loc("Command (Ctrl+K)…", "Команда (Ctrl+K)…"),
                                    pal,
                                    cx,
                                ))
                                .child(list),
                        ),
                )
                .into_any_element(),
        );
    }

    // 4. Auth-Screen Diagnostics Modal (smooth open/close + smooth scroll)
    if auth_diag_anim > 0.01 {
        let eased = ease_out_cubic(auth_diag_anim);
        let slide_y = (1.0 - eased) * -10.0;
        let auth_scroll_h = app.smooth_scroll.handle("auth_diag_scroll");
        layers.push(
            div()
                .id("auth_diag_backdrop")
                .occlude()
                .absolute()
                .inset_0()
                .bg(rgba_u8(0, 0, 0, (72.0 * eased) as u8))
                .px(px(48.0))
                .pt(px(56.0 + slide_y))
                .flex()
                .justify_center()
                .items_start()
                .when(auth_diag_open, |s| {
                    s.on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            this.hub.show_auth_diagnostics = false;
                            cx.stop_propagation();
                            cx.notify();
                        }),
                    )
                })
                .child(
                    div()
                        .w_full()
                        .max_w(px(760.0))
                        .max_h(px((app.viewport_size[1] - 110.0).max(280.0)))
                        .p(px(14.0))
                        .rounded(px(18.0))
                        .bg(pal.glass_elevated)
                        .border_1()
                        .border_color(pal.glass_rim)
                        .opacity(eased)
                        .shadow(vec![gpui::BoxShadow {
                            color: rgba_u8(0, 0, 0, if pal.is_light { 36 } else { 142 }).into(),
                            offset: point(px(0.0), px(18.0)),
                            blur_radius: px(46.0),
                            spread_radius: px(0.0),
                            inset: false,
                        }])
                        .flex()
                        .flex_col()
                        .gap(px(8.0))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(
                            div().flex().justify_end().child(
                                action_pill(
                                    "auth_diag_close",
                                    loc("Close ×", "Закрыть ×"),
                                    pal.surface,
                                    pal.text_primary,
                                    pal,
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.hub.show_auth_diagnostics = false;
                                    cx.notify();
                                })),
                            ),
                        )
                        .child(
                            div()
                                .id("auth_diag_scroll")
                                .track_scroll(&auth_scroll_h)
                                .flex_1()
                                .min_h_0()
                                .overflow_y_scroll()
                                .child(
                                    div()
                                        .on_scroll(cx.listener(
                                            |this, ev: &gpui::ScrollEvent, _, cx| {
                                                let dy =
                                                    f32::from(ev.delta.pixel_delta(px(48.0)).y);
                                                this.smooth_scroll.push_wheel_y(
                                                    "auth_diag_scroll",
                                                    dy,
                                                    None,
                                                );
                                                cx.stop_propagation();
                                                cx.notify();
                                            },
                                        ))
                                        .child(crate::views::settings::render_diagnostics_section(
                                            app, snap, pal, cx,
                                        )),
                                ),
                        ),
                )
                .into_any_element(),
        );
    }

    // 5. Live Performance Monitor HUD (Ctrl+Shift+P, smooth fade + slide from right)
    if hud_anim > 0.01 {
        let eased = ease_out_cubic(hud_anim);
        let slide_x = (1.0 - eased) * 14.0;
        let m = app.perf.metrics();
        layers.push(
            div()
                .absolute()
                .top(px(66.0))
                .right(px(14.0 - slide_x))
                .w(px(268.0))
                .p(px(12.0))
                .rounded(px(14.0))
                .bg(rgba_u8(12, 12, 14, 224))
                .border_1()
                .border_color(rgba_u8(255, 255, 255, 30))
                .opacity(eased)
                .shadow(vec![gpui::BoxShadow {
                    color: rgba_u8(0, 0, 0, 110).into(),
                    offset: point(px(0.0), px(10.0)),
                    blur_radius: px(28.0),
                    spread_radius: px(0.0),
                    inset: false,
                }])
                .flex()
                .flex_col()
                .gap(px(3.0))
                .child(
                    div()
                        .flex()
                        .justify_between()
                        .items_center()
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(pal.accent)
                                .child("Perf HUD"),
                        )
                        .child(
                            div()
                                .flex()
                                .gap(px(4.0))
                                .child(
                                    action_pill(
                                        "hud_rst",
                                        loc("Reset", "Сброс"),
                                        pal.surface,
                                        pal.text_secondary,
                                        pal,
                                    )
                                    .on_click(cx.listener(
                                        |this, _, _, cx| {
                                            this.perf.reset_frame_peaks();
                                            cx.notify();
                                        },
                                    )),
                                )
                                .child(
                                    action_pill("hud_cls", "×", pal.surface, pal.text_primary, pal)
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.hub.prefs.perf_hud_open = false;
                                            this.hub.save_prefs();
                                            cx.notify();
                                        })),
                                ),
                        ),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(if m.p95_frame_ms > 33.0 {
                            pal.warn_amber
                        } else {
                            pal.ok_green
                        })
                        .child(format!(
                            "FPS {:.0} ({:.1}ms | p95 {:.1} | p99 {:.1} | max {:.1})",
                            m.fps,
                            m.current_frame_ms,
                            m.p95_frame_ms,
                            m.p99_frame_ms,
                            m.max_frame_ms
                        )),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(pal.text_secondary)
                        .child(format!(
                            "Hitches >50:{} >100:{} >250:{} >500:{}",
                            m.hitch_50_count,
                            m.hitch_100_count,
                            m.hitch_250_count,
                            m.hitch_500_count
                        )),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(pal.text_secondary)
                        .child(format!(
                            "Inbox:{} · Img:{} · Tex:{} ({}h/{}ev)",
                            m.inbox_queue_depth,
                            m.active_image_loads,
                            m.cached_textures,
                            m.texture_cache_hits,
                            m.texture_cache_evictions
                        )),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(pal.text_secondary)
                        .child(format!(
                            "Audio buf:{:.1}s · ur:{} lock:{} miss:{}",
                            m.audio_buffered_secs,
                            m.pcm_underruns,
                            m.pcm_lock_misses,
                            m.pcm_missing_pages
                        )),
                )
                .into_any_element(),
        );
    }

    // 6. External Playlist Import Review Modal (smooth open/close + smooth scroll)
    if import_anim > 0.01
        && let Some(ref rep) = import_snapshot
    {
        let eased = ease_out_cubic(import_anim);
        let slide_y = (1.0 - eased) * -10.0;
        let total = rep.rows.len();
        let failed_cnt = rep.rows.iter().filter(|r| r.lookup_failed).count();
        let not_found_cnt = rep
            .rows
            .iter()
            .filter(|r| !r.lookup_failed && r.candidates.is_empty())
            .count();
        let ambig_cnt = rep.rows.iter().filter(|r| r.candidates.len() > 1).count();
        let selected_cnt = rep.rows.iter().filter(|r| r.selected.is_some()).count();
        let cur_f = app.import_review_filter;
        let busy = app.hub.import_lookup.is_some();

        let mut filters = div().flex().flex_wrap().gap(px(6.0));
        for (idx, lbl) in [
            (0u8, format!("{} ({total})", loc("All", "Все"))),
            (1u8, format!("{} ({ambig_cnt})", loc("Ambiguous", "Неоднозначные"))),
            (2u8, format!("{} ({not_found_cnt})", loc("Not found", "Не найдено"))),
            (3u8, format!("{} ({failed_cnt})", loc("Network errors", "Ошибки сети"))),
        ] {
            filters = filters.child(
                action_pill(
                    ("imp_flt", idx as usize),
                    lbl,
                    if cur_f == idx { act_bg } else { pal.surface },
                    if cur_f == idx {
                        act_fg
                    } else {
                        pal.text_primary
                    },
                    pal,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.import_review_filter = idx;
                    cx.notify();
                })),
            );
        }
        if failed_cnt > 0 {
            filters = filters.child(
                action_pill(
                    "imp_retry_err",
                    if busy {
                        loc("Retrying…", "Повторяю…").to_string()
                    } else {
                        format!("{} ({failed_cnt})", loc("Retry failed", "Повторить ошибки"))
                    },
                    pal.warn_amber,
                    rgba_u8(12, 14, 20, 255),
                    pal,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.hub.retry_failed_import_rows();
                    cx.notify();
                })),
            );
        }

        let imp_scroll_h = app.smooth_scroll.handle("imp_rows_scroll");
        let mut rows_inner = div()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .on_scroll(cx.listener(|this, ev: &gpui::ScrollEvent, _, cx| {
                let dy = f32::from(ev.delta.pixel_delta(px(48.0)).y);
                this.smooth_scroll.push_wheel_y("imp_rows_scroll", dy, None);
                cx.stop_propagation();
                cx.notify();
            }));
        let mut rendered_rows = 0usize;
        let mut filtered_total = 0usize;
        const MAX_PREVIEW_ROWS: usize = 200;
        for (i, r) in rep.rows.iter().enumerate() {
            let matches_f = match cur_f {
                1 => r.candidates.len() > 1,
                2 => !r.lookup_failed && r.candidates.is_empty(),
                3 => r.lookup_failed,
                _ => true,
            };
            if !matches_f {
                continue;
            }
            filtered_total += 1;
            if rendered_rows >= MAX_PREVIEW_ROWS {
                continue;
            }
            rendered_rows += 1;
            let status_txt = if r.lookup_failed {
                loc("Network error", "Ошибка сети").to_string()
            } else if let Some(sid) = r.selected {
                r.candidates
                    .iter()
                    .find(|c| c.id == sid)
                    .map(|c| format!("✓ {} - {}", c.title, c.user.display_name()))
                    .unwrap_or_else(|| loc("✓ Selected", "✓ Выбран").to_string())
            } else if r.candidates.is_empty() {
                loc("Not found", "Не найден").to_string()
            } else {
                loc("Skipped", "Пропущен").to_string()
            };
            let q_retry = r.query.clone();
            rows_inner = rows_inner.child(
                div()
                    .p(px(6.0))
                    .rounded(px(6.0))
                    .bg(pal.surface)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(pal.text_primary)
                                    .child(r.query.clone()),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(if r.lookup_failed {
                                        pal.err_red
                                    } else if r.selected.is_some() {
                                        pal.ok_green
                                    } else {
                                        pal.text_secondary
                                    })
                                    .child(status_txt),
                            ),
                    )
                    .child(
                        action_pill(
                            ("imp_row_re", i),
                            loc("Retry", "Повторить"),
                            pal.card,
                            pal.text_primary,
                            pal,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.hub.lookup_import_row(i, q_retry.clone());
                            cx.notify();
                        })),
                    ),
            );
        }
        if filtered_total > MAX_PREVIEW_ROWS {
            rows_inner = rows_inner.child(
                div()
                    .p(px(8.0))
                    .text_xs()
                    .text_color(pal.text_secondary)
                    .child(if rc_ui_core::i18n::is_russian() {
                        format!(
                            "Показаны первые {MAX_PREVIEW_ROWS} из {filtered_total} · при сохранении добавятся все выбранные ({selected_cnt})"
                        )
                    } else {
                        format!(
                            "Showing first {MAX_PREVIEW_ROWS} of {filtered_total} · saving will include all selected ({selected_cnt})"
                        )
                    }),
            );
        }

        let selected_tracks: Vec<rc_core::Track> = rep
            .rows
            .iter()
            .filter_map(|r| {
                let sid = r.selected?;
                r.candidates.iter().find(|c| c.id == sid).cloned()
            })
            .collect();
        let selected_tracks_sc = selected_tracks.clone();
        let save_title = if app.hub.import_name.trim().is_empty() {
            format!("{} · {}", loc("Import", "Импорт"), rep.platform.title())
        } else {
            app.hub.import_name.clone()
        };
        let save_title_sc = save_title.clone();
        let sc_btn_label = if selected_cnt > rc_ui_core::hub::CoreHub::SOUNDCLOUD_PLAYLIST_CHUNK_SIZE {
            let parts = selected_cnt.div_ceil(rc_ui_core::hub::CoreHub::SOUNDCLOUD_PLAYLIST_CHUNK_SIZE);
            format!("{} ({selected_cnt} · {parts} {})", loc("Create on SoundCloud", "Создать в SoundCloud"), loc("parts", "ч."))
        } else {
            format!("{} ({selected_cnt})", loc("Create on SoundCloud", "Создать в SoundCloud"))
        };

        let rows_box = div()
            .id("imp_rows_scroll")
            .track_scroll(&imp_scroll_h)
            .max_h(px(300.0))
            .overflow_y_scroll()
            .child(rows_inner);

        layers.push(
            div()
                .id("imp_backdrop")
                .occlude()
                .absolute()
                .inset_0()
                .bg(rgba_u8(0, 0, 0, (76.0 * eased) as u8))
                .px(px(48.0))
                .pt(px(64.0 + slide_y))
                .flex()
                .justify_center()
                .items_start()
                .when(import_open, |s| {
                    s.on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            this.hub.import_review = None;
                            cx.stop_propagation();
                            cx.notify();
                        }),
                    )
                })
                .child(
                    div()
                        .w_full()
                        .max_w(px(760.0))
                        .opacity(eased)
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(
                        section_card(pal)
                            .bg(pal.glass_elevated)
                            .shadow(vec![gpui::BoxShadow {
                                color: rgba_u8(0, 0, 0, if pal.is_light { 38 } else { 148 }).into(),
                                offset: point(px(0.0), px(20.0)),
                                blur_radius: px(48.0),
                                spread_radius: px(0.0),
                                inset: false,
                            }])
                            .child(
                                div()
                                    .flex()
                                    .justify_between()
                                    .items_center()
                                    .child(div().text_sm().font_weight(FontWeight::SEMIBOLD).text_color(pal.text_primary).child(format!(
                                        "{} ({}) · {} {selected_cnt}/{total}",
                                        loc("Import review", "Проверка импорта"),
                                        rep.platform.title(),
                                        loc("selected", "выбрано")
                                    )))
                                    .child(
                                        action_pill("imp_close", "×", pal.surface, pal.text_primary, pal)
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.hub.import_review = None;
                                                cx.notify();
                                            })),
                                    ),
                            )
                            .child(
                                text_box_display(
                                    "imp_name_input",
                                    &app.hub.import_name,
                                    loc("New playlist title…", "Название нового плейлиста…"),
                                    app.active_field == ActiveTextField::ImportName,
                                    false,
                                    pal,
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.focus_text_field(ActiveTextField::ImportName);
                                    cx.notify();
                                })),
                            )
                            .child(filters)
                            .child(rows_box)
                            .child(
                                div()
                                    .flex()
                                    .gap(px(8.0))
                                    .child(
                                        action_pill(
                                            "imp_save_sc",
                                            sc_btn_label,
                                            act_bg,
                                            act_fg,
                                            pal,
                                        )
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            if !selected_tracks_sc.is_empty() {
                                                this.hub.create_playlist_with_full_tracks(
                                                    save_title_sc.clone(),
                                                    selected_tracks_sc.clone(),
                                                    false,
                                                );
                                                this.hub.import_review = None;
                                                cx.notify();
                                            }
                                        })),
                                    )
                                    .child(
                                        action_pill(
                                            "imp_save_loc",
                                            loc("Save locally", "Сохранить локально"),
                                            pal.surface,
                                            pal.ok_green,
                                            pal,
                                        )
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            if !selected_tracks.is_empty() {
                                                this.hub.create_local_playlist(
                                                    save_title.clone(),
                                                    selected_tracks.clone(),
                                                );
                                                this.hub.import_review = None;
                                                cx.notify();
                                            }
                                        })),
                                    ),
                            ),
                    ),
                )
                .into_any_element(),
        );
    }

    // 7. Floating Liquid Glass Audio FX Popover (smooth open/close fade + slide + micro-scale)
    if fx_anim > 0.01 {
        let fx_eased = ease_out_cubic(fx_anim);
        let fx_slide_y = (1.0 - fx_eased) * 12.0;
        let fx_eff_w = 320.0 - (1.0 - fx_eased) * 12.0;
        let win_w = app.viewport_size[0].max(640.0);
        let dock_w = (win_w - 48.0).min(1060.0);
        let dock_right = ((win_w - dock_w) * 0.5).max(24.0);
        let right_off = dock_right.clamp(16.0, (win_w - 336.0).max(16.0));
        let dsp = &snap.dsp;
        let fx_active = dsp.is_fx_active();

        let speed_frac = ((dsp.speed - 0.50) / 1.00).clamp(0.0, 1.0);
        let reverb_frac = if dsp.reverb_enabled {
            dsp.reverb_wet.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let room_frac = ((dsp.reverb_room - 0.15) / (0.96 - 0.15)).clamp(0.0, 1.0);
        let muffled_frac = dsp.muffled_amount.clamp(0.0, 1.0);
        let vinyl_frac = dsp.vinyl_amount.clamp(0.0, 1.0);
        let speed_changed = (dsp.speed - 1.0).abs() > 0.01;
        let reverb_pct = (reverb_frac * 100.0).round() as u32;
        let room_pct = (room_frac * 100.0).round() as u32;
        let muffled_pct = (muffled_frac * 100.0).round() as u32;
        let vinyl_pct = (vinyl_frac * 100.0).round() as u32;

        let track_bg = rgba_u8(
            if pal.is_light { 16 } else { 255 },
            if pal.is_light { 20 } else { 255 },
            if pal.is_light { 30 } else { 255 },
            34,
        );
        let tick_bg = rgba_u8(
            if pal.is_light { 16 } else { 255 },
            if pal.is_light { 20 } else { 255 },
            if pal.is_light { 30 } else { 255 },
            95,
        );

        let bounds_speed = Rc::new(Cell::new((0.0_f32, 260.0_f32)));
        let bounds_reverb = Rc::new(Cell::new((0.0_f32, 260.0_f32)));
        let bounds_room = Rc::new(Cell::new((0.0_f32, 260.0_f32)));
        let bounds_muffled = Rc::new(Cell::new((0.0_f32, 260.0_f32)));
        let bounds_vinyl = Rc::new(Cell::new((0.0_f32, 260.0_f32)));

        let build_slider = |id: &'static str,
                            slider_idx: u8,
                            label: &'static str,
                            value_text: String,
                            highlight: bool,
                            frac: f32,
                            center_tick: bool,
                            bounds_cell: Rc<Cell<(f32, f32)>>,
                            pal: &GpuiPalette,
                            cx: &mut Context<NimbusGpuiApp>| {
            let b_paint = Rc::clone(&bounds_cell);
            let b_down = Rc::clone(&bounds_cell);
            let b_move = Rc::clone(&bounds_cell);
            let fill_col = if highlight {
                pal.accent
            } else {
                pal.text_primary
            };
            let thumb_border = if highlight { pal.accent } else { pal.glass_rim };

            div()
                .flex()
                .flex_col()
                .gap(px(5.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(pal.text_secondary)
                                .child(label),
                        )
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(if highlight {
                                    pal.accent
                                } else {
                                    pal.text_primary
                                })
                                .child(value_text),
                        ),
                )
                .child(
                    div()
                        .id(id)
                        .relative()
                        .w_full()
                        .h(px(22.0))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                                this.fx_drag_slider = Some(slider_idx);
                                let (ox, w) = b_down.get();
                                let f =
                                    ((f32::from(ev.position.x) - ox) / w.max(1.0)).clamp(0.0, 1.0);
                                apply_fx_slider_value(this, slider_idx, f);
                                cx.stop_propagation();
                                cx.notify();
                            }),
                        )
                        .on_mouse_move(cx.listener(move |this, ev: &MouseMoveEvent, _, cx| {
                            if this.fx_drag_slider == Some(slider_idx) {
                                if ev.pressed_button != Some(MouseButton::Left) {
                                    this.fx_drag_slider = None;
                                    let cfg = this.audio.dsp_config();
                                    this.save_dsp_config(cfg);
                                    cx.notify();
                                    return;
                                }
                                let (ox, w) = b_move.get();
                                let f =
                                    ((f32::from(ev.position.x) - ox) / w.max(1.0)).clamp(0.0, 1.0);
                                apply_fx_slider_value(this, slider_idx, f);
                                cx.notify();
                            }
                        }))
                        .child(
                            div().absolute().inset_0().child(
                                gpui::canvas(
                                    move |_, _, _| (),
                                    move |bounds, (), _, _| {
                                        b_paint.set((
                                            f32::from(bounds.origin.x),
                                            f32::from(bounds.size.width).max(1.0),
                                        ));
                                    },
                                )
                                .size_full(),
                            ),
                        )
                        .child(
                            div()
                                .relative()
                                .w_full()
                                .h(px(5.0))
                                .rounded(px(2.5))
                                .bg(track_bg)
                                .overflow_hidden()
                                .child(
                                    div()
                                        .h_full()
                                        .w(gpui::relative(frac))
                                        .rounded(px(2.5))
                                        .bg(fill_col),
                                )
                                .children(center_tick.then(|| {
                                    div()
                                        .absolute()
                                        .top_0()
                                        .bottom_0()
                                        .left(gpui::relative(0.5))
                                        .ml(px(-1.0))
                                        .w(px(2.0))
                                        .bg(tick_bg)
                                })),
                        )
                        .child(
                            div()
                                .absolute()
                                .left(gpui::relative(frac))
                                .ml(px(-7.0))
                                .w(px(14.0))
                                .h(px(14.0))
                                .rounded(px(7.0))
                                .bg(rgba_u8(255, 255, 255, 255))
                                .border_1()
                                .border_color(thumb_border)
                                .shadow(vec![gpui::BoxShadow {
                                    color: rgba_u8(0, 0, 0, 72).into(),
                                    offset: point(px(0.0), px(2.0)),
                                    blur_radius: px(6.0),
                                    spread_radius: px(0.0),
                                    inset: false,
                                }]),
                        ),
                )
        };

        let speed_el = build_slider(
            "fx_slider_speed",
            0,
            loc("Speed", "Скорость"),
            format!("{:.2}x", dsp.speed),
            speed_changed,
            speed_frac,
            true,
            Rc::clone(&bounds_speed),
            pal,
            cx,
        );
        let reverb_el = build_slider(
            "fx_slider_reverb",
            1,
            "Reverb",
            format!("{reverb_pct}%"),
            reverb_pct > 0,
            reverb_frac,
            false,
            Rc::clone(&bounds_reverb),
            pal,
            cx,
        );
        let room_el = build_slider(
            "fx_slider_room",
            2,
            loc("Decay", "Затухание"),
            format!("{room_pct}%"),
            dsp.reverb_enabled && dsp.reverb_wet > 0.005,
            room_frac,
            false,
            Rc::clone(&bounds_room),
            pal,
            cx,
        );
        let muffled_el = build_slider(
            "fx_slider_muffled",
            3,
            loc("Behind wall", "За стеной"),
            format!("{muffled_pct}%"),
            muffled_pct > 0,
            muffled_frac,
            false,
            Rc::clone(&bounds_muffled),
            pal,
            cx,
        );
        let vinyl_el = build_slider(
            "fx_slider_vinyl",
            4,
            loc("Vinyl", "Винил"),
            format!("{vinyl_pct}%"),
            vinyl_pct > 0,
            vinyl_frac,
            false,
            Rc::clone(&bounds_vinyl),
            pal,
            cx,
        );

        let presets: &[(DspPreset, &'static str, &'static str)] = &[
            (DspPreset::SlowedReverb, "fx_p_slowed", "Slowed"),
            (DspPreset::Nightcore, "fx_p_nightcore", "Nightcore"),
            (DspPreset::Muffled, "fx_p_muffled", loc("Muffled", "За стеной")),
            (DspPreset::Vinyl, "fx_p_vinyl", loc("Vinyl", "Винил")),
            (DspPreset::Flat, "fx_p_flat", loc("Flat", "Чистый")),
        ];
        let mut preset_row = div().flex().flex_wrap().items_center().gap(px(5.0));
        for &(preset, id, label) in presets {
            let is_sel = dsp.preset == preset
                || (preset == DspPreset::Flat
                    && !fx_active
                    && !dsp.preserve_pitch
                    && dsp.preset == DspPreset::Flat);
            preset_row = preset_row.child(
                div()
                    .id(id)
                    .py(px(5.0))
                    .px(px(9.0))
                    .rounded(px(999.0))
                    .bg(if is_sel { act_bg } else { pal.surface })
                    .border_1()
                    .border_color(if is_sel { act_bg } else { pal.border })
                    .text_size(px(11.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(if is_sel { act_fg } else { pal.text_primary })
                    .whitespace_nowrap()
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover(|s| s.bg(if is_sel { act_bg } else { pal.surface_hover }))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let cur_cfg = this.audio.dsp_config();
                        let next = apply_fx_preset(&cur_cfg, preset);
                        this.audio.update_dsp(next.clone());
                        this.save_dsp_config(next);
                        cx.notify();
                    }))
                    .child(label),
            );
        }

        let preserve_on = dsp.preserve_pitch;
        let b_speed_bg = Rc::clone(&bounds_speed);
        let b_reverb_bg = Rc::clone(&bounds_reverb);
        let b_room_bg = Rc::clone(&bounds_room);
        let b_muffled_bg = Rc::clone(&bounds_muffled);
        let b_vinyl_bg = Rc::clone(&bounds_vinyl);

        let card = div()
            .id("fx_popover_card")
            .occlude()
            .absolute()
            .bottom(px(102.0 - fx_slide_y))
            .right(px(right_off))
            .w(px(fx_eff_w))
            .p(px(16.0))
            .rounded(px(22.0))
            .bg(pal.glass_elevated)
            .border_1()
            .border_color(pal.glass_rim)
            .opacity(fx_eased)
            .shadow(vec![
                gpui::BoxShadow {
                    color: rgba_u8(0, 0, 0, if pal.is_light { 34 } else { 138 }).into(),
                    offset: point(px(0.0), px(16.0)),
                    blur_radius: px(42.0),
                    spread_radius: px(0.0),
                    inset: false,
                },
                gpui::BoxShadow {
                    color: rgba_u8(255, 255, 255, if pal.is_light { 180 } else { 48 }).into(),
                    offset: point(px(0.0), px(1.0)),
                    blur_radius: px(1.5),
                    spread_radius: px(0.0),
                    inset: true,
                },
            ])
            .flex()
            .flex_col()
            .gap(px(12.0))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(pal.text_primary)
                                    .child(loc("Audio FX", "Аудио FX")),
                            )
                            .child(div().w(px(7.0)).h(px(7.0)).rounded(px(999.0)).bg(
                                if fx_active {
                                    pal.accent
                                } else {
                                    pal.text_muted
                                },
                            )),
                    )
                    .child(
                        action_pill(
                            "fx_reset_btn",
                            loc("Reset", "Сбросить"),
                            pal.surface,
                            pal.text_secondary,
                            pal,
                        )
                        .py(px(4.0))
                        .px(px(10.0))
                        .on_click(cx.listener(|this, _, _, cx| {
                            let mut next = this.audio.dsp_config();
                            next.speed = 1.0;
                            next.preserve_pitch = false;
                            next.reverb_enabled = false;
                            next.reverb_wet = 0.0;
                            next.reverb_room = 0.72;
                            next.muffled_amount = 0.0;
                            next.vinyl_amount = 0.0;
                            next.preset = DspPreset::Flat;
                            this.audio.update_dsp(next.clone());
                            this.save_dsp_config(next);
                            cx.notify();
                        })),
                    ),
            )
            .child(preset_row)
            .child(div().w_full().h(px(1.0)).bg(pal.border))
            .child(speed_el)
            .child(
                div()
                    .id("fx_preserve_pitch_row")
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(10.0))
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, _, cx| {
                        let mut cfg = this.audio.dsp_config();
                        cfg.preserve_pitch = !cfg.preserve_pitch;
                        let is_flat = (cfg.speed - 1.0).abs() < 0.005
                            && !cfg.preserve_pitch
                            && !cfg.reverb_enabled
                            && cfg.reverb_wet <= 0.005
                            && cfg.muffled_amount <= 0.005
                            && cfg.vinyl_amount <= 0.005
                            && !cfg.eq_enabled
                            && cfg.bass_boost_db.abs() < 0.05
                            && cfg.treble_boost_db.abs() < 0.05;
                        cfg.preset = if is_flat {
                            DspPreset::Flat
                        } else {
                            DspPreset::Custom
                        };
                        this.audio.update_dsp(cfg.clone());
                        this.save_dsp_config(cfg);
                        cx.notify();
                    }))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(1.0))
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pal.text_primary)
                                    .child(loc("Preserve pitch", "Сохранять тон")),
                            )
                            .child(div().text_size(px(10.5)).text_color(pal.text_muted).child(
                                loc(
                                    "Off - classic slowed / nightcore",
                                    "Выкл - классический slowed / nightcore",
                                ),
                            )),
                    )
                    .child(
                        div()
                            .w(px(36.0))
                            .h(px(20.0))
                            .p(px(2.0))
                            .flex_shrink_0()
                            .rounded(px(999.0))
                            .bg(if preserve_on { pal.accent } else { track_bg })
                            .flex()
                            .items_center()
                            .justify_end()
                            .when(!preserve_on, |s| s.justify_start())
                            .child(
                                div()
                                    .w(px(16.0))
                                    .h(px(16.0))
                                    .rounded(px(8.0))
                                    .bg(rgba_u8(255, 255, 255, 255))
                                    .shadow(vec![gpui::BoxShadow {
                                        color: rgba_u8(0, 0, 0, 56).into(),
                                        offset: point(px(0.0), px(1.0)),
                                        blur_radius: px(4.0),
                                        spread_radius: px(0.0),
                                        inset: false,
                                    }]),
                            ),
                    ),
            )
            .child(div().w_full().h(px(1.0)).bg(pal.border))
            .child(reverb_el)
            .child(room_el)
            .child(div().w_full().h(px(1.0)).bg(pal.border))
            .child(muffled_el)
            .child(vinyl_el);

        layers.push(
            div()
                .id("fx_popover_backdrop")
                .occlude()
                .absolute()
                .inset_0()
                .when(fx_open, |s| {
                    s.on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            this.fx_popover_open = false;
                            cx.notify();
                        }),
                    )
                })
                .on_mouse_move(cx.listener(move |this, ev: &MouseMoveEvent, _, cx| {
                    if let Some(sid) = this.fx_drag_slider {
                        if ev.pressed_button != Some(MouseButton::Left) {
                            this.fx_drag_slider = None;
                            let cfg = this.audio.dsp_config();
                            this.save_dsp_config(cfg);
                            cx.notify();
                            return;
                        }
                        let (ox, w) = match sid {
                            0 => b_speed_bg.get(),
                            1 => b_reverb_bg.get(),
                            2 => b_room_bg.get(),
                            3 => b_muffled_bg.get(),
                            4 => b_vinyl_bg.get(),
                            _ => return,
                        };
                        let f = ((f32::from(ev.position.x) - ox) / w.max(1.0)).clamp(0.0, 1.0);
                        apply_fx_slider_value(this, sid, f);
                        cx.notify();
                    }
                }))
                .child(card)
                .into_any_element(),
        );
    }

    // 7b. Glass Popover: «Настроить волну» (Character, Mood, Language, Vibe Presets + Anti-Junk)
    if wave_tune_anim > 0.01 {
        let wt_eased = ease_out_cubic(wave_tune_anim);
        let wt_slide_y = (1.0 - wt_eased) * 14.0;
        let wf = app.wave_filter;

        let char_labels: Vec<SharedString> = WaveCharacter::ALL
            .iter()
            .map(|c| SharedString::from(loc(c.label_en(), c.label_ru())))
            .collect();
        let char_idx = WaveCharacter::ALL.iter().position(|c| *c == wf.character);
        let char_seg = sliding_pill_bar(
            app,
            "wt_char",
            &char_labels,
            char_idx,
            10.0,
            5.0,
            pal.surface,
            pal.glass_elevated,
            pal,
            true,
            cx,
            |this, idx, cx| {
                if this.hub.jam_is_guest() {
                    this.notify_guest_wave_blocked();
                    cx.notify();
                    return;
                }
                this.wave_filter.character = WaveCharacter::ALL[idx];
                this.save_wave_filter();
                cx.notify();
            },
        );

        let mood_labels: Vec<SharedString> = WaveMood::ALL
            .iter()
            .map(|m| SharedString::from(loc(m.label_en(), m.label_ru())))
            .collect();
        let mood_idx = WaveMood::ALL.iter().position(|m| *m == wf.mood);
        let mood_seg = sliding_pill_bar(
            app,
            "wt_mood",
            &mood_labels,
            mood_idx,
            10.0,
            5.0,
            pal.surface,
            pal.glass_elevated,
            pal,
            true,
            cx,
            |this, idx, cx| {
                if this.hub.jam_is_guest() {
                    this.notify_guest_wave_blocked();
                    cx.notify();
                    return;
                }
                this.wave_filter.mood = WaveMood::ALL[idx];
                this.save_wave_filter();
                cx.notify();
            },
        );

        let lang_labels = [
            SharedString::from(loc("All", "Все")),
            SharedString::from("RU"),
            SharedString::from("EN"),
        ];
        let lang_idx = WaveLanguage::ALL.iter().position(|l| *l == wf.language);
        let lang_seg = sliding_pill_bar(
            app,
            "wt_lang",
            &lang_labels,
            lang_idx,
            10.0,
            5.0,
            pal.surface,
            pal.glass_elevated,
            pal,
            true,
            cx,
            |this, idx, cx| {
                if this.hub.jam_is_guest() {
                    this.notify_guest_wave_blocked();
                    cx.notify();
                    return;
                }
                this.wave_filter.language = WaveLanguage::ALL[idx];
                this.save_wave_filter();
                cx.notify();
            },
        );

        let recipes = [
            (
                loc("Aggressive drive", "Агрессивный драйв"),
                WaveCharacter::Balanced,
                WaveMood::Aggressive,
                WaveLanguage::All,
            ),
            (
                loc("High energy", "Бодрый поток"),
                WaveCharacter::Discovery,
                WaveMood::Energetic,
                WaveLanguage::All,
            ),
            (
                loc("Night drive", "Ночная трасса"),
                WaveCharacter::Balanced,
                WaveMood::Calm,
                WaveLanguage::All,
            ),
            (
                loc("Favorites", "Любимый вайб"),
                WaveCharacter::Favorite,
                WaveMood::Any,
                WaveLanguage::All,
            ),
        ];
        let mut recipe_row = div().flex().flex_wrap().gap(px(6.0));
        for (idx, (label, ch, md, lg)) in recipes.into_iter().enumerate() {
            let sel = wf.character == ch && wf.mood == md && wf.language == lg;
            recipe_row = recipe_row.child(
                div()
                    .id(("wt_recipe", idx))
                    .px(px(11.0))
                    .py(px(5.0))
                    .rounded(px(999.0))
                    .bg(if sel { pal.accent_soft } else { pal.surface })
                    .border_1()
                    .border_color(if sel { pal.accent } else { pal.border })
                    .text_xs()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(if sel { pal.accent } else { pal.text_secondary })
                    .cursor_pointer()
                    .hover(|s| s.bg(if sel { pal.accent_soft } else { pal.surface_hover }))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if this.hub.jam_is_guest() {
                            this.notify_guest_wave_blocked();
                            cx.notify();
                            return;
                        }
                        this.wave_filter.character = ch;
                        this.wave_filter.mood = md;
                        this.wave_filter.language = lg;
                        this.save_wave_filter();
                        cx.notify();
                    }))
                    .child(label),
            );
        }

        let antigarbage_el = render_antigarbage_controls(app, pal, "wt_ag", cx);
        let wt_scroll_h = app.smooth_scroll.handle("wave_tune_scroll");

        let wt_card = div()
            .id("wave_tune_card")
            .occlude()
            .relative()
            .top(px(wt_slide_y))
            .w(px(520.0))
            .max_w(gpui::relative(0.92))
            .max_h(px((app.viewport_size[1] - 110.0).clamp(320.0, 640.0)))
            .rounded(px(24.0))
            .bg(pal.glass_elevated)
            .border_1()
            .border_color(pal.glass_rim)
            .opacity(wt_eased)
            .shadow(vec![
                gpui::BoxShadow {
                    color: rgba_u8(0, 0, 0, if pal.is_light { 38 } else { 150 }).into(),
                    offset: point(px(0.0), px(20.0)),
                    blur_radius: px(48.0),
                    spread_radius: px(0.0),
                    inset: false,
                },
                gpui::BoxShadow {
                    color: rgba_u8(255, 255, 255, if pal.is_light { 190 } else { 42 }).into(),
                    offset: point(px(0.0), px(1.0)),
                    blur_radius: px(1.5),
                    spread_radius: px(0.0),
                    inset: true,
                },
            ])
            .overflow_hidden()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .id("wave_tune_scroll")
                    .w_full()
                    .max_h(px((app.viewport_size[1] - 110.0).clamp(320.0, 640.0)))
                    .overflow_y_scroll()
                    .track_scroll(&wt_scroll_h)
                    .child(
                        div()
                            .w_full()
                            .p(px(20.0))
                            .flex()
                            .flex_col()
                            .gap(px(14.0))
                            .on_scroll(cx.listener(|this, ev: &gpui::ScrollEvent, _, cx| {
                                let dy = f32::from(ev.delta.pixel_delta(px(40.0)).y);
                                this.smooth_scroll.push_scroll_y(
                                    "wave_tune_scroll",
                                    dy,
                                    ev.delta.precise(),
                                    None,
                                );
                                cx.stop_propagation();
                                cx.notify();
                            }))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .child(
                                        div()
                                            .text_base()
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(pal.text_primary)
                                            .child(loc("Tune My Wave", "Настроить волну")),
                                    )
                                    .child(
                                        icon_btn(
                                            "wt_close",
                                            "icons/close.svg",
                                            28.0,
                                            14.0,
                                            pal.text_secondary,
                                            pal.surface,
                                            pal.surface_hover,
                                        )
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.wave_tune_open = false;
                                                if this.active_field == ActiveTextField::WaveBlockTag {
                                                    this.active_field = ActiveTextField::None;
                                                }
                                                cx.notify();
                                            })),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(8.0))
                                    .child(
                                        div()
                                            .text_xs()
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(pal.text_secondary)
                                            .child(loc("Character", "Характер")),
                                    )
                                    .child(char_seg)
                                    .when(wf.character == WaveCharacter::Freshmen, |d| {
                                        d.child(
                                            div()
                                                .text_xs()
                                                .text_color(pal.text_muted)
                                                .child(loc(
                                                    "Fresh releases & rising underground artists (no leaks, reuploads, or majors)",
                                                    "Свежие релизы и набирающие популярность артисты без сливов, перезаливов и мейнстрима",
                                                )),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(8.0))
                                    .child(
                                        div()
                                            .text_xs()
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(pal.text_secondary)
                                            .child(loc("Mood", "Настроение")),
                                    )
                                    .child(mood_seg),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(8.0))
                                    .child(
                                        div()
                                            .text_xs()
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(pal.text_secondary)
                                            .child(loc("Language", "Язык")),
                                    )
                                    .child(lang_seg),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(8.0))
                                    .child(
                                        div()
                                            .text_xs()
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(pal.text_secondary)
                                            .child(loc("Quick vibe presets", "Быстрые вайб-пресеты")),
                                    )
                                    .child(recipe_row),
                            )
                            .child(div().w_full().h(px(1.0)).bg(pal.border))
                            .child(antigarbage_el),
                    ),
            );

        layers.push(
            div()
                .id("wave_tune_backdrop")
                .occlude()
                .absolute()
                .inset_0()
                .bg(rgba_u8(0, 0, 0, ((if pal.is_light { 36.0 } else { 112.0 }) * wt_eased) as u8))
                .flex()
                .items_center()
                .justify_center()
                .when(wave_tune_open, |s| {
                    s.on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            this.wave_tune_open = false;
                            if this.active_field == ActiveTextField::WaveBlockTag {
                                this.active_field = ActiveTextField::None;
                            }
                            cx.notify();
                        }),
                    )
                })
                .child(wt_card)
                .into_any_element(),
        );
    }

    // 7c. Centered Glass Modal: Auto Video Snippet Generator (MP4 9:16 / 1:1 60fps)
    if snippet_anim > 0.01
        && let Some(ref sreq) = snippet_snapshot
    {
        let sn_eased = ease_out_cubic(snippet_anim);
        let sn_slide_y = (1.0 - sn_eased) * 16.0;
        let (job_busy, job_dl, job_prog, job_status, job_err, job_out, has_ffmpeg) = {
            let j = SNIPPET_JOB.lock();
            (
                j.busy,
                j.downloading_ffmpeg,
                j.progress.clamp(0.0, 1.0),
                j.status.clone(),
                j.error.clone(),
                j.output_path.clone(),
                j.ffmpeg_path.as_ref().is_some_and(|p| p.is_file()),
            )
        };
        let working = job_busy || job_dl;
        let is_sq = sreq.format == SnippetFormat::Square1x1;
        let prev_w = if is_sq { 200.0 } else { 156.0 };
        let prev_h = if is_sq { 200.0 } else { 276.0 };
        let preview_art = sreq
            .track
            .best_artwork_url()
            .and_then(|u| app.images.get_or_load(&u));
        let preview_lines: Vec<SnippetLyricLine> = sreq
            .lyrics_source
            .as_deref()
            .map(|l| slice_snippet_lyrics(l, sreq.start_ms, sreq.end_ms))
            .unwrap_or_default();
        let preview_active_idx = preview_lines
            .iter()
            .position(|l| l.start_ms >= 0)
            .unwrap_or(0);
        let dur_s = ((sreq.end_ms.saturating_sub(sreq.start_ms)) as f64 / 1000.0).max(1.0);
        let max_track_ms = sreq.track.duration_ms().max(30_000);
        let dsp_snap = app.audio.dsp_config();
        let fx_summary = if sreq.apply_fx && dsp_snap.is_fx_active() {
            let mut parts = Vec::new();
            if (dsp_snap.speed - 1.0).abs() > 0.01 {
                parts.push(format!("{:.2}x", dsp_snap.speed));
            }
            if dsp_snap.reverb_enabled && dsp_snap.reverb_wet > 0.005 {
                parts.push("Reverb".to_string());
            }
            if dsp_snap.muffled_amount > 0.005 {
                parts.push(loc("Muffled", "За стеной").to_string());
            }
            if dsp_snap.vinyl_amount > 0.005 {
                parts.push(loc("Vinyl", "Винил").to_string());
            }
            parts.join(" · ")
        } else if sreq.apply_fx && dsp_snap.eq_enabled {
            "EQ".to_string()
        } else {
            loc("Original audio", "Исходный звук").to_string()
        };

        let acc = sreq.accent_rgb;
        let has_prev_lyrics = !preview_lines.is_empty();
        let dur_label = format_time_ms(sreq.end_ms.saturating_sub(sreq.start_ms));
        let mut lyrics_preview_col = div()
            .flex_1()
            .w_full()
            .min_h_0()
            .overflow_hidden()
            .flex()
            .flex_col()
            .justify_center()
            .gap(px(5.0));
        if has_prev_lyrics {
            let start_i = preview_active_idx.saturating_sub(1);
            let max_vis = if is_sq { 4 } else { 5 };
            let end_i = (start_i + max_vis).min(preview_lines.len());
            for (idx, pline) in preview_lines.iter().enumerate().take(end_i).skip(start_i) {
                let is_act = idx == preview_active_idx;
                let a = if is_act {
                    250
                } else if idx + 1 == preview_active_idx || idx == preview_active_idx + 1 {
                    92
                } else {
                    52
                };
                lyrics_preview_col = lyrics_preview_col.child(
                    div()
                        .w_full()
                        .text_size(px(if is_act { 8.5 } else { 7.5 }))
                        .line_height(px(if is_act { 10.5 } else { 9.5 }))
                        .font_weight(if is_act {
                            FontWeight::BOLD
                        } else {
                            FontWeight::SEMIBOLD
                        })
                        .text_color(rgba_u8(255, 255, 255, a))
                        .truncate()
                        .child(pline.text.clone()),
                );
            }
        }

        // Deep dark Karaoke-matched miniature preview (NOT bright acid gradient)
        let preview_box = div()
            .relative()
            .w(px(prev_w))
            .h(px(prev_h))
            .flex_shrink_0()
            .rounded(px(18.0))
            .overflow_hidden()
            .border_1()
            .border_color(rgba_u8(255, 255, 255, 26))
            .bg(linear_gradient(
                165.0,
                linear_color_stop(
                    rgba_u8(
                        (acc[0] as f32 * 0.22 + 8.0) as u8,
                        (acc[1] as f32 * 0.22 + 9.0) as u8,
                        (acc[2] as f32 * 0.24 + 13.0) as u8,
                        255,
                    ),
                    0.0,
                ),
                linear_color_stop(
                    rgba_u8(
                        (acc[0] as f32 * 0.09 + 6.0) as u8,
                        (acc[1] as f32 * 0.09 + 7.0) as u8,
                        (acc[2] as f32 * 0.11 + 10.0) as u8,
                        255,
                    ),
                    1.0,
                ),
            ))
            .flex()
            .flex_col()
            .justify_between()
            .px(px(12.0))
            .py(px(13.0))
            .gap(px(8.0))
            // Compact left-aligned header when lyrics are present; centered fallback cover otherwise
            .child(if has_prev_lyrics {
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        div()
                            .rounded(px(6.0))
                            .shadow(vec![gpui::BoxShadow {
                                color: rgba_u8(0, 0, 0, 120).into(),
                                offset: point(px(0.0), px(3.0)),
                                blur_radius: px(8.0),
                                spread_radius: px(0.0),
                                inset: false,
                            }])
                            .child(artwork_box(preview_art, 24.0, 5.0, pal)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(1.0))
                            .child(
                                div()
                                    .w_full()
                                    .text_size(px(8.5))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(rgba_u8(255, 255, 255, 244))
                                    .truncate()
                                    .child(sreq.track.title.clone()),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .text_size(px(7.0))
                                    .text_color(rgba_u8(235, 238, 245, 155))
                                    .truncate()
                                    .child(sreq.track.user.display_name().to_string()),
                            ),
                    )
                    .into_any_element()
            } else {
                div()
                    .flex_1()
                    .w_full()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(px(7.0))
                    .child(artwork_box(preview_art, if is_sq { 74.0 } else { 88.0 }, 11.0, pal))
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .flex_col()
                            .items_center()
                            .gap(px(1.5))
                            .child(
                                div()
                                    .w_full()
                                    .text_size(px(9.5))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(rgba_u8(255, 255, 255, 244))
                                    .text_center()
                                    .truncate()
                                    .child(sreq.track.title.clone()),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .text_size(px(8.0))
                                    .text_color(rgba_u8(235, 238, 245, 160))
                                    .text_center()
                                    .truncate()
                                    .child(sreq.track.user.display_name().to_string()),
                            ),
                    )
                    .into_any_element()
            })
            .children(has_prev_lyrics.then_some(lyrics_preview_col))
            // Bottom progress bar + m:ss + subtle Nimbus signature
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(px(3.5))
                    .child(
                        div()
                            .w_full()
                            .h(px(2.5))
                            .rounded(px(2.0))
                            .bg(rgba_u8(255, 255, 255, 46))
                            .overflow_hidden()
                            .child(
                                div()
                                    .h_full()
                                    .w(gpui::relative(0.38))
                                    .rounded(px(2.0))
                                    .bg(rgba_u8(255, 255, 255, 236)),
                            ),
                    )
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .justify_between()
                            .text_size(px(6.5))
                            .text_color(rgba_u8(235, 238, 245, 145))
                            .child("0:05")
                            .child(dur_label),
                    )
                    .child(
                        div()
                            .w_full()
                            .pt(px(1.0))
                            .text_size(px(7.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgba_u8(255, 255, 255, 88))
                            .text_center()
                            .child("Nimbus"),
                    ),
            );

        let dur_btns = [10u64, 15, 20, 30];
        let mut dur_row = div().flex().items_center().gap(px(6.0));
        for secs in dur_btns {
            let sel = (sreq.end_ms.saturating_sub(sreq.start_ms) as i64 - (secs * 1000) as i64).abs() < 600;
            dur_row = dur_row.child(
                div()
                    .id(("sn_dur", secs as usize))
                    .px(px(9.0))
                    .py(px(4.0))
                    .rounded(px(999.0))
                    .bg(if sel { pal.accent_soft } else { pal.surface })
                    .border_1()
                    .border_color(if sel { pal.accent } else { pal.border })
                    .text_xs()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(if sel { pal.accent } else { pal.text_secondary })
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(ref mut r) = this.snippet_modal {
                            let new_end = (r.start_ms + secs * 1000).min(max_track_ms);
                            r.end_ms = new_end.max(r.start_ms + 3_000);
                            cx.notify();
                        }
                    }))
                    .child(format!("{secs} {}", loc("s", "с"))),
            );
        }

        let sreq_export = sreq.clone();
        let sn_card = div()
            .id("snippet_modal_card")
            .occlude()
            .relative()
            .top(px(sn_slide_y))
            .w(px(590.0))
            .max_w(gpui::relative(0.94))
            .p(px(22.0))
            .rounded(px(24.0))
            .bg(pal.glass_elevated)
            .border_1()
            .border_color(pal.glass_rim)
            .opacity(sn_eased)
            .shadow(vec![gpui::BoxShadow {
                color: rgba_u8(0, 0, 0, if pal.is_light { 42 } else { 165 }).into(),
                offset: point(px(0.0), px(22.0)),
                blur_radius: px(52.0),
                spread_radius: px(0.0),
                inset: false,
            }])
            .flex()
            .flex_col()
            .gap(px(16.0))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_base()
                            .font_weight(FontWeight::BOLD)
                            .text_color(pal.text_primary)
                            .child(loc("Video snippet (MP4 · 60 fps)", "Видео-сниппет (MP4 · 60 fps)")),
                    )
                    .child(
                        icon_btn(
                            "sn_close",
                            "icons/close.svg",
                            28.0,
                            14.0,
                            pal.text_secondary,
                            pal.surface,
                            pal.surface_hover,
                        )
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(c) = SNIPPET_JOB.lock().cancel.as_ref() {
                                    c.store(true, Ordering::Release);
                                }
                                this.snippet_modal = None;
                                cx.notify();
                            })),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .gap(px(22.0))
                    .child(
                        div()
                            .w(px(208.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(preview_box),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(12.0))
                            // Format pills
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(5.0))
                                    .child(
                                        div()
                                            .text_xs()
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(pal.text_secondary)
                                            .child(loc("Format", "Формат")),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .gap(px(8.0))
                                            .child(
                                                action_pill(
                                                    "sn_fmt_916",
                                                    "9:16 · Reels / TikTok",
                                                    if !is_sq { pal.accent_soft } else { pal.surface },
                                                    if !is_sq { pal.accent } else { pal.text_primary },
                                                    pal,
                                                )
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    if let Some(ref mut r) = this.snippet_modal {
                                                        r.format = SnippetFormat::Vertical9x16;
                                                        cx.notify();
                                                    }
                                                })),
                                            )
                                            .child(
                                                action_pill(
                                                    "sn_fmt_11",
                                                    "1:1",
                                                    if is_sq { pal.accent_soft } else { pal.surface },
                                                    if is_sq { pal.accent } else { pal.text_primary },
                                                    pal,
                                                )
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    if let Some(ref mut r) = this.snippet_modal {
                                                        r.format = SnippetFormat::Square1x1;
                                                        cx.notify();
                                                    }
                                                })),
                                            ),
                                    ),
                            )
                            // Range selector
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(6.0))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(pal.text_secondary)
                                                    .child(if sreq.from_karaoke {
                                                        loc("Karaoke selection", "По строкам караоке")
                                                    } else {
                                                        loc("Fragment", "Фрагмент")
                                                    }),
                                            )
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(pal.text_primary)
                                                    .child(format!(
                                                        "{} - {} ({:.1}{})",
                                                        format_time_ms(sreq.start_ms),
                                                        format_time_ms(sreq.end_ms),
                                                        dur_s,
                                                        loc("s", "с")
                                                    )),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(6.0))
                                            .child(
                                                action_pill("sn_start_m5", loc("−5s", "−5с"), pal.surface, pal.text_primary, pal)
                                                    .py(px(3.5))
                                                    .px(px(9.0))
                                                    .on_click(cx.listener(|this, _, _, cx| {
                                                        if let Some(ref mut r) = this.snippet_modal {
                                                            let d = r.end_ms.saturating_sub(r.start_ms);
                                                            r.start_ms = r.start_ms.saturating_sub(5_000);
                                                            r.end_ms = r.start_ms + d;
                                                            cx.notify();
                                                        }
                                                    })),
                                            )
                                            .child(
                                                action_pill("sn_start_p5", loc("+5s", "+5с"), pal.surface, pal.text_primary, pal)
                                                    .py(px(3.5))
                                                    .px(px(9.0))
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        if let Some(ref mut r) = this.snippet_modal {
                                                            let d = r.end_ms.saturating_sub(r.start_ms);
                                                            let ns = (r.start_ms + 5_000).min(max_track_ms.saturating_sub(d));
                                                            r.start_ms = ns;
                                                            r.end_ms = (ns + d).min(max_track_ms);
                                                            cx.notify();
                                                        }
                                                    })),
                                            )
                                            .child(dur_row),
                                    ),
                            )
                            // FX toggle
                            .child(
                                div()
                                    .id("sn_fx_toggle")
                                    .px(px(11.0))
                                    .py(px(8.0))
                                    .rounded(px(12.0))
                                    .bg(pal.surface)
                                    .border_1()
                                    .border_color(if sreq.apply_fx { pal.accent } else { pal.border })
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .cursor_pointer()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if let Some(ref mut r) = this.snippet_modal {
                                            r.apply_fx = !r.apply_fx;
                                            cx.notify();
                                        }
                                    }))
                                    .child(
                                        div()
                                            .flex()
                                            .flex_col()
                                            .gap(px(1.0))
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(pal.text_primary)
                                                    .child(loc("Apply current FX", "Применить текущие FX")),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(10.5))
                                                    .text_color(pal.text_muted)
                                                    .child(fx_summary),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .w(px(34.0))
                                            .h(px(19.0))
                                            .p(px(2.0))
                                            .rounded(px(999.0))
                                            .bg(if sreq.apply_fx { pal.accent } else { pal.surface_hover })
                                            .flex()
                                            .items_center()
                                            .when(sreq.apply_fx, |s| s.justify_end())
                                            .when(!sreq.apply_fx, |s| s.justify_start())
                                            .child(
                                                div()
                                                    .w(px(15.0))
                                                    .h(px(15.0))
                                                    .rounded(px(999.0))
                                                    .bg(rgba_u8(255, 255, 255, 255)),
                                            ),
                                    ),
                            )
                            // Progress bar / FFmpeg status / error
                            .children((!has_ffmpeg && !job_dl).then(|| {
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(7.0))
                                    .p(px(10.0))
                                    .rounded(px(12.0))
                                    .bg(pal.surface)
                                    .border_1()
                                    .border_color(pal.border)
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(pal.text_secondary)
                                            .child(loc(
                                                "FFmpeg not found - download it once automatically to export MP4.",
                                                "FFmpeg не найден - скачай его один раз автоматически для экспорта MP4.",
                                            )),
                                    )
                                    .child(
                                        action_pill(
                                            "sn_dl_ffmpeg",
                                            loc("Download FFmpeg automatically", "Скачать FFmpeg автоматически"),
                                            pal.accent_soft,
                                            pal.accent,
                                            pal,
                                        )
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            launch_ffmpeg_download_job(this, cx);
                                        })),
                                    )
                            }))
                            .children(working.then(|| {
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(6.0))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .text_color(pal.text_secondary)
                                                    .child(job_status.clone()),
                                            )
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(pal.accent)
                                                    .child(format!("{}%", (job_prog * 100.0).round() as u32)),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .w_full()
                                            .h(px(6.0))
                                            .rounded(px(3.0))
                                            .bg(pal.surface_hover)
                                            .overflow_hidden()
                                            .child(
                                                div()
                                                    .h_full()
                                                    .w(gpui::relative(job_prog))
                                                    .rounded(px(3.0))
                                                    .bg(pal.accent),
                                            ),
                                    )
                            }))
                            .children(job_err.map(|err| {
                                div()
                                    .text_xs()
                                    .text_color(pal.err_red)
                                    .child(err)
                            }))
                            // Action buttons row
                            .child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .gap(px(8.0))
                                    .children(if working {
                                        vec![
                                            action_pill(
                                                "sn_cancel",
                                                loc("Cancel", "Отмена"),
                                                pal.surface,
                                                pal.text_primary,
                                                pal,
                                            )
                                            .on_click(cx.listener(|_, _, _, cx| {
                                                if let Some(c) = SNIPPET_JOB.lock().cancel.as_ref() {
                                                    c.store(true, Ordering::Release);
                                                }
                                                cx.notify();
                                            }))
                                            .into_any_element(),
                                        ]
                                    } else if let Some(ref out_p) = job_out {
                                        let p_rev = out_p.clone();
                                        let p_copy = out_p.clone();
                                        vec![
                                            action_pill(
                                                "sn_open_dir",
                                                loc("Open in folder", "Открыть в папке"),
                                                pal.accent_soft,
                                                pal.accent,
                                                pal,
                                            )
                                            .on_click(cx.listener(move |_, _, _, _| {
                                                reveal_in_explorer(&p_rev);
                                            }))
                                            .into_any_element(),
                                            action_pill(
                                                "sn_copy_file",
                                                loc("Copy file", "Скопировать файл"),
                                                pal.surface,
                                                pal.text_primary,
                                                pal,
                                            )
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                match copy_file_to_clipboard_hdrop(&p_copy) {
                                                    Ok(()) => this.hub.push_toast_with_kind(
                                                        rc_ui_core::hub::ToastKind::Success,
                                                        loc(
                                                            "MP4 copied - paste with Ctrl+V in Telegram/Discord",
                                                            "MP4 скопирован - вставь по Ctrl+V в Telegram/Discord",
                                                        ),
                                                    ),
                                                    Err(e) => this.hub.push_error_toast(format!("{}: {e}", loc("Error", "Ошибка"))),
                                                }
                                                cx.notify();
                                            }))
                                            .into_any_element(),
                                        ]
                                    } else {
                                        vec![
                                            action_pill(
                                                "sn_export_btn",
                                                loc("Create MP4", "Создать MP4"),
                                                if has_ffmpeg { act_bg } else { pal.surface },
                                                if has_ffmpeg { act_fg } else { pal.text_muted },
                                                pal,
                                            )
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                if has_ffmpeg {
                                                    launch_video_snippet_export(this, sreq_export.clone(), cx);
                                                }
                                            }))
                                            .into_any_element(),
                                        ]
                                    }),
                            ),
                    ),
            );

        layers.push(
            div()
                .id("snippet_modal_backdrop")
                .occlude()
                .absolute()
                .inset_0()
                .bg(rgba_u8(0, 0, 0, ((if pal.is_light { 46.0 } else { 142.0 }) * sn_eased) as u8))
                .flex()
                .items_center()
                .justify_center()
                .when(snippet_open && !working, |s| {
                    s.on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            this.snippet_modal = None;
                            cx.notify();
                        }),
                    )
                })
                .child(sn_card)
                .into_any_element(),
        );
    }

    // 8. Floating Nimbus Jam Popover (silky ease-out-quint + create/join/enter animations)
    if jam_anim > 0.01 {
        let je = ease_out_quint(jam_anim);
        let slide_y = (1.0 - je) * -10.0;
        // Live cover-reactive frosted glass matching Floating Stage Deck & Context Menu
        let pop_glass = crate::theme::chrome_glass(pal, je);
        let pop_w = 352.0 - (1.0 - je) * 12.0;
        let is_light = pal.is_light;
        let acc = pal.accent_rgb;

        // Snapshot current Jam transition state once without holding the lock during build.
        let (
            jam_phase,
            form_swap_eased,
            shake_x,
            rim_flash,
            inline_error,
            perm_anim_t,
            member_seen_snap,
            bloom_t,
            badge_alpha,
            enter_elapsed,
            entering_is_create,
        ) = {
            let st = JAM_UI.lock();
            let now = Instant::now();
            let shake_x = st
                .error_shake_at
                .map(|at| {
                    let e = at.elapsed().as_secs_f32() / JAM_SHAKE_SECS;
                    if !anim_on || e >= 1.0 {
                        0.0
                    } else {
                        (e * std::f32::consts::TAU * 3.25).sin() * (1.0 - e).powi(2) * 7.5
                    }
                })
                .unwrap_or(0.0);
            let rim_flash = st
                .error_shake_at
                .map(|at| {
                    let e = at.elapsed().as_secs_f32() / JAM_RIM_FLASH_SECS;
                    if !anim_on || e >= 1.0 {
                        0.0
                    } else {
                        (1.0 - e).powi(2)
                    }
                })
                .unwrap_or(0.0);
            let (bloom_t, badge_alpha, enter_elapsed, entering_is_create) = match &st.phase {
                JamFlowPhase::EnteringRoom {
                    started_at,
                    is_create,
                    ..
                } => {
                    let el = now.duration_since(*started_at).as_secs_f32();
                    let bt = if anim_on && el < JAM_BLOOM_SECS {
                        Some((el / JAM_BLOOM_SECS).clamp(0.0, 1.0))
                    } else {
                        None
                    };
                    let ba = if el < JAM_ENTER_BADGE_SECS {
                        let fade_in = ease_out_quint((el / 0.24).clamp(0.0, 1.0));
                        let fade_out = if el > JAM_ENTER_BADGE_SECS - 0.55 {
                            ((JAM_ENTER_BADGE_SECS - el) / 0.55).clamp(0.0, 1.0)
                        } else {
                            1.0
                        };
                        fade_in * fade_out
                    } else {
                        0.0
                    };
                    (bt, ba, el, *is_create)
                }
                _ => (None, 0.0, JAM_ENTER_ANIM_SECS + 1.0, false),
            };
            let form_swap = if anim_on {
                ease_out_quint(st.form_swap_anim)
            } else {
                1.0
            };
            (
                st.phase.clone(),
                form_swap,
                shake_x,
                rim_flash,
                st.inline_error.clone(),
                ease_in_out_cubic(st.guest_perm_anim),
                st.member_seen_at.clone(),
                bloom_t,
                badge_alpha,
                enter_elapsed,
                entering_is_create,
            )
        };

        let is_pending = matches!(
            jam_phase,
            JamFlowPhase::Creating { .. } | JamFlowPhase::Joining { .. }
        );
        let is_entering = anim_on && enter_elapsed < JAM_ENTER_ANIM_SECS;
        if (is_pending || is_entering || badge_alpha > 0.01 || rim_flash > 0.01) && !need_tick {
            schedule_overlay_tick(cx, 16);
        }

        let err_border_col = if is_light {
            rgba_u8(220, 38, 38, 220)
        } else {
            rgba_u8(248, 113, 113, 235)
        };
        let outer_border = if rim_flash > 0.01 {
            crate::views::lerp_rgba(pop_glass.rim, err_border_col, rim_flash * 0.72)
        } else if let Some(bt) = bloom_t {
            let live_rim = rgba_u8(52, 211, 153, 190);
            crate::views::lerp_rgba(pop_glass.rim, live_rim, (1.0 - bt).powi(2) * 0.55)
        } else {
            pop_glass.rim
        };
        let subtle_fill = pop_glass.subtle_fill;
        let subtle_fill_hover = pop_glass.subtle_hover;
        let divider_col = pop_glass.divider;
        let row_hover = pop_glass.subtle_hover;
        let live_green = if is_light {
            rgba_u8(22, 163, 74, 255)
        } else {
            rgba_u8(52, 211, 153, 255)
        };
        let ok_soft_bg = if is_light {
            rgba_u8(22, 163, 74, 24)
        } else {
            rgba_u8(52, 211, 153, 30)
        };
        let badge_bg = rgba_u8(acc[0], acc[1], acc[2], if is_light { 36 } else { 44 });
        let exit_text = if is_light {
            rgba_u8(220, 38, 38, 230)
        } else {
            rgba_u8(248, 113, 113, 235)
        };
        let exit_hover_bg = if is_light {
            rgba_u8(220, 38, 38, 20)
        } else {
            rgba_u8(239, 68, 68, 28)
        };
        let switch_off_bg = if is_light {
            rgba_u8(15, 23, 42, 42)
        } else {
            rgba_u8(255, 255, 255, 36)
        };

        let status_dot_col = if is_pending {
            pal.accent
        } else {
            match app.hub.jam_status {
                rc_core::JamConnectionStatus::Connected => live_green,
                rc_core::JamConnectionStatus::Connecting => pal.warn_amber,
                rc_core::JamConnectionStatus::Disconnected => pal.text_muted,
            }
        };
        let ping_text = match &jam_phase {
            JamFlowPhase::Creating { .. } => loc("Creating…", "Создание…").to_string(),
            JamFlowPhase::Joining { .. } => loc("Joining…", "Вход…").to_string(),
            _ => match app.hub.jam_status {
                rc_core::JamConnectionStatus::Connected => {
                    if let Some(ms) = app.hub.jam_ping_ms {
                        format!("{ms} {}", loc("ms", "мс"))
                    } else {
                        loc("Online", "В сети").to_string()
                    }
                }
                rc_core::JamConnectionStatus::Connecting => {
                    loc("Connecting…", "Подключение…").to_string()
                }
                rc_core::JamConnectionStatus::Disconnected => loc("Offline", "Оффлайн").to_string(),
            },
        };

        // Subtle live dot halo during pending or immediately after entering a room.
        let dot_halo = if let Some(bt) = bloom_t {
            let e = ease_out_expo(bt);
            let f = (1.0 - bt).powi(2);
            let sz = 6.0 + e * 14.0;
            Some(
                div()
                    .absolute()
                    .left(px((6.0 - sz) * 0.5))
                    .top(px((6.0 - sz) * 0.5))
                    .w(px(sz))
                    .h(px(sz))
                    .rounded(px(999.0))
                    .bg(rgba_u8(52, 211, 153, (165.0 * f).round() as u8))
                    .into_any_element(),
            )
        } else if is_pending && anim_on {
            let ph = (app.anim_elapsed_secs() * 2.2).fract();
            let sz = 6.0 + ease_out_cubic(ph) * 10.0;
            let a = ((1.0 - ph) * 140.0).round() as u8;
            Some(
                div()
                    .absolute()
                    .left(px((6.0 - sz) * 0.5))
                    .top(px((6.0 - sz) * 0.5))
                    .w(px(sz))
                    .h(px(sz))
                    .rounded(px(999.0))
                    .bg(rgba_u8(acc[0], acc[1], acc[2], a))
                    .into_any_element(),
            )
        } else {
            None
        };

        let mut pop = div()
            .id("jam_popover_card")
            .occlude()
            .overflow_hidden()
            .absolute()
            .top(px(58.0 + slide_y))
            .right(px(22.0 - shake_x))
            .w(px(pop_w))
            .p(px(16.0))
            .rounded(px(22.0))
            .bg(pop_glass.bg)
            .border_1()
            .border_color(outer_border)
            .shadow(pop_glass.shadows)
            .opacity(je)
            .flex()
            .flex_col()
            .gap(px(13.0))
            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                cx.stop_propagation();
            })
            .on_mouse_down(MouseButton::Right, |_, _, cx| {
                cx.stop_propagation();
            })
            // Celebratory radial shockwave + glass sheen rendered smoothly behind content on entry
            .children(bloom_t.map(|bt| {
                div()
                    .absolute()
                    .inset_0()
                    .child(render_jam_room_bloom_canvas(
                        bt,
                        acc,
                        is_light,
                        entering_is_create,
                    ))
                    .into_any_element()
            }))
            // Editorial header strip with cover-tinted wash & rounded icon well
            .child(
                div()
                    .relative()
                    .w_full()
                    .p(px(10.0))
                    .rounded(px(14.0))
                    .bg(pop_glass.header_wash)
                    .border_1()
                    .border_color(pop_glass.rim)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(10.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(10.0))
                            .child(
                                div()
                                    .w(px(32.0))
                                    .h(px(32.0))
                                    .rounded(px(10.0))
                                    .bg(rgba_u8(
                                        acc[0],
                                        acc[1],
                                        acc[2],
                                        if is_light { 36 } else { 54 },
                                    ))
                                    .border_1()
                                    .border_color(rgba_u8(acc[0], acc[1], acc[2], 78))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(
                                        icon_svg("icons/friends.svg")
                                            .size(px(15.5))
                                            .text_color(if is_light {
                                                pal.text_primary
                                            } else {
                                                rgba_u8(255, 255, 255, 245)
                                            }),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(0.5))
                                    .child(
                                        div()
                                            .text_size(px(13.5))
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(pal.text_primary)
                                            .child("Nimbus Jam"),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(10.5))
                                            .text_color(pal.text_muted)
                                            .child(loc("Live listening", "Совместное прослушивание")),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .h(px(23.0))
                            .px(px(9.0))
                            .rounded(px(999.0))
                            .bg(subtle_fill)
                            .border_1()
                            .border_color(pop_glass.rim)
                            .flex()
                            .items_center()
                            .gap(px(5.0))
                            .child(
                                div()
                                    .relative()
                                    .w(px(6.0))
                                    .h(px(6.0))
                                    .children(dot_halo)
                                    .child(
                                        div()
                                            .w(px(6.0))
                                            .h(px(6.0))
                                            .rounded(px(999.0))
                                            .bg(status_dot_col),
                                    ),
                            )
                            .child(
                                div()
                                    .text_size(px(10.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pal.text_secondary)
                                    .child(ping_text),
                            ),
                    ),
            );

        if let Some(room) = app.hub.jam_room.clone() {
            let is_host = app.hub.jam_is_host();
            let copied_recently = app
                .jam_copied_at
                .is_some_and(|at| at.elapsed() < Duration::from_millis(1500));
            if copied_recently && !need_tick {
                schedule_overlay_tick(cx, 120);
            }
            let code_for_copy = room.code.clone();
            let invite_url = format!("https://nimbusmusic.online/jam/{}", room.code);

            // Staggered entrance progress curves when a room has just been created or joined.
            let p_code = if is_entering {
                stagger_progress(enter_elapsed, 0.0, 0.34)
            } else {
                1.0
            };
            let p_track = if is_entering {
                stagger_progress(enter_elapsed, 0.06, 0.34)
            } else {
                1.0
            };
            let p_members_hdr = if is_entering {
                stagger_progress(enter_elapsed, 0.10, 0.32)
            } else {
                1.0
            };
            let p_controls = if is_entering {
                stagger_progress(enter_elapsed, 0.16, 0.34)
            } else {
                1.0
            };

            let code_border = if let Some(bt) = bloom_t {
                rgba_u8(52, 211, 153, ((1.0 - bt).powi(2) * 125.0).round() as u8)
            } else {
                rgba_u8(0, 0, 0, 0)
            };

            // Clean single horizontal room code strip with subtle entrance lift & check badge
            pop = pop.child(
                div()
                    .relative()
                    .w_full()
                    .mt(px((1.0 - p_code) * 9.0))
                    .px(px(12.0))
                    .py(px(9.0))
                    .rounded(px(12.0))
                    .bg(if let Some(bt) = bloom_t {
                        crate::views::lerp_rgba(subtle_fill, ok_soft_bg, (1.0 - bt).powi(2) * 0.65)
                    } else {
                        subtle_fill
                    })
                    .border_1()
                    .border_color(code_border)
                    .opacity(p_code)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(10.0))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(1.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.0))
                                    .child(
                                        div()
                                            .text_size(px(10.5))
                                            .text_color(pal.text_muted)
                                            .child(loc("Room code", "Код комнаты")),
                                    )
                                    .children((badge_alpha > 0.02).then(|| {
                                        div()
                                            .px(px(6.0))
                                            .py(px(1.0))
                                            .rounded(px(999.0))
                                            .bg(ok_soft_bg)
                                            .opacity(badge_alpha)
                                            .flex()
                                            .items_center()
                                            .gap(px(3.0))
                                            .child(
                                                icon_svg("icons/check.svg")
                                                    .size(px(9.0))
                                                    .text_color(live_green),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(9.5))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(live_green)
                                                    .child(if entering_is_create {
                                                        loc("Created", "Создана")
                                                    } else {
                                                        loc("Joined", "Вы в комнате")
                                                    }),
                                            )
                                    })),
                            )
                            .child(
                                div()
                                    .text_lg()
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(pal.text_primary)
                                    .child(room.code.clone()),
                            ),
                    )
                    .child({
                        let jcl_hkey = crate::views::hover_key_str("jam_copy_link");
                        let jcl_ht = crate::views::hover_progress(jcl_hkey, 120.0, anim_on);
                        let jcp_hkey = crate::views::hover_key_str("jam_copy_code");
                        let jcp_ht = crate::views::hover_progress(jcp_hkey, 120.0, anim_on);
                        let hover_target = if is_light {
                            rgba_u8(15, 23, 42, 34)
                        } else {
                            rgba_u8(255, 255, 255, 38)
                        };
                        let jcl_bg = crate::views::lerp_rgba(subtle_fill_hover, hover_target, jcl_ht);
                        let jcp_bg = if copied_recently {
                            ok_soft_bg
                        } else {
                            crate::views::lerp_rgba(subtle_fill_hover, hover_target, jcp_ht)
                        };
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .id("jam_copy_link")
                                    .h(px(28.0))
                                    .px(px(10.0))
                                    .rounded(px(8.0))
                                    .bg(jcl_bg)
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_size(px(11.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pal.text_secondary)
                                    .on_hover(cx.listener(move |_, hovered: &bool, _, cx| {
                                        crate::views::set_hover_state(jcl_hkey, *hovered);
                                        cx.notify();
                                    }))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                                            invite_url.clone(),
                                        ));
                                        this.hub.push_toast_with_kind(
                                            rc_ui_core::hub::ToastKind::Success,
                                            loc("Invite link copied", "Ссылка-приглашение скопирована"),
                                        );
                                        cx.stop_propagation();
                                        cx.notify();
                                    }))
                                    .child(loc("Link", "Ссылка")),
                            )
                            .child(
                                div()
                                    .id("jam_copy_code")
                                    .h(px(28.0))
                                    .px(px(10.0))
                                    .rounded(px(8.0))
                                    .bg(jcp_bg)
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_size(px(11.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(if copied_recently {
                                        live_green
                                    } else {
                                        pal.text_primary
                                    })
                                    .on_hover(cx.listener(move |_, hovered: &bool, _, cx| {
                                        crate::views::set_hover_state(jcp_hkey, *hovered);
                                        cx.notify();
                                    }))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                                            code_for_copy.clone(),
                                        ));
                                        this.jam_copied_at = Some(Instant::now());
                                        cx.stop_propagation();
                                        cx.notify();
                                    }))
                                    .child(if copied_recently {
                                        loc("Copied", "Скопировано")
                                    } else {
                                        loc("Copy", "Код")
                                    }),
                            )
                    }),
            );

            // Minimalist current track row (flat, staggered micro-lift entrance)
            if let Some(ref cur) = room.current_track {
                let art = cur
                    .artwork_url
                    .as_deref()
                    .and_then(|u| app.images.get_or_load(u));
                pop = pop.child(
                    div()
                        .w_full()
                        .mt(px((1.0 - p_track) * 8.0))
                        .opacity(p_track)
                        .flex()
                        .items_center()
                        .gap(px(10.0))
                        .min_w_0()
                        .child(artwork_box(art, 36.0, 8.0, pal))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(1.0))
                                .child(
                                    div()
                                        .w_full()
                                        .min_w_0()
                                        .text_xs()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(pal.text_primary)
                                        .whitespace_nowrap()
                                        .overflow_hidden()
                                        .truncate()
                                        .child(cur.title.clone()),
                                )
                                .child(
                                    div()
                                        .w_full()
                                        .min_w_0()
                                        .text_size(px(11.0))
                                        .text_color(pal.text_secondary)
                                        .whitespace_nowrap()
                                        .overflow_hidden()
                                        .truncate()
                                        .child(cur.artist.clone()),
                                ),
                        ),
                );
            }

            // Participants list (staggered on room entry + individual entrance when a friend joins)
            let members_h = app.smooth_scroll.handle("jam_members_scroll");
            let mut members_col = div()
                .id("jam_members_scroll")
                .track_scroll(&members_h)
                .on_scroll(cx.listener(|this, ev: &gpui::ScrollEvent, _, cx| {
                    let dy = f32::from(ev.delta.pixel_delta(px(44.0)).y);
                    this.smooth_scroll
                        .push_wheel_y("jam_members_scroll", dy, None);
                    cx.stop_propagation();
                    cx.notify();
                }))
                .w_full()
                .max_h(px(164.0))
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .gap(px(2.0));

            for (idx, m) in room.members.iter().enumerate() {
                let av = m
                    .avatar_url
                    .as_deref()
                    .and_then(|u| app.images.get_or_load(u));
                let m_ctx = m.clone();
                let code_ctx = room.code.clone();
                let is_ctx_target = matches!(
                    app.context_menu.as_ref().map(|c| &c.kind),
                    Some(crate::app::ContextMenuKind::JamMember { member, .. })
                        if member.sc_user_id == m.sc_user_id && member.username == m.username
                );

                // Combine room-enter stagger with live member-joined entrance flash.
                let stagger_p = if is_entering {
                    stagger_progress(enter_elapsed, 0.11 + (idx.min(6) as f32) * 0.036, 0.30)
                } else {
                    1.0
                };
                let (live_join_p, live_flash) = if anim_on && !is_entering {
                    member_seen_snap
                        .get(&m.sc_user_id)
                        .map(|at| {
                            let el = at.elapsed().as_secs_f32();
                            if el < JAM_MEMBER_ENTER_SECS {
                                let p = ease_out_quint((el / 0.34).clamp(0.0, 1.0));
                                let fl = (1.0 - (el / JAM_MEMBER_ENTER_SECS)).powi(2);
                                (p, fl)
                            } else {
                                (1.0, 0.0)
                            }
                        })
                        .unwrap_or((1.0, 0.0))
                } else {
                    (1.0, 0.0)
                };
                let row_p = stagger_p.min(live_join_p);
                let base_row_bg = if is_ctx_target {
                    row_hover
                } else if live_flash > 0.01 {
                    rgba_u8(52, 211, 153, (live_flash * (if is_light { 34.0 } else { 42.0 })).round() as u8)
                } else {
                    rgba_u8(0, 0, 0, 0)
                };

                members_col = members_col.child(
                    div()
                        .id(("jam_mem", idx))
                        .w_full()
                        .mt(px((1.0 - row_p) * 7.0))
                        .px(px(5.0))
                        .py(px(5.0))
                        .rounded(px(8.0))
                        .bg(base_row_bg)
                        .opacity(row_p)
                        .cursor_pointer()
                        .hover(|s| s.bg(row_hover))
                        .on_mouse_down(
                            MouseButton::Right,
                            cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                                cx.stop_propagation();
                                this.open_jam_member_context_menu(
                                    m_ctx.clone(),
                                    code_ctx.clone(),
                                    ev.position,
                                );
                                cx.notify();
                            }),
                        )
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.0))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .items_center()
                                .gap(px(9.0))
                                .child(artwork_box(av, 26.0, 13.0, pal))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .text_xs()
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(pal.text_primary)
                                        .whitespace_nowrap()
                                        .overflow_hidden()
                                        .truncate()
                                        .child(m.username.clone()),
                                ),
                        )
                        .children(m.is_host.then(|| {
                            div()
                                .px(px(7.0))
                                .py(px(2.0))
                                .rounded(px(999.0))
                                .bg(badge_bg)
                                .text_size(px(10.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(pal.text_secondary)
                                .child(loc("Host", "Хост"))
                        })),
                );
            }

            pop = pop
                .child(div().w_full().h(px(1.0)).bg(divider_col).opacity(p_members_hdr))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(6.0))
                        .opacity(p_members_hdr)
                        .child(
                            div()
                                .text_size(px(11.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(pal.text_muted)
                                .child(format!(
                                    "{} · {}",
                                    loc("Participants", "Участники"),
                                    room.members.len()
                                )),
                        )
                        .child(members_col),
                )
                .child(div().w_full().h(px(1.0)).bg(divider_col).opacity(p_controls));

            // Guest queue permission setting row with smoothly animated sliding toggle-switch
            let perm_track_bg = crate::views::lerp_rgba(switch_off_bg, pal.accent, perm_anim_t);
            let mut perm_row = div()
                .id("jam_guest_perm")
                .w_full()
                .mt(px((1.0 - p_controls) * 6.0))
                .px(px(2.0))
                .py(px(2.0))
                .rounded(px(8.0))
                .flex()
                .items_center()
                .justify_between()
                .gap(px(12.0))
                .opacity(if is_host { p_controls } else { p_controls * 0.65 })
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_xs()
                        .text_color(pal.text_secondary)
                        .child(loc(
                            "Guests can add to queue",
                            "Гости могут добавлять в очередь",
                        )),
                )
                .child(
                    div()
                        .w(px(36.0))
                        .h(px(20.0))
                        .p(px(2.0))
                        .flex_shrink_0()
                        .rounded(px(999.0))
                        .bg(perm_track_bg)
                        .flex()
                        .items_center()
                        .child(
                            div()
                                .ml(px(perm_anim_t * 16.0))
                                .w(px(16.0))
                                .h(px(16.0))
                                .rounded(px(8.0))
                                .bg(rgba_u8(255, 255, 255, 255))
                                .shadow(vec![gpui::BoxShadow {
                                    color: rgba_u8(0, 0, 0, 64).into(),
                                    offset: point(px(0.0), px(1.0)),
                                    blur_radius: px(3.0),
                                    spread_radius: px(0.0),
                                    inset: false,
                                }]),
                        ),
                );
            if is_host {
                perm_row = perm_row.cursor_pointer().on_click(cx.listener(|this, _, _, cx| {
                    this.hub.jam_toggle_guest_queue();
                    cx.stop_propagation();
                    cx.notify();
                }));
            }
            pop = pop
                .child(perm_row)
                .child(div().w_full().h(px(1.0)).bg(divider_col).opacity(p_controls));

            // Guest local pause / resume-and-sync button (leaves host & others playing unaffected)
            if !is_host {
                let local_paused = app.hub.jam_local_paused;
                let lp_bg = if local_paused {
                    rgba_u8(acc[0], acc[1], acc[2], if is_light { 34 } else { 48 })
                } else {
                    subtle_fill
                };
                let lp_border = if local_paused {
                    rgba_u8(acc[0], acc[1], acc[2], 120)
                } else {
                    outer_border
                };
                pop = pop.child(
                    div()
                        .id("jam_local_pause_btn")
                        .w_full()
                        .py(px(8.0))
                        .rounded(px(10.0))
                        .bg(lp_bg)
                        .border_1()
                        .border_color(lp_border)
                        .opacity(p_controls)
                        .hover(|s| s.bg(subtle_fill_hover))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .justify_center()
                        .gap(px(7.0))
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(if local_paused {
                            pal.text_primary
                        } else {
                            pal.text_secondary
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.jam_guest_toggle_local_pause();
                            cx.stop_propagation();
                            cx.notify();
                        }))
                        .child(
                            icon_svg(if local_paused {
                                "icons/play.svg"
                            } else {
                                "icons/pause.svg"
                            })
                            .size(px(13.0))
                            .text_color(if local_paused {
                                pal.accent
                            } else {
                                pal.text_secondary
                            }),
                        )
                        .child(if local_paused {
                            loc("Resume & sync with Jam", "Продолжить и синхронизировать")
                        } else {
                            loc("Pause locally for me", "Локальная пауза")
                        }),
                );
            }

            // Restrained exit button with smooth crimson wash hover
            pop = pop.child({
                let ex_hkey = crate::views::hover_key_str("jam_leave_btn");
                let ex_ht = crate::views::hover_progress(ex_hkey, 125.0, anim_on);
                div()
                    .id("jam_leave_btn")
                    .w_full()
                    .py(px(8.0))
                    .rounded(px(10.0))
                    .bg(crate::views::lerp_rgba(
                        rgba_u8(239, 68, 68, 0),
                        exit_hover_bg,
                        ex_ht,
                    ))
                    .opacity(p_controls)
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_xs()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(exit_text)
                    .on_hover(cx.listener(move |_, hovered: &bool, _, cx| {
                        crate::views::set_hover_state(ex_hkey, *hovered);
                        cx.notify();
                    }))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if is_host {
                            this.hub.jam_end_room();
                        } else {
                            this.hub.jam_leave_room();
                        }
                        if matches!(
                            this.context_menu.as_ref().map(|c| &c.kind),
                            Some(crate::app::ContextMenuKind::JamMember { .. })
                        ) {
                            this.close_context_menu();
                        }
                        this.jam_popover_open = false;
                        cx.stop_propagation();
                        cx.notify();
                    }))
                    .child(if is_host {
                        loc("End Jam", "Завершить Jam")
                    } else {
                        loc("Leave Jam", "Выйти из Jam")
                    })
            });
        } else if let JamFlowPhase::Creating { started_at }
        | JamFlowPhase::Joining { started_at, .. } = &jam_phase
        {
            // Dedicated smooth animated stage while creating or joining a Jam room.
            let elapsed_s = started_at.elapsed().as_secs_f32();
            let (is_join, join_code) = match &jam_phase {
                JamFlowPhase::Joining { code, .. } => (true, Some(code.clone())),
                _ => (false, None),
            };
            let icon_path = if is_join {
                "icons/link.svg"
            } else {
                "icons/friends.svg"
            };
            let title_text = if is_join {
                loc("Joining room…", "Подключаемся к комнате…")
            } else {
                loc("Creating room…", "Создаём комнату…")
            };
            let breath = 0.86 + 0.14 * (elapsed_s * 3.1).sin();
            let cancel_hkey = crate::views::hover_key_str("jam_cancel_pending");
            let cancel_ht = crate::views::hover_progress(cancel_hkey, 120.0, anim_on);

            pop = pop.child(
                div()
                    .w_full()
                    .mt(px((1.0 - form_swap_eased) * 10.0))
                    .opacity(form_swap_eased)
                    .py(px(8.0))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(10.0))
                    // Central radar/ripple orbital emblem
                    .child(
                        div()
                            .relative()
                            .w(px(124.0))
                            .h(px(124.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                div().absolute().inset_0().child(render_jam_pending_canvas(
                                    elapsed_s,
                                    is_join,
                                    acc,
                                    is_light,
                                )),
                            )
                            .child(
                                div()
                                    .relative()
                                    .w(px(44.0))
                                    .h(px(44.0))
                                    .rounded(px(14.0))
                                    .bg(linear_gradient(
                                        135.0,
                                        linear_color_stop(
                                            rgba_u8(
                                                acc[0],
                                                acc[1],
                                                acc[2],
                                                if is_light { 44 } else { 72 },
                                            ),
                                            0.0,
                                        ),
                                        linear_color_stop(
                                            rgba_u8(
                                                acc[0],
                                                acc[1],
                                                acc[2],
                                                if is_light { 24 } else { 36 },
                                            ),
                                            1.0,
                                        ),
                                    ))
                                    .border_1()
                                    .border_color(rgba_u8(acc[0], acc[1], acc[2], 122))
                                    .shadow(vec![gpui::BoxShadow {
                                        color: rgba_u8(acc[0], acc[1], acc[2], 82).into(),
                                        offset: point(px(0.0), px(6.0)),
                                        blur_radius: px(20.0),
                                        spread_radius: px(0.0),
                                        inset: false,
                                    }])
                                    .opacity(breath)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(
                                        icon_svg(icon_path).size(px(19.0)).text_color(if is_light {
                                            pal.text_primary
                                        } else {
                                            rgba_u8(255, 255, 255, 248)
                                        }),
                                    ),
                            ),
                    )
                    // Status title + target code pill (or subtle subtitle)
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .items_center()
                            .gap(px(5.0))
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.text_primary)
                                    .child(title_text),
                            )
                            .child(if let Some(code) = join_code {
                                div()
                                    .px(px(10.0))
                                    .py(px(3.0))
                                    .rounded(px(999.0))
                                    .bg(rgba_u8(
                                        acc[0],
                                        acc[1],
                                        acc[2],
                                        if is_light { 26 } else { 34 },
                                    ))
                                    .border_1()
                                    .border_color(rgba_u8(acc[0], acc[1], acc[2], 88))
                                    .text_size(px(11.5))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(if is_light {
                                        pal.text_primary
                                    } else {
                                        crate::views::readable_accent(pal)
                                    })
                                    .child(code)
                                    .into_any_element()
                            } else {
                                div()
                                    .text_size(px(11.0))
                                    .text_color(pal.text_muted)
                                    .child(loc(
                                        "Syncing playback & shared queue",
                                        "Настраиваем синхронизацию и очередь",
                                    ))
                                    .into_any_element()
                            }),
                    )
                    // Indeterminate shimmer progress rail
                    .child(render_jam_shimmer_rail(elapsed_s, acc, is_light))
                    // Subtle Cancel button so user never feels stuck
                    .child(
                        div()
                            .id("jam_cancel_pending")
                            .mt(px(2.0))
                            .h(px(28.0))
                            .px(px(14.0))
                            .rounded(px(999.0))
                            .bg(crate::views::lerp_rgba(
                                rgba_u8(0, 0, 0, 0),
                                subtle_fill_hover,
                                cancel_ht,
                            ))
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(11.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(crate::views::lerp_rgba(
                                pal.text_muted,
                                pal.text_primary,
                                cancel_ht,
                            ))
                            .on_hover(cx.listener(move |_, hovered: &bool, _, cx| {
                                crate::views::set_hover_state(cancel_hkey, *hovered);
                                cx.notify();
                            }))
                            .on_click(cx.listener(|_, _, _, cx| {
                                cancel_jam_pending();
                                cx.stop_propagation();
                                cx.notify();
                            }))
                            .child(loc("Cancel", "Отмена")),
                    ),
            );
        } else {
            // Not in room: Create room + Join by code (smooth enter/hover/press + inline error)
            let cur_track = snap
                .current_track
                .as_ref()
                .map(rc_core::JamTrack::from_track);
            let cur_playing = snap.state.is_active();
            let cur_pos_ms = (snap.position_secs.max(0.0) * 1000.0).round() as u64;
            let cur_queue: Vec<rc_core::JamTrack> = snap
                .queue
                .iter()
                .take(20)
                .map(rc_core::JamTrack::from_track)
                .collect();

            let jcr_hkey = crate::views::hover_key_str("jam_create_btn");
            let jcr_ht = crate::views::hover_progress(jcr_hkey, 130.0, anim_on);
            let (_, jcr_flash) = crate::views::btn_press_envelope(jcr_hkey, anim_on);
            let jjn_hkey = crate::views::hover_key_str("jam_join_btn");
            let jjn_ht = crate::views::hover_progress(jjn_hkey, 125.0, anim_on);
            let (_, jjn_flash) = crate::views::btn_press_envelope(jjn_hkey, anim_on);
            let join_hover_bg = if is_light {
                rgba_u8(15, 23, 42, 34)
            } else {
                rgba_u8(255, 255, 255, 38)
            };

            pop = pop.child(
                div()
                    .w_full()
                    .mt(px((1.0 - form_swap_eased) * 8.0))
                    .opacity(form_swap_eased)
                    .flex()
                    .flex_col()
                    .gap(px(13.0))
                    .child(
                        div()
                            .text_xs()
                            .text_color(pal.text_secondary)
                            .child(loc(
                                "Listen together in real time with synced playback and shared queue.",
                                "Слушайте музыку вместе в реальном времени с общей очередью.",
                            )),
                    )
                    .child(
                        div()
                            .id("jam_create_btn")
                            .w_full()
                            .h(px(40.0))
                            .rounded(px(12.0))
                            .bg(linear_gradient(
                                135.0,
                                linear_color_stop(
                                    rgba_u8(
                                        acc[0],
                                        acc[1],
                                        acc[2],
                                        if is_light { 225 } else { 215 },
                                    ),
                                    0.0,
                                ),
                                linear_color_stop(
                                    {
                                        let b = rc_ui_core::theme::adaptive_tint_rgb(
                                            if is_light { 24 } else { 240 },
                                            acc,
                                            0.72,
                                            None,
                                        );
                                        rgba_u8(b[0], b[1], b[2], 235)
                                    },
                                    1.0,
                                ),
                            ))
                            .border_1()
                            .border_color(rgba_u8(
                                255,
                                255,
                                255,
                                if is_light { 42 } else { (52.0 + jcr_ht * 36.0).round() as u8 },
                            ))
                            .shadow(vec![gpui::BoxShadow {
                                color: rgba_u8(
                                    acc[0],
                                    acc[1],
                                    acc[2],
                                    (72.0 + jcr_ht * 46.0).round() as u8,
                                )
                                .into(),
                                offset: point(px(0.0), px(6.0 - jcr_ht * 1.5)),
                                blur_radius: px(16.0 + jcr_ht * 8.0),
                                spread_radius: px(0.0),
                                inset: false,
                            }])
                            .opacity((0.95 + jcr_ht * 0.05) * (1.0 - jcr_flash * 0.14))
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .justify_center()
                            .gap(px(7.0))
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(pal.accent_fg)
                            .on_hover(cx.listener(move |_, hovered: &bool, _, cx| {
                                crate::views::set_hover_state(jcr_hkey, *hovered);
                                cx.notify();
                            }))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                cx.stop_propagation();
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                crate::views::trigger_btn_press(jcr_hkey);
                                if this.hub.jam_status == rc_core::JamConnectionStatus::Connected {
                                    notify_jam_creating();
                                }
                                this.hub.jam_create_room(
                                    cur_track.clone(),
                                    cur_playing,
                                    cur_pos_ms,
                                    cur_queue.clone(),
                                );
                                cx.stop_propagation();
                                cx.notify();
                            }))
                            .child(
                                icon_svg("icons/plus.svg")
                                    .size(px(13.0))
                                    .text_color(pal.accent_fg),
                            )
                            .child(loc("Create room", "Создать комнату")),
                    )
                    .child(div().w_full().h(px(1.0)).bg(divider_col))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(7.0))
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pal.text_muted)
                                    .child(loc("Join by code", "Войти по коду")),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.0))
                                    .child(
                                        text_box_display(
                                            "jam_code_input",
                                            &app.hub.jam_code_input,
                                            "NMB-4K9",
                                            app.active_field == ActiveTextField::JamCode,
                                            false,
                                            pal,
                                        )
                                        .flex_1()
                                        .min_w_0()
                                        .when(rim_flash > 0.02, |s| {
                                            s.border_1().border_color(crate::views::lerp_rgba(
                                                rgba_u8(0, 0, 0, 0),
                                                err_border_col,
                                                rim_flash * 0.85,
                                            ))
                                        })
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.focus_text_field(ActiveTextField::JamCode);
                                            cx.stop_propagation();
                                            cx.notify();
                                        })),
                                    )
                                    .child(
                                        div()
                                            .id("jam_join_btn")
                                            .h(px(34.0))
                                            .px(px(14.0))
                                            .rounded(px(10.0))
                                            .bg(crate::views::lerp_rgba(
                                                subtle_fill_hover,
                                                join_hover_bg,
                                                jjn_ht,
                                            ))
                                            .opacity(1.0 - jjn_flash * 0.14)
                                            .cursor_pointer()
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .text_xs()
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(pal.text_primary)
                                            .on_hover(cx.listener(move |_, hovered: &bool, _, cx| {
                                                crate::views::set_hover_state(jjn_hkey, *hovered);
                                                cx.notify();
                                            }))
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                crate::views::trigger_btn_press(jjn_hkey);
                                                let code = this.hub.jam_code_input.clone();
                                                notify_jam_joining(&code);
                                                if !code.trim().is_empty() {
                                                    this.hub.jam_join_room(&code);
                                                    this.active_field = ActiveTextField::None;
                                                }
                                                cx.stop_propagation();
                                                cx.notify();
                                            }))
                                            .child(loc("Join", "Войти")),
                                    ),
                            )
                            .children(inline_error.map(|err| {
                                div()
                                    .text_size(px(11.0))
                                    .text_color(exit_text)
                                    .child(err)
                            })),
                    ),
            );

            if app.hub.jam_status != rc_core::JamConnectionStatus::Connected {
                pop = pop.child(
                    div()
                        .id("jam_open_settings")
                        .pt(px(2.0))
                        .text_size(px(11.0))
                        .text_color(pal.accent)
                        .cursor_pointer()
                        .hover(|s| s.opacity(0.85))
                        .on_click(cx.listener(|this, _, _, cx| {
                            if matches!(
                                this.context_menu.as_ref().map(|c| &c.kind),
                                Some(crate::app::ContextMenuKind::JamMember { .. })
                            ) {
                                this.close_context_menu();
                            }
                            this.jam_popover_open = false;
                            this.settings_show_advanced = true;
                            crate::views::settings::focus_advanced_tab();
                            this.hub.navigate_to(rc_ui_core::prefs::NavPage::Settings);
                            cx.stop_propagation();
                            cx.notify();
                        }))
                        .child(loc(
                            "Configure Nimbus Server address",
                            "Настроить адрес Nimbus Server",
                        )),
                );
            }
        }

        layers.push(
            div()
                .id("jam_popover_backdrop")
                .occlude()
                .absolute()
                .inset_0()
                .when(jam_open, |s| {
                    s.on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            this.jam_popover_open = false;
                            if this.active_field == ActiveTextField::JamCode {
                                this.active_field = ActiveTextField::None;
                            }
                            cx.stop_propagation();
                            cx.notify();
                        }),
                    )
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(|this, _, _, cx| {
                            this.jam_popover_open = false;
                            if this.active_field == ActiveTextField::JamCode {
                                this.active_field = ActiveTextField::None;
                            }
                            cx.stop_propagation();
                            cx.notify();
                        }),
                    )
                })
                .child(pop)
                .into_any_element(),
        );
    }

    // 9. Unified Nimbus Context Menu (HIGHEST z-index — floats cleanly above jam_popover)
    let ctx_anim = app.context_menu_anim.clamp(0.0, 1.0);
    if ctx_anim > 0.01
        && let Some(menu) = app
            .context_menu
            .as_ref()
            .or(app.context_menu_closing.as_ref())
            .cloned()
    {
        let eased = 1.0 - (1.0 - ctx_anim).powi(3);
        let is_light = pal.is_light;
        let win_w = app.viewport_size[0].max(640.0);
        let win_h = app.viewport_size[1].max(480.0);

        // Live cover-reactive frosted glass matching Floating Stage Deck & Jam Popover
        let ctx_glass = crate::theme::chrome_glass(pal, eased);
        let acc = pal.accent_rgb;
        let menu_rim = ctx_glass.rim;
        let divider_col = ctx_glass.divider;
        let hover_bg = rgba_u8(acc[0], acc[1], acc[2], if is_light { 26 } else { 36 });
        let badge_fill = rgba_u8(acc[0], acc[1], acc[2], if is_light { 34 } else { 42 });
        let danger_fg = if is_light {
            rgba_u8(220, 38, 38, 235)
        } else {
            rgba_u8(248, 113, 113, 240)
        };
        let danger_hover_bg = if is_light {
            rgba_u8(220, 38, 38, 18)
        } else {
            rgba_u8(239, 68, 68, 28)
        };
        let ok_green = if is_light {
            rgba_u8(22, 163, 74, 255)
        } else {
            rgba_u8(52, 211, 153, 255)
        };

        enum CtxTrailing {
            None,
            Chevron,
            Label(String, gpui::Rgba),
            Badge(String, gpui::Rgba),
        }

        let ctx_divider = || {
            div()
                .w_full()
                .px(px(6.0))
                .py(px(3.5))
                .child(div().w_full().h(px(1.0)).bg(divider_col))
        };

        let ctx_row = |id: &'static str,
                       icon: &'static str,
                       icon_fg: gpui::Rgba,
                       label: &'static str,
                       fg: gpui::Rgba,
                       row_hover: gpui::Rgba,
                       trailing: CtxTrailing,
                       cx: &mut Context<NimbusGpuiApp>| {
            let hkey = crate::views::hover_key_str(id);
            let ht = crate::views::hover_progress(hkey, 120.0, anim_on);
            let mut row = div()
                .id(id)
                .w_full()
                .h(px(34.0))
                .px(px(9.0))
                .rounded(px(10.0))
                .bg(crate::views::lerp_rgba(rgba_u8(0, 0, 0, 0), row_hover, ht))
                .flex()
                .items_center()
                .gap(px(10.0))
                .cursor_pointer()
                .on_hover(cx.listener(move |_, hovered: &bool, _, cx| {
                    crate::views::set_hover_state(hkey, *hovered);
                    cx.notify();
                }))
                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                    cx.stop_propagation();
                })
                .on_mouse_down(MouseButton::Right, |_, _, cx| {
                    cx.stop_propagation();
                })
                .child(
                    icon_svg(icon)
                        .size(px(15.0))
                        .flex_shrink_0()
                        .text_color(crate::views::lerp_rgba(icon_fg, fg, ht * 0.4)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(13.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(fg)
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .truncate()
                        .child(label),
                );
            match trailing {
                CtxTrailing::None => {}
                CtxTrailing::Chevron => {
                    row = row.child(
                        icon_svg("icons/forward.svg")
                            .size(px(12.0))
                            .flex_shrink_0()
                            .text_color(pal.text_muted),
                    );
                }
                CtxTrailing::Label(txt, col) => {
                    row = row.child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(11.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(col)
                            .child(txt),
                    );
                }
                CtxTrailing::Badge(txt, col) => {
                    row = row.child(
                        div()
                            .flex_shrink_0()
                            .px(px(6.5))
                            .py(px(1.5))
                            .rounded(px(6.0))
                            .bg(badge_fill)
                            .text_size(px(10.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(col)
                            .child(txt),
                    );
                }
            }
            row
        };

        // Measure width & estimated height per menu kind for exact bottom-edge flip + clamping.
        let (menu_w, est_h) = match &menu.kind {
            crate::app::ContextMenuKind::Track(tr) => {
                let is_local = tr.is_local();
                let is_offline = app.hub.offline.iter().any(|e| e.track.id == tr.id);
                let has_jam_add = app
                    .hub
                    .jam_room
                    .as_ref()
                    .is_some_and(|r| app.hub.jam_is_host() || r.guests_can_add_to_queue);
                let has_hide = !is_local && tr.user.id != 0;
                let has_offline_rm = !is_local && is_offline;
                let has_offline_dl = !is_local && !is_offline;

                let mut rows = 1usize; // Play next
                if has_jam_add {
                    rows += 1;
                }
                rows += 3; // Add to playlist, Similar vibe, Video snippet
                if has_offline_dl {
                    rows += 1;
                }
                rows += 2; // Track page, Open artist
                if !is_local {
                    rows += 1; // Copy SC link
                }
                let has_danger = has_hide || has_offline_rm;
                if has_hide {
                    rows += 1;
                }
                if has_offline_rm {
                    rows += 1;
                }
                let dividers = 3 + usize::from(has_danger);
                let h = 14.0 + 44.0 + rows as f32 * 35.0 + dividers as f32 * 10.0;
                (252.0_f32, h)
            }
            crate::app::ContextMenuKind::Playlist(pl) => {
                let is_mine = app.hub.api.current_profile().is_some_and(|u| u.id == pl.user.id);
                let has_tracks = !pl.tracks.is_empty();
                let has_artist = pl.user.id != 0;
                let has_link = pl.permalink_url.as_deref().is_some_and(|u| !u.is_empty());
                let rows = 1
                    + if has_tracks { 3 } else { 1 }
                    + usize::from(has_artist)
                    + usize::from(has_link)
                    + usize::from(is_mine);
                let dividers = 2 + usize::from(is_mine);
                let h = 14.0 + 50.0 + rows as f32 * 35.0 + dividers as f32 * 10.0;
                (252.0_f32, h)
            }
            crate::app::ContextMenuKind::JamMember { member, room_code } => {
                let my_uid = app.hub.current_user_id();
                let is_self = my_uid.is_some() && my_uid == Some(member.sc_user_id);
                let is_host = app.hub.jam_is_host();
                let has_profile = member.sc_user_id != 0;
                let has_link = app.hub.user_permalink_url(member.sc_user_id).is_some();
                let has_code = !room_code.is_empty();
                let has_host_perm = is_host && !is_self && app.hub.jam_room.is_some();
                let rows = usize::from(has_profile)
                    + 1 // Copy username
                    + usize::from(has_link)
                    + usize::from(has_code)
                    + usize::from(has_host_perm);
                let dividers = 1 + usize::from(has_host_perm);
                let h = 14.0 + 44.0 + rows as f32 * 35.0 + dividers as f32 * 10.0;
                (244.0_f32, h)
            }
        };

        let margin = 12.0_f32;
        let base_mx = menu.pos[0].clamp(margin, (win_w - menu_w - margin).max(margin));
        let preferred_y = if menu.pos[1] + est_h + margin > win_h && menu.pos[1] > est_h + margin {
            menu.pos[1] - est_h
        } else {
            menu.pos[1]
        };
        let base_my = preferred_y.clamp(margin, (win_h - est_h - margin).max(margin));
        let eff_w = menu_w - (1.0 - eased) * 8.0;
        let mx = base_mx + (1.0 - eased) * 4.0;
        let my = base_my + (1.0 - eased) * -5.0;

        let mut card = div()
            .id("nimbus_ctx_menu")
            .occlude()
            .absolute()
            .left(px(mx))
            .top(px(my))
            .w(px(eff_w))
            .p(px(7.0))
            .rounded(px(16.0))
            .bg(ctx_glass.bg)
            .border_1()
            .border_color(menu_rim)
            .opacity(eased)
            .shadow(ctx_glass.shadows)
            .flex()
            .flex_col()
            .gap(px(2.0))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation());

        match menu.kind {
            crate::app::ContextMenuKind::Track(tr) => {
                let is_local = tr.is_local();
                let is_offline = app.hub.offline.iter().any(|e| e.track.id == tr.id);
                let art = tr
                    .small_artwork_url()
                    .and_then(|u| app.images.get_or_load(&u));
                let has_jam_add = app
                    .hub
                    .jam_room
                    .as_ref()
                    .is_some_and(|r| app.hub.jam_is_host() || r.guests_can_add_to_queue);

                let tr_next = tr.clone();
                let tr_jam = tr.clone();
                let tr_pl = tr.clone();
                let tr_vibe = tr.clone();
                let tr_snip = tr.clone();
                let tr_hide = tr.clone();
                let tr_allow = tr.clone();
                let tr_hero = tr.clone();
                let tr_link = tr.clone();
                let tr_off_dl = tr.clone();
                let tr_off_rm = tr.clone();
                let artist_id = tr.user.id;

                // Accent-washed identity banner header
                card = card
                    .child(
                        div()
                            .w_full()
                            .px(px(8.0))
                            .py(px(7.0))
                            .rounded(px(11.0))
                            .bg(ctx_glass.header_wash)
                            .border_1()
                            .border_color(divider_col)
                            .flex()
                            .items_center()
                            .gap(px(10.0))
                            .child(playlist_mini_cover(art, 34.0, 8.0, pal))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .flex()
                                    .flex_col()
                                    .gap(px(1.5))
                                    .child(
                                        div()
                                            .w_full()
                                            .text_size(px(12.5))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(pal.text_primary)
                                            .whitespace_nowrap()
                                            .overflow_hidden()
                                            .truncate()
                                            .child(tr.title.clone()),
                                    )
                                    .child(
                                        div()
                                            .w_full()
                                            .text_size(px(11.0))
                                            .text_color(pal.text_secondary)
                                            .whitespace_nowrap()
                                            .overflow_hidden()
                                            .truncate()
                                            .child(tr.user.display_name().to_string()),
                                    ),
                            ),
                    )
                    // Group 1: Playback & Jam queue
                    .child(ctx_divider())
                    .child(
                        ctx_row(
                            "ctx_play_next",
                            "icons/queue.svg",
                            pal.text_secondary,
                            loc("Play next", "Играть следующим"),
                            pal.text_primary,
                            hover_bg,
                            CtxTrailing::None,
                            cx,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.player_enqueue_next(tr_next.clone());
                            this.close_context_menu();
                            cx.notify();
                        })),
                    );

                if has_jam_add {
                    card = card.child(
                        ctx_row(
                            "ctx_jam_queue",
                            "icons/friends.svg",
                            pal.accent,
                            loc("Add to Jam queue", "Добавить в очередь Jam"),
                            pal.text_primary,
                            hover_bg,
                            CtxTrailing::None,
                            cx,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.player_enqueue_end(tr_jam.clone());
                            this.close_context_menu();
                            cx.notify();
                        })),
                    );
                }

                // Group 2: Library & Tools
                card = card
                    .child(ctx_divider())
                    .child(
                        ctx_row(
                            "ctx_add_pl",
                            "icons/plus.svg",
                            pal.text_secondary,
                            loc("Add to playlist", "Добавить в плейлист"),
                            pal.text_primary,
                            hover_bg,
                            CtxTrailing::Chevron,
                            cx,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.hub.add_to_playlist_track = Some(tr_pl.clone());
                            this.close_context_menu();
                            cx.notify();
                        })),
                    )
                    .child(
                        ctx_row(
                            "ctx_vibe",
                            "icons/sparkle.svg",
                            pal.text_secondary,
                            loc("Similar vibe next", "Похожий вайб далее"),
                            pal.text_primary,
                            hover_bg,
                            CtxTrailing::None,
                            cx,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            let audio = this.audio.clone();
                            this.hub.queue_similar_vibe(tr_vibe.clone(), audio);
                            this.close_context_menu();
                            cx.notify();
                        })),
                    )
                    .child({
                        let accent_c = pal.accent_rgb;
                        ctx_row(
                            "ctx_snippet",
                            "icons/reels.svg",
                            pal.text_secondary,
                            loc("Make video snippet", "Сделать видео-сниппет"),
                            pal.text_primary,
                            hover_bg,
                            CtxTrailing::Chevron,
                            cx,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            let snap_now = this.audio.snapshot();
                            let start_ms = if snap_now
                                .current_track
                                .as_ref()
                                .is_some_and(|c| c.id == tr_snip.id)
                            {
                                (snap_now.position_secs.max(0.0) * 1000.0).round() as u64
                            } else {
                                0
                            };
                            let end_ms = start_ms.saturating_add(15_000);
                            let cover_b = tr_snip
                                .best_artwork_url()
                                .and_then(|u| this.images.get_or_load(&u))
                                .map(|img| img.bytes().to_vec());
                            open_snippet_modal_for_track(
                                this,
                                tr_snip.clone(),
                                start_ms,
                                end_ms,
                                false,
                                None,
                                accent_c,
                                cover_b,
                            );
                            this.close_context_menu();
                            cx.notify();
                        }))
                    });

                if !is_local && !is_offline {
                    card = card.child(
                        ctx_row(
                            "ctx_offline_dl",
                            "icons/download.svg",
                            pal.text_secondary,
                            loc("Download offline", "Скачать оффлайн"),
                            pal.text_primary,
                            hover_bg,
                            CtxTrailing::None,
                            cx,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.toggle_offline_track(tr_off_dl.clone());
                            this.close_context_menu();
                            cx.notify();
                        })),
                    );
                }

                // Group 3: Navigation & Share
                card = card
                    .child(ctx_divider())
                    .child(
                        ctx_row(
                            "ctx_track_page",
                            "icons/wave.svg",
                            pal.text_secondary,
                            loc("Track page", "Страница трека"),
                            pal.text_primary,
                            hover_bg,
                            CtxTrailing::Chevron,
                            cx,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.hub.open_track_hero(tr_hero.clone());
                            this.close_context_menu();
                            cx.notify();
                        })),
                    )
                    .child(
                        ctx_row(
                            "ctx_artist",
                            "icons/user.svg",
                            pal.text_secondary,
                            loc("Open artist", "Открыть исполнителя"),
                            pal.text_primary,
                            hover_bg,
                            CtxTrailing::Chevron,
                            cx,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.hub.open_artist(artist_id);
                            this.close_context_menu();
                            cx.notify();
                        })),
                    );

                if !is_local {
                    card = card.child(
                        ctx_row(
                            "ctx_copy_link",
                            "icons/link.svg",
                            pal.text_secondary,
                            loc("Copy SoundCloud link", "Копировать ссылку"),
                            pal.text_primary,
                            hover_bg,
                            CtxTrailing::None,
                            cx,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.copy_track_link(&tr_link, cx);
                            this.close_context_menu();
                            cx.notify();
                        })),
                    );
                }

                // Group 4: Filter exceptions & destructive actions
                let has_allow = !is_local && tr_allow.id != 0;
                let is_allowed = has_allow && app.hub.blocklist.is_track_allowed(tr_allow.id);
                let has_hide = !is_local && tr_hide.user.id != 0;
                let has_offline_rm = !is_local && is_offline;
                if has_allow || has_hide || has_offline_rm {
                    card = card.child(ctx_divider());
                    if has_allow {
                        let tr_allow_click = tr_allow.clone();
                        let allow_icon_col = if is_allowed {
                            pal.accent
                        } else {
                            pal.text_secondary
                        };
                        let allow_lbl = if is_allowed {
                            loc("Remove from exceptions", "Убрать из исключений")
                        } else {
                            loc("Don't hide by Anti-junk", "Не скрывать анти-мусором")
                        };
                        card = card.child(
                            ctx_row(
                                "ctx_toggle_allow_track",
                                "icons/check.svg",
                                allow_icon_col,
                                allow_lbl,
                                if is_allowed {
                                    pal.accent
                                } else {
                                    pal.text_primary
                                },
                                hover_bg,
                                CtxTrailing::None,
                                cx,
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.hub.toggle_allowed_track(&tr_allow_click);
                                this.close_context_menu();
                                cx.notify();
                            })),
                        );
                    }
                    if has_offline_rm {
                        card = card.child(
                            ctx_row(
                                "ctx_offline_rm",
                                "icons/trash.svg",
                                danger_fg,
                                loc("Remove offline copy", "Удалить из оффлайна"),
                                danger_fg,
                                danger_hover_bg,
                                CtxTrailing::None,
                                cx,
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.toggle_offline_track(tr_off_rm.clone());
                                this.close_context_menu();
                                cx.notify();
                            })),
                        );
                    }
                    if has_hide {
                        let hide_uid = tr_hide.user.id;
                        let hide_name = tr_hide.user.display_name().to_string();
                        card = card.child(
                            ctx_row(
                                "ctx_hide_channel",
                                "icons/close.svg",
                                danger_fg,
                                loc("Hide channel from Wave", "Скрыть канал из волны"),
                                danger_fg,
                                danger_hover_bg,
                                CtxTrailing::None,
                                cx,
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.hub.hide_channel(hide_uid, &hide_name);
                                this.close_context_menu();
                                cx.notify();
                            })),
                        );
                    }
                }
            }
            crate::app::ContextMenuKind::Playlist(pl) => {
                let is_album = pl.is_album_or_release();
                let kind_lbl = loc(pl.release_kind_en(), pl.release_kind_ru());
                let art = pl
                    .small_artwork_url()
                    .or_else(|| pl.best_artwork_url())
                    .and_then(|u| app.images.get_or_load(&u));
                let is_mine = app.hub.api.current_profile().is_some_and(|u| u.id == pl.user.id);
                let track_cnt = pl.track_count.max(pl.tracks.len() as u64);
                let meta_line = format!(
                    "{kind_lbl} · {} · {} {}",
                    pl.user.display_name(),
                    track_cnt,
                    loc("tracks", "тр.")
                );

                let pl_open = pl.clone();
                let pl_play = pl.clone();
                let pl_shuf = pl.clone();
                let pl_next = pl.clone();
                let pl_link = pl.clone();
                let artist_id = pl.user.id;
                let pl_id = pl.id;

                card = card
                    .child(
                        div()
                            .w_full()
                            .px(px(8.0))
                            .py(px(7.0))
                            .rounded(px(11.0))
                            .bg(ctx_glass.header_wash)
                            .border_1()
                            .border_color(divider_col)
                            .flex()
                            .items_center()
                            .gap(px(10.0))
                            .child(playlist_mini_cover(art, 34.0, 8.0, pal))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .flex()
                                    .flex_col()
                                    .gap(px(1.5))
                                    .child(
                                        div()
                                            .w_full()
                                            .text_size(px(12.5))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(pal.text_primary)
                                            .whitespace_nowrap()
                                            .overflow_hidden()
                                            .truncate()
                                            .child(crate::views::clean_playlist_title(&pl.title).to_string()),
                                    )
                                    .child(
                                        div()
                                            .w_full()
                                            .text_size(px(11.0))
                                            .text_color(pal.text_secondary)
                                            .whitespace_nowrap()
                                            .overflow_hidden()
                                            .truncate()
                                            .child(meta_line),
                                    ),
                            ),
                    )
                    .child(ctx_divider())
                    .child(
                        ctx_row(
                            "ctx_pl_play",
                            "icons/play.svg",
                            pal.accent,
                            loc("Play", "Слушать"),
                            pal.text_primary,
                            hover_bg,
                            CtxTrailing::None,
                            cx,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            if !pl_play.tracks.is_empty() {
                                if !this.hub.jam_is_guest() {
                                    this.audio
                                        .set_discord_context_title(Some(pl_play.title.clone()));
                                }
                                this.player_play_queue(pl_play.tracks.clone(), 0);
                            } else {
                                this.hub.open_playlist_ref(&pl_play);
                            }
                            this.close_context_menu();
                            cx.notify();
                        })),
                    );

                if !pl.tracks.is_empty() {
                    card = card
                        .child(
                            ctx_row(
                                "ctx_pl_shuffle",
                                "icons/shuffle.svg",
                                pal.text_secondary,
                                loc("Shuffle play", "Слушать вперемешку"),
                                pal.text_primary,
                                hover_bg,
                                CtxTrailing::None,
                                cx,
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                if !this.hub.jam_is_guest() {
                                    this.audio
                                        .set_discord_context_title(Some(pl_shuf.title.clone()));
                                }
                                this.player_play_queue(pl_shuf.tracks.clone(), 0);
                                if !this.audio.snapshot().shuffle {
                                    this.player_toggle_shuffle();
                                }
                                this.close_context_menu();
                                cx.notify();
                            })),
                        )
                        .child(
                            ctx_row(
                                "ctx_pl_next",
                                "icons/queue.svg",
                                pal.text_secondary,
                                loc("Play next", "Играть следующим"),
                                pal.text_primary,
                                hover_bg,
                                CtxTrailing::None,
                                cx,
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                for t in pl_next.tracks.iter().rev().cloned() {
                                    this.player_enqueue_next(t);
                                }
                                this.close_context_menu();
                                cx.notify();
                            })),
                        );
                }

                card = card.child(ctx_divider()).child(
                    ctx_row(
                        "ctx_pl_open",
                        "icons/library.svg",
                        pal.text_secondary,
                        if is_album {
                            loc("Open album", "Открыть альбом")
                        } else {
                            loc("Open playlist", "Открыть плейлист")
                        },
                        pal.text_primary,
                        hover_bg,
                        CtxTrailing::Chevron,
                        cx,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.hub.open_playlist_ref(&pl_open);
                        this.close_context_menu();
                        cx.notify();
                    })),
                );

                if artist_id != 0 {
                    card = card.child(
                        ctx_row(
                            "ctx_pl_artist",
                            "icons/user.svg",
                            pal.text_secondary,
                            loc("Open artist", "Открыть исполнителя"),
                            pal.text_primary,
                            hover_bg,
                            CtxTrailing::Chevron,
                            cx,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.hub.open_artist(artist_id);
                            this.close_context_menu();
                            cx.notify();
                        })),
                    );
                }

                if pl.permalink_url.as_deref().is_some_and(|u| !u.is_empty()) {
                    card = card.child(
                        ctx_row(
                            "ctx_pl_link",
                            "icons/link.svg",
                            pal.text_secondary,
                            loc("Copy link", "Копировать ссылку"),
                            pal.text_primary,
                            hover_bg,
                            CtxTrailing::None,
                            cx,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.copy_playlist_link(&pl_link, cx);
                            this.close_context_menu();
                            cx.notify();
                        })),
                    );
                }

                if is_mine {
                    card = card.child(ctx_divider()).child(
                        ctx_row(
                            "ctx_pl_del",
                            "icons/trash.svg",
                            danger_fg,
                            if is_album {
                                loc("Delete album", "Удалить альбом")
                            } else {
                                loc("Delete playlist", "Удалить плейлист")
                            },
                            danger_fg,
                            danger_hover_bg,
                            CtxTrailing::None,
                            cx,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.hub.delete_playlist_by_id(pl_id);
                            this.close_context_menu();
                            cx.notify();
                        })),
                    );
                }
            }
            crate::app::ContextMenuKind::JamMember { member, room_code } => {
                let my_uid = app.hub.current_user_id();
                let is_self = my_uid.is_some() && my_uid == Some(member.sc_user_id);
                let is_host = app.hub.jam_is_host();
                let av = member
                    .avatar_url
                    .as_deref()
                    .and_then(|u| app.images.get_or_load(u));
                let role_label = if is_self && member.is_host {
                    loc("You · room host", "Вы · хост комнаты")
                } else if is_self {
                    loc("You", "Это вы")
                } else if member.is_host {
                    loc("Room host", "Хост комнаты")
                } else {
                    loc("Participant", "Участник")
                };
                let profile_url = app.hub.user_permalink_url(member.sc_user_id);
                let guests_can_queue = app
                    .hub
                    .jam_room
                    .as_ref()
                    .is_some_and(|r| r.guests_can_add_to_queue);

                let uname_copy = member.username.clone();
                let uid_open = member.sc_user_id;
                let code_copy = room_code.clone();

                // Accent-washed member identity header
                card = card
                    .child(
                        div()
                            .w_full()
                            .px(px(8.0))
                            .py(px(7.0))
                            .rounded(px(11.0))
                            .bg(ctx_glass.header_wash)
                            .border_1()
                            .border_color(divider_col)
                            .flex()
                            .items_center()
                            .gap(px(10.0))
                            .child(artwork_box(av, 34.0, 17.0, pal))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .flex()
                                    .flex_col()
                                    .gap(px(1.5))
                                    .child(
                                        div()
                                            .w_full()
                                            .text_size(px(12.5))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(pal.text_primary)
                                            .whitespace_nowrap()
                                            .overflow_hidden()
                                            .truncate()
                                            .child(member.username.clone()),
                                    )
                                    .child(
                                        div()
                                            .w_full()
                                            .text_size(px(11.0))
                                            .text_color(pal.text_secondary)
                                            .whitespace_nowrap()
                                            .overflow_hidden()
                                            .truncate()
                                            .child(role_label),
                                    ),
                            ),
                    )
                    // Group 1: Profile & Copy
                    .child(ctx_divider());

                if uid_open != 0 {
                    card = card.child(
                        ctx_row(
                            "ctx_jam_open_profile",
                            "icons/user.svg",
                            pal.text_secondary,
                            loc("Open profile", "Открыть профиль"),
                            pal.text_primary,
                            hover_bg,
                            CtxTrailing::Chevron,
                            cx,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.hub.open_artist(uid_open);
                            this.jam_popover_open = false;
                            this.close_context_menu();
                            cx.notify();
                        })),
                    );
                }

                card = card.child(
                    ctx_row(
                        "ctx_jam_copy_name",
                        "icons/copy.svg",
                        pal.text_secondary,
                        loc("Copy username", "Скопировать ник"),
                        pal.text_primary,
                        hover_bg,
                        CtxTrailing::None,
                        cx,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        cx.write_to_clipboard(gpui::ClipboardItem::new_string(uname_copy.clone()));
                        this.hub.push_toast_with_kind(
                            rc_ui_core::hub::ToastKind::Success,
                            loc("Username copied", "Ник скопирован"),
                        );
                        this.close_context_menu();
                        cx.notify();
                    })),
                );

                if let Some(url) = profile_url {
                    card = card.child(
                        ctx_row(
                            "ctx_jam_copy_link",
                            "icons/link.svg",
                            pal.text_secondary,
                            loc("Copy profile link", "Скопировать ссылку"),
                            pal.text_primary,
                            hover_bg,
                            CtxTrailing::None,
                            cx,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            cx.write_to_clipboard(gpui::ClipboardItem::new_string(url.clone()));
                            this.hub.push_toast_with_kind(
                                rc_ui_core::hub::ToastKind::Success,
                                loc("Profile link copied", "Ссылка на профиль скопирована"),
                            );
                            this.close_context_menu();
                            cx.notify();
                        })),
                    );
                }

                if !code_copy.is_empty() {
                    card = card.child(
                        ctx_row(
                            "ctx_jam_copy_code",
                            "icons/friends.svg",
                            pal.text_secondary,
                            loc("Copy room code", "Код комнаты"),
                            pal.text_primary,
                            hover_bg,
                            CtxTrailing::Label(code_copy.clone(), pal.text_muted),
                            cx,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                                code_copy.clone(),
                            ));
                            this.jam_copied_at = Some(Instant::now());
                            this.hub.push_toast_with_kind(
                                rc_ui_core::hub::ToastKind::Success,
                                loc("Room code copied", "Код комнаты скопирован"),
                            );
                            this.close_context_menu();
                            cx.notify();
                        })),
                    );
                }

                // Group 2: Host controls supported by `ClientMsg::JamSetPermissions` (room-wide).
                if is_host && !is_self && app.hub.jam_room.is_some() {
                    card = card.child(ctx_divider()).child(
                        ctx_row(
                            "ctx_jam_toggle_guest_queue",
                            "icons/queue.svg",
                            if guests_can_queue {
                                ok_green
                            } else {
                                pal.text_secondary
                            },
                            loc("Guest queue access", "Очередь для всех гостей"),
                            pal.text_primary,
                            hover_bg,
                            CtxTrailing::Badge(
                                if guests_can_queue {
                                    loc("On", "Вкл").to_string()
                                } else {
                                    loc("Off", "Выкл").to_string()
                                },
                                if guests_can_queue {
                                    ok_green
                                } else {
                                    pal.text_muted
                                },
                            ),
                            cx,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.hub.jam_toggle_guest_queue();
                            this.close_context_menu();
                            cx.notify();
                        })),
                    );
                }
            }
        }

        layers.push(
            div()
                .id("ctx_menu_backdrop")
                .absolute()
                .inset_0()
                .when(app.context_menu.is_some(), |s| {
                    s.occlude()
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _, cx| {
                                this.close_context_menu();
                                cx.stop_propagation();
                                cx.notify();
                            }),
                        )
                        .on_mouse_down(
                            MouseButton::Right,
                            cx.listener(|this, _, _, cx| {
                                this.close_context_menu();
                                cx.stop_propagation();
                                cx.notify();
                            }),
                        )
                })
                .child(card)
                .into_any_element(),
        );
    }

    // Security verification modal (unified for likes and playlists when SoundCloud requests CAPTCHA).
    if let Some(prompt) = app.hub.security_challenge.clone() {
        let is_light = pal.is_light;
        let acc = pal.accent_rgb;
        let modal_rgb = if is_light {
            rc_ui_core::theme::adaptive_tint_rgb(249, acc, 0.05, None)
        } else {
            rc_ui_core::theme::adaptive_tint_rgb(19, acc, 0.06, None)
        };
        let modal_bg = rgba_u8(
            modal_rgb[0],
            modal_rgb[1],
            modal_rgb[2],
            if is_light { 250 } else { 248 },
        );
        let outer_border = if is_light {
            rgba_u8(15, 23, 42, 24)
        } else {
            rgba_u8(255, 255, 255, 24)
        };
        let subtle_fill = if is_light {
            rgba_u8(15, 23, 42, 12)
        } else {
            rgba_u8(255, 255, 255, 12)
        };
        let subtle_fill_hover = if is_light {
            rgba_u8(15, 23, 42, 22)
        } else {
            rgba_u8(255, 255, 255, 22)
        };
        let primary_bg = rgba_u8(acc[0], acc[1], acc[2], if is_light { 230 } else { 220 });
        let primary_hover = rgba_u8(acc[0], acc[1], acc[2], 255);
        let primary_fg = rgba_u8(255, 255, 255, 255);
        let can_save_local = prompt.can_save_locally();
        let is_busy = prompt.busy;
        let open_window_label = if is_busy {
            loc("Waiting for verification…", "Ожидание проверки…")
        } else if cfg!(target_os = "windows") {
            loc("Verify in window", "Пройти проверку в окне")
        } else {
            loc("Open soundcloud.com", "Открыть soundcloud.com")
        };

        let card = div()
            .id("sc_challenge_card")
            .w(px(440.0))
            .max_w_full()
            .p(px(20.0))
            .rounded(px(18.0))
            .bg(modal_bg)
            .border_1()
            .border_color(outer_border)
            .flex()
            .flex_col()
            .gap(px(14.0))
            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                cx.stop_propagation();
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(10.0))
                            .child(
                                div()
                                    .w(px(32.0))
                                    .h(px(32.0))
                                    .rounded(px(10.0))
                                    .bg(rgba_u8(acc[0], acc[1], acc[2], if is_light { 34 } else { 44 }))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(icon_svg("icons/link.svg").size(px(15.0)).text_color(pal.accent)),
                            )
                            .child(
                                div()
                                    .text_size(px(15.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.text_primary)
                                    .child(prompt.title.clone()),
                            ),
                    )
                    .child(
                        icon_btn(
                            "sc_challenge_close",
                            "icons/close.svg",
                            28.0,
                            13.0,
                            pal.text_secondary,
                            subtle_fill,
                            subtle_fill_hover,
                        )
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(|this, _, _, cx| {
                            cx.stop_propagation();
                            this.hub.dismiss_security_challenge();
                            cx.notify();
                        })),
                    ),
            )
            .child(
                div()
                    .text_size(px(13.0))
                    .line_height(px(19.0))
                    .text_color(pal.text_secondary)
                    .child(prompt.message.clone()),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .child(
                        div()
                            .id("sc_challenge_verify_btn")
                            .h(px(38.0))
                            .px(px(14.0))
                            .rounded(px(11.0))
                            .bg(primary_bg)
                            .when(!is_busy, |s| s.cursor_pointer().hover(|st| st.bg(primary_hover)))
                            .when(is_busy, |s| s.opacity(0.65))
                            .flex()
                            .items_center()
                            .justify_center()
                            .gap(px(8.0))
                            .text_size(px(13.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(primary_fg)
                            .child(icon_svg("icons/refresh.svg").size(px(14.0)).text_color(primary_fg))
                            .child(open_window_label)
                            .when(!is_busy, |s| {
                                s.on_click(cx.listener(|this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.hub.start_security_challenge_window();
                                    cx.notify();
                                }))
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .when(can_save_local, |s| {
                                s.child(
                                    div()
                                        .id("sc_challenge_save_local")
                                        .flex_1()
                                        .h(px(34.0))
                                        .px(px(12.0))
                                        .rounded(px(10.0))
                                        .bg(subtle_fill)
                                        .hover(|st| st.bg(subtle_fill_hover))
                                        .cursor_pointer()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .gap(px(6.0))
                                        .text_size(px(12.5))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(pal.text_primary)
                                        .child(icon_svg("icons/library.svg").size(px(13.0)).text_color(pal.text_secondary))
                                        .child(loc("Save locally", "Сохранить локально"))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            cx.stop_propagation();
                                            this.hub.save_challenge_action_locally();
                                            cx.notify();
                                        })),
                                )
                            })
                            .when(cfg!(target_os = "windows"), |s| {
                                s.child(
                                    div()
                                        .id("sc_challenge_open_browser")
                                        .flex_1()
                                        .h(px(34.0))
                                        .px(px(12.0))
                                        .rounded(px(10.0))
                                        .bg(subtle_fill)
                                        .hover(|st| st.bg(subtle_fill_hover))
                                        .cursor_pointer()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .gap(px(6.0))
                                        .text_size(px(12.5))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(pal.text_primary)
                                        .child(icon_svg("icons/link.svg").size(px(13.0)).text_color(pal.text_secondary))
                                        .child(loc("Open in browser", "Открыть в браузере"))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            cx.stop_propagation();
                                            this.hub.open_security_challenge_in_browser();
                                            cx.notify();
                                        })),
                                )
                            })
                            .child(
                                div()
                                    .id("sc_challenge_retry")
                                    .h(px(34.0))
                                    .px(px(12.0))
                                    .rounded(px(10.0))
                                    .bg(subtle_fill)
                                    .hover(|st| st.bg(subtle_fill_hover))
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .gap(px(6.0))
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pal.text_primary)
                                    .child(loc("Retry", "Повторить"))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.hub.retry_security_challenge_action();
                                        cx.notify();
                                    })),
                            ),
                    ),
            );

        layers.push(
            div()
                .id("sc_challenge_backdrop")
                .absolute()
                .inset_0()
                .occlude()
                .bg(rgba_u8(0, 0, 0, if is_light { 90 } else { 150 }))
                .flex()
                .items_center()
                .justify_center()
                .p(px(20.0))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        this.hub.dismiss_security_challenge();
                        cx.stop_propagation();
                        cx.notify();
                    }),
                )
                .child(card)
                .into_any_element(),
        );
    }

    // 10. Neat Liquid Glass Changelog / Update Preview Modal
    if whats_new_anim > 0.01
        && let Some((rel, is_preview)) = whats_new_snapshot
    {
        let eased = ease_out_cubic(whats_new_anim);
        let is_light = pal.is_light;
        let is_ru = rc_ui_core::i18n::is_russian();
        let acc = pal.accent_rgb;
        let modal_rgb = if is_light {
            rc_ui_core::theme::adaptive_tint_rgb(249, acc, 0.05, None)
        } else {
            rc_ui_core::theme::adaptive_tint_rgb(19, acc, 0.06, None)
        };
        let modal_bg = rgba_u8(
            modal_rgb[0],
            modal_rgb[1],
            modal_rgb[2],
            (if is_light { 248.0 } else { 246.0 } * eased).round() as u8,
        );
        let outer_border = if is_light {
            rgba_u8(15, 23, 42, 22)
        } else {
            rgba_u8(255, 255, 255, 22)
        };
        let subtle_fill = if is_light {
            rgba_u8(15, 23, 42, 11)
        } else {
            rgba_u8(255, 255, 255, 11)
        };
        let subtle_fill_hover = if is_light {
            rgba_u8(15, 23, 42, 20)
        } else {
            rgba_u8(255, 255, 255, 20)
        };
        let divider_col = if is_light {
            rgba_u8(15, 23, 42, 18)
        } else {
            rgba_u8(255, 255, 255, 16)
        };
        let backdrop_a = (if is_light { 76.0 } else { 118.0 } * eased) as u8;
        let slide_y = (1.0 - eased) * 12.0;

        let heading = if is_preview {
            format!(
                "{} {}",
                loc("Nimbus update", "Обновление Nimbus"),
                rel.version
            )
        } else {
            format!(
                "{} {}",
                loc("What's new in", "Что нового в"),
                rel.version
            )
        };
        let date_label = chrono::DateTime::<chrono::Utc>::from_timestamp(rel.published_at, 0)
            .filter(|_| rel.published_at > 0)
            .map(|dt| dt.format("%d.%m.%Y").to_string())
            .unwrap_or_default();
        let subtitle_text = rel.localized_title(is_ru).to_string();
        let notes = rel.localized_notes(is_ru).to_vec();
        let download_url = if rel.download_url.trim().is_empty() {
            rc_core::DEFAULT_RELEASES_URL.to_string()
        } else {
            rel.download_url.clone()
        };
        let host_label = download_url
            .strip_prefix("https://")
            .and_then(|s| s.split('/').next())
            .unwrap_or("github.com")
            .to_string();
        let scroll_h = app.smooth_scroll.handle("whats_new_scroll");

        let mut notes_list = div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(9.0))
            .pr(px(4.0))
            .on_scroll(cx.listener(|this, ev: &gpui::ScrollEvent, _, cx| {
                let dy = f32::from(ev.delta.pixel_delta(px(44.0)).y);
                this.smooth_scroll.push_wheel_y("whats_new_scroll", dy, None);
                cx.stop_propagation();
                cx.notify();
            }));

        if notes.is_empty() {
            notes_list = notes_list.child(
                div()
                    .py(px(14.0))
                    .text_xs()
                    .text_color(pal.text_muted)
                    .child(loc(
                        "Bug fixes and performance improvements.",
                        "Улучшения стабильности и производительности.",
                    )),
            );
        } else {
            for item in notes {
                notes_list = notes_list.child(
                    div()
                        .w_full()
                        .flex()
                        .items_start()
                        .gap(px(10.0))
                        .child(
                            div()
                                .mt(px(6.5))
                                .w(px(5.5))
                                .h(px(5.5))
                                .flex_shrink_0()
                                .rounded(px(999.0))
                                .bg(pal.accent),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(px(13.0))
                                .line_height(px(19.0))
                                .text_color(pal.text_primary)
                                .child(item),
                        ),
                );
            }
        }

        let dl_url_primary = download_url.clone();
        let dl_url_secondary = download_url;
        let auto_upd = rc_core::updater::updates_configured();
        let upd_busy = app.hub.auto_update_in_flight;
        let upd_prog = app.hub.auto_update_progress;

        let card = div()
            .id("whats_new_card")
            .w(px(448.0))
            .max_w(px(448.0))
            .rounded(px(18.0))
            .mt(px(slide_y))
            .bg(modal_bg)
            .border_1()
            .border_color(outer_border)
            .shadow(vec![gpui::BoxShadow {
                color: rgba_u8(0, 0, 0, (if is_light { 38.0 } else { 110.0 } * eased) as u8)
                    .into(),
                offset: point(px(0.0), px(18.0)),
                blur_radius: px(44.0),
                spread_radius: px(0.0),
                inset: false,
            }])
            .opacity(eased)
            .flex()
            .flex_col()
            .overflow_hidden()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            // Header
            .child(
                div()
                    .w_full()
                    .px(px(20.0))
                    .pt(px(18.0))
                    .pb(px(14.0))
                    .border_b_1()
                    .border_color(divider_col)
                    .flex()
                    .items_start()
                    .justify_between()
                    .gap(px(12.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(12.0))
                            .min_w_0()
                            .child(
                                div()
                                    .w(px(40.0))
                                    .h(px(40.0))
                                    .flex_shrink_0()
                                    .rounded(px(12.0))
                                    .bg(rgba_u8(acc[0], acc[1], acc[2], if is_light { 30 } else { 38 }))
                                    .border_1()
                                    .border_color(rgba_u8(acc[0], acc[1], acc[2], 70))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(
                                        icon_svg("icons/nimbus.svg")
                                            .w(px(24.0))
                                            .h(px(16.0))
                                            .text_color(pal.accent),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(3.0))
                                    .min_w_0()
                                    .child(
                                        div()
                                            .text_size(px(15.5))
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(pal.text_primary)
                                            .child(heading),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .flex_wrap()
                                            .gap(px(6.0))
                                            .child(
                                                div()
                                                    .px(px(7.0))
                                                    .py(px(1.5))
                                                    .rounded(px(999.0))
                                                    .bg(rgba_u8(acc[0], acc[1], acc[2], 32))
                                                    .text_size(px(11.0))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(crate::views::readable_accent(pal))
                                                    .child(format!("v{}", rel.version)),
                                            )
                                            .children((!date_label.is_empty()).then(|| {
                                                div()
                                                    .text_size(px(11.5))
                                                    .text_color(pal.text_muted)
                                                    .child(date_label)
                                            }))
                                            .children(rel.is_mandatory.then(|| {
                                                div()
                                                    .px(px(7.0))
                                                    .py(px(1.5))
                                                    .rounded(px(999.0))
                                                    .bg(rgba_u8(245, 158, 11, 34))
                                                    .text_size(px(11.0))
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(pal.warn_amber)
                                                    .child(loc("Recommended", "Важное"))
                                            })),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .id("whats_new_close_x")
                            .w(px(28.0))
                            .h(px(28.0))
                            .flex_shrink_0()
                            .rounded(px(999.0))
                            .bg(subtle_fill)
                            .hover(|st| st.bg(subtle_fill_hover))
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .justify_center()
                            .on_click(cx.listener(|this, _, _, cx| {
                                cx.stop_propagation();
                                this.hub.close_whats_new_modal();
                                cx.notify();
                            }))
                            .child(
                                icon_svg("icons/close.svg")
                                    .size(px(13.0))
                                    .text_color(pal.text_secondary),
                            ),
                    ),
            )
            // Body
            .child(
                div()
                    .w_full()
                    .px(px(20.0))
                    .py(px(16.0))
                    .flex()
                    .flex_col()
                    .gap(px(12.0))
                    .children((!subtitle_text.is_empty()).then(|| {
                        div()
                            .text_size(px(13.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(pal.text_primary)
                            .child(subtitle_text)
                    }))
                    .child(
                        div()
                            .id("whats_new_scroll")
                            .track_scroll(&scroll_h)
                            .w_full()
                            .max_h(px(280.0))
                            .overflow_y_scroll()
                            .overflow_x_hidden()
                            .child(notes_list),
                    ),
            )
            // Footer
            .child(
                div()
                    .w_full()
                    .px(px(20.0))
                    .py(px(14.0))
                    .border_t_1()
                    .border_color(divider_col)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(10.0))
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(pal.text_muted)
                            .truncate()
                            .child(if is_preview {
                                format!(
                                    "{} {} · {}",
                                    loc("Now:", "Сейчас:"),
                                    rc_core::CURRENT_VERSION,
                                    host_label
                                )
                            } else {
                                format!("Nimbus v{}", rc_core::CURRENT_VERSION)
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .children(if is_preview {
                                let upd_label = if upd_busy {
                                    if let Some((done, total)) = upd_prog
                                        && total > 0
                                    {
                                        let pct = (done.saturating_mul(100) / total).min(100);
                                        format!("{} {pct}%", loc("Downloading…", "Скачивание…"))
                                    } else {
                                        loc("Checking…", "Проверка…").to_string()
                                    }
                                } else if auto_upd {
                                    loc("Update now", "Обновить").to_string()
                                } else {
                                    loc("Download", "Скачать").to_string()
                                };
                                vec![
                                    div()
                                        .id("whats_new_later")
                                        .h(px(34.0))
                                        .px(px(14.0))
                                        .rounded(px(10.0))
                                        .bg(subtle_fill)
                                        .hover(|st| st.bg(subtle_fill_hover))
                                        .cursor_pointer()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .text_xs()
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(pal.text_secondary)
                                        .child(loc("Later", "Позже"))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            cx.stop_propagation();
                                            this.hub.dismiss_update_banner();
                                            cx.notify();
                                        }))
                                        .into_any_element(),
                                    div()
                                        .id("whats_new_open_manual")
                                        .h(px(34.0))
                                        .px(px(12.0))
                                        .rounded(px(10.0))
                                        .bg(subtle_fill)
                                        .hover(|st| st.bg(subtle_fill_hover))
                                        .cursor_pointer()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .gap(px(5.0))
                                        .text_xs()
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(pal.text_secondary)
                                        .child(loc("Release", "Вручную"))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            cx.stop_propagation();
                                            this.hub.open_release_download(&dl_url_secondary);
                                            cx.notify();
                                        }))
                                        .into_any_element(),
                                    div()
                                        .id("whats_new_download")
                                        .h(px(34.0))
                                        .px(px(15.0))
                                        .rounded(px(10.0))
                                        .bg(act_bg)
                                        .opacity(if upd_busy { 0.72 } else { 1.0 })
                                        .hover(|st| st.opacity(if upd_busy { 0.72 } else { 0.9 }))
                                        .cursor_pointer()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .gap(px(6.0))
                                        .text_xs()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(act_fg)
                                        .child(
                                            icon_svg("icons/download.svg")
                                                .size(px(13.0))
                                                .text_color(act_fg),
                                        )
                                        .child(upd_label)
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            cx.stop_propagation();
                                            if auto_upd {
                                                this.hub.install_signed_update();
                                            } else {
                                                this.hub.open_release_download(&dl_url_primary);
                                            }
                                            cx.notify();
                                        }))
                                        .into_any_element(),
                                ]
                            } else {
                                vec![
                                    div()
                                        .id("whats_new_open_page")
                                        .h(px(34.0))
                                        .px(px(12.0))
                                        .rounded(px(10.0))
                                        .bg(subtle_fill)
                                        .hover(|st| st.bg(subtle_fill_hover))
                                        .cursor_pointer()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .gap(px(5.0))
                                        .text_xs()
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(pal.text_secondary)
                                        .child(
                                            icon_svg("icons/link.svg")
                                                .size(px(12.5))
                                                .text_color(pal.text_secondary),
                                        )
                                        .child(loc("Release", "Релиз"))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            cx.stop_propagation();
                                            this.hub.open_release_download(&dl_url_secondary);
                                            cx.notify();
                                        }))
                                        .into_any_element(),
                                    div()
                                        .id("whats_new_ok")
                                        .h(px(34.0))
                                        .px(px(18.0))
                                        .rounded(px(10.0))
                                        .bg(act_bg)
                                        .hover(|st| st.opacity(0.9))
                                        .cursor_pointer()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .text_xs()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(act_fg)
                                        .child(loc("Got it", "Отлично"))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            cx.stop_propagation();
                                            this.hub.close_whats_new_modal();
                                            cx.notify();
                                        }))
                                        .into_any_element(),
                                ]
                            }),
                    ),
            );

        layers.push(
            div()
                .id("whats_new_backdrop")
                .absolute()
                .inset_0()
                .occlude()
                .bg(rgba_u8(0, 0, 0, backdrop_a))
                .flex()
                .items_center()
                .justify_center()
                .p(px(20.0))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        this.hub.close_whats_new_modal();
                        cx.stop_propagation();
                        cx.notify();
                    }),
                )
                .child(card)
                .into_any_element(),
        );
    }

    layers
}
