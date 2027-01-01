use crate::app::{CachedStatsSummary, NimbusGpuiApp};
use crate::assets::icon_svg;
use crate::quote_card::{QuoteCardRequest, render_quote_card_png};
use crate::theme::{GpuiPalette, rgba_u8};
use crate::views::{artwork_box, hover_key, hover_progress, icon_btn_smooth, set_hover_state};
use chrono::{Datelike, NaiveDate, TimeZone, Timelike};
use gpui::{
    AnyElement, Bounds, ContentMask, Context, Corners, FontWeight, Image, MouseButton, Rgba, div,
    point, prelude::*, px, quad, size,
};
use parking_lot::Mutex;
use rc_audio::PlaybackSnapshot;
use rc_core::Track;
use rc_ui_core::i18n::{is_russian, loc};
use std::cell::Cell;
use std::rc::Rc;
use std::sync::{Arc, OnceLock};
use std::time::Instant;

const SLIDE_COUNT: usize = 16;
const CARD_RADIUS: f32 = 28.0;
const FADE_OUT_SECS: f32 = 0.24;
const FADE_IN_SECS: f32 = 0.44;
const FIRST_TRACK_REWIND_SECS: f32 = 3.2;

// Expressive display + clean body font pairing (both embedded statically!).
const DISPLAY_FONT: &str = "Unbounded";
const BODY_FONT: &str = "Golos Text";

// High-contrast studio poster ink tokens.
const CHALK: [u8; 3] = [250, 249, 245];
const WARM_GOLD: [u8; 3] = [255, 224, 92];
const OBSIDIAN_INK: [u8; 3] = [14, 14, 20];

/// Rich, bold, saturated studio gradient palette per chapter (boxless poster aesthetic).
#[derive(Clone, Copy)]
struct SlideTheme {
    bg_a: [u8; 3],
    bg_b: [u8; 3],
    accent: [u8; 3],
    accent2: [u8; 3],
}

fn slide_theme(slide: usize, album_accent: [u8; 3]) -> SlideTheme {
    match slide {
        // 0: Intro — Royal Indigo × Electric Violet + Gold Accent
        0 => SlideTheme {
            bg_a: [84, 52, 188],
            bg_b: [32, 20, 88],
            accent: WARM_GOLD,
            accent2: [120, 214, 255],
        },
        // 1: First Track — Rich Crimson × Deep Berry
        1 => SlideTheme {
            bg_a: [186, 44, 72],
            bg_b: [78, 16, 42],
            accent: [255, 228, 118],
            accent2: [255, 134, 108],
        },
        // 2: Listening Minutes — Electric Cobalt Ultramarine (rich studio blue!)
        2 => SlideTheme {
            bg_a: [26, 78, 212],
            bg_b: [12, 30, 112],
            accent: WARM_GOLD,
            accent2: [118, 232, 255],
        },
        // 3: Streak — Warm Sunset Orange × Burnt Terracotta
        3 => SlideTheme {
            bg_a: [226, 98, 42],
            bg_b: [124, 38, 28],
            accent: [255, 240, 138],
            accent2: [255, 198, 120],
        },
        // 4: Genre — Deep Magenta Violet × Cerulean
        4 => SlideTheme {
            bg_a: [148, 38, 178],
            bg_b: [56, 18, 104],
            accent: WARM_GOLD,
            accent2: [108, 232, 255],
        },
        // 5: Listening Era — Clean Royal Purple Satin (like YM's iconic era slide!)
        5 => SlideTheme {
            bg_a: [112, 66, 206],
            bg_b: [56, 28, 126],
            accent: WARM_GOLD,
            accent2: [204, 178, 255],
        },
        // 6: Day / Night Rhythm — Deep Midnight Blue × Sunset Apricot
        6 => SlideTheme {
            bg_a: [38, 44, 128],
            bg_b: [126, 46, 68],
            accent: [255, 196, 112],
            accent2: [140, 172, 255],
        },
        // 7: Peak Day — Deep Studio Teal × Cerulean
        7 => SlideTheme {
            bg_a: [18, 128, 156],
            bg_b: [14, 48, 78],
            accent: WARM_GOLD,
            accent2: [132, 244, 224],
        },
        // 8: Replays vs New — Bold Split Coral Red ↔ Deep Emerald Mint
        8 => SlideTheme {
            bg_a: [212, 62, 64],
            bg_b: [18, 148, 118],
            accent: CHALK,
            accent2: WARM_GOLD,
        },
        // 9: Peak Month — Vibrant Ruby Red × Coral
        9 => SlideTheme {
            bg_a: [208, 48, 56],
            bg_b: [110, 22, 46],
            accent: WARM_GOLD,
            accent2: [255, 156, 132],
        },
        // 10: Suspense Hook — Deep Velvet Wine × Gold Halo
        10 => SlideTheme {
            bg_a: [138, 22, 54],
            bg_b: [44, 10, 32],
            accent: WARM_GOLD,
            accent2: [255, 108, 136],
        },
        // 11: Artist #1 — Saturated Album-Color Studio Stage
        11 => SlideTheme {
            bg_a: [
                (28.0 + album_accent[0] as f32 * 0.58).round().clamp(0.0, 220.0) as u8,
                (22.0 + album_accent[1] as f32 * 0.50).round().clamp(0.0, 200.0) as u8,
                (38.0 + album_accent[2] as f32 * 0.58).round().clamp(0.0, 225.0) as u8,
            ],
            bg_b: [
                (16.0 + album_accent[0] as f32 * 0.24).round() as u8,
                (14.0 + album_accent[1] as f32 * 0.20).round() as u8,
                (26.0 + album_accent[2] as f32 * 0.28).round() as u8,
            ],
            accent: WARM_GOLD,
            accent2: CHALK,
        },
        // 12: Top-5 Artists — Bold Vermilion Scarlet Poster (classic high energy!)
        12 => SlideTheme {
            bg_a: [224, 52, 46],
            bg_b: [136, 18, 28],
            accent: WARM_GOLD,
            accent2: CHALK,
        },
        // 13: Track #1 — Saturated Studio Stage (album-tinted deep poster)
        13 => SlideTheme {
            bg_a: [
                (22.0 + album_accent[0] as f32 * 0.54).round().clamp(0.0, 210.0) as u8,
                (20.0 + album_accent[1] as f32 * 0.46).round().clamp(0.0, 195.0) as u8,
                (44.0 + album_accent[2] as f32 * 0.58).round().clamp(0.0, 225.0) as u8,
            ],
            bg_b: [16, 16, 36],
            accent: WARM_GOLD,
            accent2: CHALK,
        },
        // 14: Top-5 Tracks — Rich Electric Ultramarine × Cyan Poster (boxless square covers!)
        14 => SlideTheme {
            bg_a: [32, 74, 198],
            bg_b: [16, 28, 92],
            accent: WARM_GOLD,
            accent2: [122, 232, 255],
        },
        // 15: Year Card Finale — Deep Plum × Warm Indigo Summary Poster
        _ => SlideTheme {
            bg_a: [112, 34, 118],
            bg_b: [28, 22, 76],
            accent: WARM_GOLD,
            accent2: CHALK,
        },
    }
}

/// Ensures album-derived colors stay rich and vivid without blowing out to white.
fn boost_editorial_accent(rgb: [u8; 3]) -> [u8; 3] {
    let mut r = rgb[0] as f32 / 255.0;
    let mut g = rgb[1] as f32 / 255.0;
    let mut b = rgb[2] as f32 / 255.0;
    let lum = 0.2126 * r + 0.7152 * g + 0.0722 * b;
    if lum < 0.48 {
        let lift = ((0.58 - lum) / (1.0 - lum).max(0.05)).clamp(0.18, 0.64);
        r += (1.0 - r) * lift;
        g += (1.0 - g) * lift;
        b += (1.0 - b) * lift;
    }
    [
        (r * 255.0).round().clamp(0.0, 255.0) as u8,
        (g * 255.0).round().clamp(0.0, 255.0) as u8,
        (b * 255.0).round().clamp(0.0, 255.0) as u8,
    ]
}

#[inline]
fn rgb_norm(c: [u8; 3]) -> [f32; 3] {
    [c[0] as f32 / 255.0, c[1] as f32 / 255.0, c[2] as f32 / 255.0]
}

#[inline]
fn rgb(c: [u8; 3]) -> Rgba {
    rgba_u8(c[0], c[1], c[2], 255)
}

#[inline]
fn rgbaa(c: [u8; 3], a: u8) -> Rgba {
    rgba_u8(c[0], c[1], c[2], a)
}

fn ink_on(bg: [u8; 3]) -> Rgba {
    let lum = 0.2126 * bg[0] as f32 + 0.7152 * bg[1] as f32 + 0.0722 * bg[2] as f32;
    if lum > 148.0 {
        rgb(OBSIDIAN_INK)
    } else {
        rgb(CHALK)
    }
}

#[inline]
fn slide_duration(slide: usize) -> f32 {
    match slide {
        0 => 9.0,
        1 => 13.5,
        2 => 10.0,
        3 => 9.6,
        4 => 10.2,
        5 => 10.2,
        6 => 10.6,
        7 => 9.6,
        8 => 9.6,
        9 => 10.2,
        10 => 7.0,
        11 => 10.6,
        12 => 10.8,
        13 => 11.0,
        14 => 10.8,
        _ => 15.0,
    }
}

#[derive(Clone)]
struct SavedMainPlayback {
    queue: Vec<Track>,
    queue_index: usize,
    position_secs: f64,
    volume: f32,
    personal_wave: bool,
}

#[derive(Clone, Copy, Debug)]
enum FadePhase {
    Idle,
    FadeOut {
        target_tid: u64,
        from_start: bool,
        elapsed: f32,
    },
    FadeIn {
        elapsed: f32,
    },
}

struct RecapState {
    in_recap: bool,
    slide: usize,
    slide_t: f32,
    dir: f32,
    auto_advance: bool,
    music_enabled: bool,
    saved_main: Option<SavedMainPlayback>,
    saved_volume: Option<f32>,
    fade: FadePhase,
    pending_pause_toggle: Option<bool>,
    last_music_slide: Option<usize>,
    last_music_track_id: u64,
    artist_focus: usize,
    audio_energy: f32,
    clock_s: f32,
    last_tick: Instant,
    preview_unlocked: bool,
    year_enforced: bool,
}

impl Default for RecapState {
    fn default() -> Self {
        Self {
            in_recap: false,
            slide: 0,
            slide_t: 0.0,
            dir: 1.0,
            auto_advance: true,
            music_enabled: true,
            saved_main: None,
            saved_volume: None,
            fade: FadePhase::Idle,
            pending_pause_toggle: None,
            last_music_slide: None,
            last_music_track_id: 0,
            artist_focus: 0,
            audio_energy: 0.16,
            clock_s: 0.0,
            last_tick: Instant::now(),
            preview_unlocked: false,
            year_enforced: false,
        }
    }
}

static RECAP_UI: OnceLock<Mutex<RecapState>> = OnceLock::new();

fn recap_ui() -> &'static Mutex<RecapState> {
    RECAP_UI.get_or_init(|| Mutex::new(RecapState::default()))
}

pub fn on_leave_recap(app: &mut NimbusGpuiApp) {
    let (saved_main, saved_vol, was_in) = {
        let mut st = recap_ui().lock();
        if !st.in_recap && st.saved_main.is_none() && st.saved_volume.is_none() {
            return;
        }
        st.in_recap = false;
        st.fade = FadePhase::Idle;
        st.pending_pause_toggle = None;
        st.last_music_slide = None;
        st.last_music_track_id = 0;
        (st.saved_main.take(), st.saved_volume.take(), true)
    };
    if !was_in {
        return;
    }
    app.audio.clear_recap_prebuffers();
    crate::shader_bridge::set_nimbus_cover_uv_state(
        crate::shader_bridge::NimbusCoverUvState::default(),
    );
    crate::shader_bridge::set_nimbus_recap_state(
        crate::shader_bridge::NimbusRecapState::default(),
    );
    if let Some(vol) = saved_vol {
        app.audio.set_volume(vol);
    }
    if let Some(main) = saved_main {
        app.audio.set_volume(main.volume);
        if !main.queue.is_empty() && !app.hub.jam_is_guest() {
            let idx = main.queue_index.min(main.queue.len() - 1);
            app.audio
                .restore_paused_queue(main.queue, idx, main.position_secs.max(0.0), main.personal_wave);
        } else {
            app.audio.pause();
        }
    }
}

fn go_to_slide(next: usize) {
    let clamped = next.min(SLIDE_COUNT - 1);
    let mut st = recap_ui().lock();
    if clamped != st.slide {
        st.dir = if clamped > st.slide { 1.0 } else { -1.0 };
        st.slide = clamped;
        st.slide_t = 0.0;
        if st.music_enabled {
            st.auto_advance = true;
            st.pending_pause_toggle = Some(true);
        }
    }
}

pub fn recap_step_cmd(delta: isize) {
    let cur = recap_ui().lock().slide;
    let next = (cur as isize + delta).clamp(0, (SLIDE_COUNT - 1) as isize) as usize;
    go_to_slide(next);
}

pub fn recap_toggle_pause_cmd() {
    let mut st = recap_ui().lock();
    let next_playing = !st.auto_advance;
    st.auto_advance = next_playing;
    st.pending_pause_toggle = Some(next_playing);
}

#[inline]
fn ease_out_cubic(t: f32) -> f32 {
    let inv = 1.0 - t.clamp(0.0, 1.0);
    1.0 - inv * inv * inv
}

#[inline]
fn ease_out_quint(t: f32) -> f32 {
    let inv = 1.0 - t.clamp(0.0, 1.0);
    1.0 - inv * inv * inv * inv * inv
}

#[inline]
fn cosine_ease(t: f32) -> f32 {
    0.5 - 0.5 * (t.clamp(0.0, 1.0) * std::f32::consts::PI).cos()
}

fn is_year_end_season() -> (bool, i32, i64) {
    let today = chrono::Local::now().date_naive();
    let m = today.month();
    let d = today.day();
    let in_season = (m == 12 && d >= 20) || (m == 1 && d <= 15);
    let film_year = if m == 1 && d <= 15 {
        today.year() - 1
    } else {
        today.year()
    };
    let next_open = NaiveDate::from_ymd_opt(today.year(), 12, 20).unwrap_or(today);
    let days_left = (next_open - today).num_days().max(0);
    (in_season, film_year, days_left)
}

fn format_spaced(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, ch) in s.chars().rev().enumerate() {
        if i > 0 && i % 3 == 0 {
            out.push(' ');
        }
        out.push(ch);
    }
    out.chars().rev().collect()
}

fn month_name_full(idx: usize) -> &'static str {
    match idx {
        0 => loc("January", "январь"),
        1 => loc("February", "февраль"),
        2 => loc("March", "март"),
        3 => loc("April", "апрель"),
        4 => loc("May", "май"),
        5 => loc("June", "июнь"),
        6 => loc("July", "июль"),
        7 => loc("August", "август"),
        8 => loc("September", "сентябрь"),
        9 => loc("October", "октябрь"),
        10 => loc("November", "ноябрь"),
        _ => loc("December", "декабрь"),
    }
}

fn weekday_name_gen(idx: usize) -> &'static str {
    match idx {
        0 => loc("Monday", "понедельник"),
        1 => loc("Tuesday", "вторник"),
        2 => loc("Wednesday", "среда"),
        3 => loc("Thursday", "четверг"),
        4 => loc("Friday", "пятница"),
        5 => loc("Saturday", "суббота"),
        _ => loc("Sunday", "воскресенье"),
    }
}

fn format_ru_date_short(ts: i64) -> String {
    let Some(dt) = chrono::Local.timestamp_opt(ts, 0).single() else {
        return String::new();
    };
    let month = match dt.month() {
        1 => loc("Jan", "января"),
        2 => loc("Feb", "февраля"),
        3 => loc("Mar", "марта"),
        4 => loc("Apr", "апреля"),
        5 => loc("May", "мая"),
        6 => loc("Jun", "июня"),
        7 => loc("Jul", "июля"),
        8 => loc("Aug", "августа"),
        9 => loc("Sep", "сентября"),
        10 => loc("Oct", "октября"),
        11 => loc("Nov", "ноября"),
        _ => loc("Dec", "декабря"),
    };
    if is_russian() {
        format!("{} {month}", dt.day())
    } else {
        format!("{month} {}", dt.day())
    }
}

fn format_ru_date_time(ts: i64) -> String {
    let Some(dt) = chrono::Local.timestamp_opt(ts, 0).single() else {
        return String::new();
    };
    format!(
        "{}, {:02}:{:02}",
        format_ru_date_short(ts),
        dt.hour(),
        dt.minute()
    )
}

fn hour_caption(hour: u32) -> &'static str {
    match hour {
        0..=4 => loc(
            "Peak listening while the whole city sleeps",
            "Когда весь город спит, у тебя самый пик",
        ),
        5..=10 => loc(
            "Morning starts with tracks, not coffee",
            "Утро начинается не с кофе, а с треков",
        ),
        11..=16 => loc(
            "Midday momentum without a single pause",
            "Дневной драйв без единой паузы",
        ),
        17..=20 => loc(
            "Sunset is the best time to turn it up",
            "Закат - лучшее время врубить погромче",
        ),
        _ => loc(
            "Evening melts into night right in your headphones",
            "Вечер переходит в ночь прямо в наушниках",
        ),
    }
}

fn runtime_comparison(total_minutes: u64) -> String {
    if total_minutes >= 600 {
        let flights = (total_minutes as f64 / 580.0).round() as u64;
        if flights >= 2 {
            if is_russian() {
                format!("Как {flights} перелёта до Токио")
            } else {
                format!("Like {flights} flights to Tokyo")
            }
        } else {
            loc("Like a direct flight to Tokyo", "Как прямой рейс до Токио").to_string()
        }
    } else if total_minutes >= 120 {
        let movies = (total_minutes / 105).max(1);
        if is_russian() {
            format!("Как {movies} полных фильма подряд без пауз")
        } else {
            format!("Like {movies} full movies back-to-back")
        }
    } else if total_minutes >= 35 {
        loc(
            "A full evening with just your tracks",
            "Целый вечер только под свои треки",
        )
        .to_string()
    } else {
        loc(
            "Just warming up — more ahead!",
            "Только разгон - впереди больше!",
        )
        .to_string()
    }
}

#[derive(Clone, Copy, Debug)]
struct ArtistLoyalty {
    top_percent: u32,
    share_pct: u32,
    minutes: u64,
    tracks_heard: usize,
}

fn compute_artist_loyalty(s: &CachedStatsSummary) -> ArtistLoyalty {
    let Some(top) = s.top_artists_rich.first() else {
        return ArtistLoyalty {
            top_percent: 35,
            share_pct: 0,
            minutes: 0,
            tracks_heard: 0,
        };
    };
    let share = (top.plays as f32 / s.total_plays.max(1) as f32).clamp(0.0, 1.0);
    let share_pct = (share * 100.0).round().clamp(1.0, 100.0) as u32;
    let minutes = (top.secs / 60).max(1);
    let tracks_heard = s.top_artist_track_count.max(1);
    let focus_score = share * 0.62
        + ((top.plays as f32) / 60.0).clamp(0.0, 1.0) * 0.20
        + ((tracks_heard as f32) / 10.0).clamp(0.0, 1.0) * 0.12
        + ((minutes as f32) / 180.0).clamp(0.0, 1.0) * 0.06;
    let top_percent = (46.0 - focus_score * 45.0).round().clamp(1.0, 45.0) as u32;
    ArtistLoyalty {
        top_percent,
        share_pct,
        minutes,
        tracks_heard,
    }
}

fn dominant_era_name(s: &CachedStatsSummary) -> &'static str {
    let best = s
        .era_buckets
        .iter()
        .enumerate()
        .max_by_key(|(_, c)| **c)
        .map(|(i, _)| i)
        .unwrap_or(0);
    match best {
        0 => loc("2020s", "2020-е"),
        1 => loc("2010s", "2010-е"),
        2 => loc("2000s", "2000-е"),
        _ => loc("90s+", "90-е+"),
    }
}

fn slide_featured_track(slide: usize, s: &CachedStatsSummary) -> Option<(u64, String, bool)> {
    let pick_top = |idx: usize| -> Option<(u64, String, bool)> {
        s.top_tracks_rich
            .get(idx)
            .or_else(|| s.top_tracks_rich.first())
            .map(|t| (t.track_id, t.artwork_url.clone().unwrap_or_default(), false))
    };
    let top1_tid = s.top_tracks_rich.first().map(|t| t.track_id).unwrap_or(0);
    let pick_non_spoiler = |pref_idx: usize| -> Option<(u64, String, bool)> {
        s.top_tracks_rich
            .get(pref_idx)
            .filter(|t| t.track_id != top1_tid)
            .or_else(|| s.top_tracks_rich.iter().find(|t| t.track_id != top1_tid))
            .or_else(|| s.top_tracks_rich.first())
            .map(|t| (t.track_id, t.artwork_url.clone().unwrap_or_default(), false))
    };
    match slide {
        0 => pick_non_spoiler(2),
        1 => s
            .first_track
            .as_ref()
            .map(|(tid, _, _, art, _)| (*tid, art.clone().unwrap_or_default(), true))
            .or_else(|| pick_non_spoiler(1)),
        2 => pick_non_spoiler(1),
        3 => pick_non_spoiler(2),
        4 => pick_non_spoiler(3),
        5 => pick_non_spoiler(4),
        6 => s
            .peak_hour_track
            .as_ref()
            .map(|t| (t.track_id, t.artwork_url.clone().unwrap_or_default(), false))
            .or_else(|| pick_non_spoiler(2)),
        7 => pick_non_spoiler(1),
        8 => pick_non_spoiler(3),
        9 => s
            .peak_month_top_track
            .as_ref()
            .map(|t| (t.track_id, t.artwork_url.clone().unwrap_or_default(), false))
            .or_else(|| pick_non_spoiler(2)),
        10 => pick_non_spoiler(2),
        11 => s
            .top_artists_rich
            .first()
            .filter(|a| a.top_track_id > 0)
            .map(|a| (a.top_track_id, a.artwork_url.clone().unwrap_or_default(), false))
            .or_else(|| pick_top(0)),
        12 => {
            let idx = recap_ui().lock().artist_focus;
            s.top_artists_rich
                .get(idx)
                .or_else(|| s.top_artists_rich.first())
                .filter(|a| a.top_track_id > 0)
                .map(|a| (a.top_track_id, a.artwork_url.clone().unwrap_or_default(), false))
                .or_else(|| pick_top(1))
        }
        _ => pick_top(0),
    }
}

fn resolve_local_track(app: &NimbusGpuiApp, track_id: u64) -> Option<Track> {
    if track_id == 0 {
        return None;
    }
    app.hub
        .likes
        .iter()
        .chain(app.hub.history.iter())
        .chain(app.hub.offline.iter().map(|o| &o.track))
        .find(|t| t.id == track_id)
        .cloned()
}

fn recap_offset_secs(tr: &Track, from_start: bool) -> f64 {
    if from_start {
        0.0
    } else {
        (tr.duration_ms() as f64 / 1000.0 * 0.28).min(65.0)
    }
}

pub fn warm_recap_audio(app: &NimbusGpuiApp, s: &CachedStatsSummary, exclude_tid: u64) {
    if s.total_plays == 0 || app.hub.jam_is_guest() {
        return;
    }
    let mut items: Vec<(Track, f64)> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    if exclude_tid != 0 {
        seen.insert(exclude_tid);
    }
    for slide_idx in 0..SLIDE_COUNT {
        if let Some((tid, _, from_start)) = slide_featured_track(slide_idx, s)
            && seen.insert(tid)
            && let Some(tr) = resolve_local_track(app, tid)
        {
            let off = recap_offset_secs(&tr, from_start);
            items.push((tr, off));
        }
    }
    if !items.is_empty() {
        app.audio.prewarm_tracks_at_offsets(items);
    }
}

fn switch_track_now(app: &mut NimbusGpuiApp, track_id: u64, from_start: bool) {
    if track_id == 0 || app.hub.jam_is_guest() {
        return;
    }
    if let Some(tr) = resolve_local_track(app, track_id) {
        let offset = recap_offset_secs(&tr, from_start);
        app.player_play_at_offset(vec![tr], 0, offset);
    } else {
        app.hub.resolve_and_play_track(
            Some(track_id),
            None,
            if from_start { Some(0.0) } else { Some(28.0) },
            true,
        );
    }
}

fn request_crossfade(current_vol: f32, target_tid: u64, from_start: bool) {
    let mut st = recap_ui().lock();
    if st.last_music_track_id == target_tid && !matches!(st.fade, FadePhase::FadeOut { .. }) {
        return;
    }
    if st.saved_volume.is_none() {
        st.saved_volume = Some(current_vol.clamp(0.05, 1.0));
    }
    st.fade = FadePhase::FadeOut {
        target_tid,
        from_start,
        elapsed: 0.0,
    };
}

struct StatusProfile {
    title: &'static str,
    badge: String,
}

fn compute_status(s: &CachedStatsSummary) -> StatusProfile {
    if s.top_artist_share >= 0.30 && !s.top_artists_rich.is_empty() {
        let pct = (s.top_artist_share * 100.0).round() as u32;
        StatusProfile {
            title: loc("Top fan", "Главный фанат"),
            badge: format!("{pct}% {}", loc("of year", "года")),
        }
    } else if s.night_ratio >= 0.38 {
        let pct = (s.night_ratio * 100.0).round() as u32;
        StatusProfile {
            title: loc("Night owl", "Ночной режим"),
            badge: format!("{pct}% {}", loc("at night", "ночью")),
        }
    } else if s.variety_ratio >= 0.72 {
        StatusProfile {
            title: loc("Track explorer", "Искатель треков"),
            badge: format!("{} {}", s.unique_tracks, loc("tracks", "треков")),
        }
    } else if s.streak_days >= 5 {
        StatusProfile {
            title: loc("Non-stop", "Без пауз"),
            badge: format!("{} {}", s.streak_days, loc("day streak", "дн подряд")),
        }
    } else {
        StatusProfile {
            title: loc("On your own wave", "На своей волне"),
            badge: dominant_era_name(s).to_string(),
        }
    }
}

fn build_slide_export_request(
    slide: usize,
    year: i32,
    s: &CachedStatsSummary,
    accent_rgb: [u8; 3],
    _is_light: bool,
) -> QuoteCardRequest {
    let ru = is_russian();
    let recap_y = if ru { format!("Итоги {year}") } else { format!("{year} Recap") };
    let (title, artist, lines) = match slide {
        0 => (
            recap_y.clone(),
            s.user_display_name.clone(),
            vec![
                if ru { format!("{} мин музыки за год", format_spaced(s.total_minutes.max(1))) } else { format!("{} min of music this year", format_spaced(s.total_minutes.max(1))) },
                if ru { format!("Жанр: {} · Музыкальный возраст: {} лет", s.top_genre, s.listening_age) } else { format!("Genre: {} · Listening age: {}", s.top_genre, s.listening_age) },
            ],
        ),
        1 => {
            if let Some((_, ref t, ref a, _, ts)) = s.first_track {
                (t.clone(), a.clone(), vec![loc("First track of the year", "Первый трек года").into(), format_ru_date_time(ts)])
            } else {
                (loc("First track", "Первый трек").into(), recap_y.clone(), vec![loc("Where the year began", "С чего начался год").into()])
            }
        }
        2 => (
            format!("{} {}", format_spaced(s.total_minutes.max(1)), loc("min", "мин")),
            recap_y.clone(),
            vec![
                runtime_comparison(s.total_minutes),
                if ru { format!("{} запусков · {} треков", format_spaced(s.total_plays), s.unique_tracks) } else { format!("{} plays · {} tracks", format_spaced(s.total_plays), s.unique_tracks) },
            ],
        ),
        3 => (
            format!("{} {}", s.streak_days.max(1), loc("days in a row", "дн. подряд")),
            format!("{} · {year}", loc("Habit rhythm", "Ритм привычки")),
            vec![
                if ru { format!("Активных дней за год: {}", s.active_days.max(1)) } else { format!("Active days this year: {}", s.active_days.max(1)) },
                if ru { format!("Самая длинная сессия: {} треков", s.longest_session_tracks) } else { format!("Longest session: {} tracks", s.longest_session_tracks) },
            ],
        ),
        4 => (
            s.top_genre.clone(),
            format!("{} · {year}", loc("Top genre", "Главный жанр")),
            s.top_genres
                .iter()
                .take(3)
                .map(|(g, c)| format!("{g} - {c}×"))
                .collect(),
        ),
        5 => (
            if ru { format!("{} лет", s.listening_age) } else { format!("Age {}", s.listening_age) },
            s.listening_age_label.clone(),
            vec![
                s.listening_age_note.clone(),
                format!("{}: {} · {} {}", loc("Era", "Эпоха"), dominant_era_name(s), loc("peak", "пик"), s.peak_release_year),
            ],
        ),
        6 => (
            format!("{} · {:02}:00", loc("Peak hour", "Пиковый час"), s.peak_hour),
            format!("{} · {year}", loc("Time of day", "Время суток")),
            vec![
                hour_caption(s.peak_hour).to_string(),
                format!("{}: {} · {} {:.0}%", loc("Peak", "Пик"), weekday_name_gen(s.peak_weekday), loc("Night", "Ночь"), s.night_ratio * 100.0),
            ],
        ),
        7 => {
            if let Some((ts, plays, secs)) = s.peak_day {
                (
                    format_ru_date_short(ts),
                    format!("{} · {year}", loc("Loudest day", "Самый громкий день")),
                    vec![
                        if ru { format!("{plays} запусков · {} мин музыки", (secs / 60).max(1)) } else { format!("{plays} plays · {} min of music", (secs / 60).max(1)) },
                        if ru { format!("Сессия без пауз: {} треков", s.longest_session_tracks) } else { format!("Non-stop session: {} tracks", s.longest_session_tracks) },
                    ],
                )
            } else {
                (loc("Loudest day", "Самый громкий день").into(), recap_y.clone(), vec![if ru { format!("Рекорд: {} треков подряд", s.longest_session_tracks) } else { format!("Record: {} tracks in a row", s.longest_session_tracks) }])
            }
        }
        8 => (
            format!("{} {}", format_spaced(s.total_replays), loc("replays", "повторов")),
            format!("{} · {year}", loc("Replays & discovery", "Повторы и открытия")),
            vec![
                if ru { format!("{} новых треков · {:.0}% разнообразия", s.unique_tracks, s.variety_ratio * 100.0) } else { format!("{} new tracks · {:.0}% variety", s.unique_tracks, s.variety_ratio * 100.0) },
                if ru { format!("Среднее прослушивание: {} с", s.avg_listen_secs) } else { format!("Average listen: {} s", s.avg_listen_secs) },
            ],
        ),
        9 => (
            month_name_full(s.peak_month).to_string(),
            format!("{} · {year}", loc("Top month", "Главный месяц")),
            vec![
                if ru { format!("{} запусков за месяц", s.month_counts[s.peak_month]) } else { format!("{} plays that month", s.month_counts[s.peak_month]) },
                s.peak_month_top_track.as_ref().map(|t| format!("{}: {}", loc("Top track", "Главный трек"), t.title)).unwrap_or_default(),
            ],
        ),
        10 | 11 => {
            if let Some(a) = s.top_artists_rich.first() {
                let loy = compute_artist_loyalty(s);
                (
                    a.artist.clone(),
                    format!("{} · {year}", loc("Artist of the year", "Артист года")),
                    vec![
                        if ru { format!("Топ {}% слушателей", loy.top_percent) } else { format!("Top {}% of listeners", loy.top_percent) },
                        format!("{}× · {} {} · {} {}", format_spaced(a.plays), loy.minutes, loc("min", "мин"), loy.tracks_heard, loc("tracks", "треков")),
                    ],
                )
            } else {
                (loc("Artist of the year", "Артист года").into(), recap_y.clone(), vec![loc("Voice of the year", "Главный голос года").into()])
            }
        }
        12 => (
            format!("{} · {year}", loc("Top 5 artists", "Пятёрка артистов")),
            s.user_display_name.clone(),
            s.top_artists_rich
                .iter()
                .take(5)
                .enumerate()
                .map(|(i, a)| format!("{}. {} - {}×", i + 1, a.artist, a.plays))
                .collect(),
        ),
        13 => {
            if let Some(t) = s.top_tracks_rich.first() {
                (
                    t.title.clone(),
                    t.artist.clone(),
                    vec![format!("{} · {year}", loc("Track of the year", "Трек года")), format!("{}× · {} {}", t.plays, (t.secs / 60).max(1), loc("min", "мин"))],
                )
            } else {
                (loc("Track of the year", "Трек года").into(), recap_y.clone(), vec![loc("Soundtrack of the year", "Саундтрек года").into()])
            }
        }
        14 => (
            format!("{} · {year}", loc("Top 5 tracks", "Топ-5 треков")),
            s.user_display_name.clone(),
            s.top_tracks_rich
                .iter()
                .take(5)
                .enumerate()
                .map(|(i, t)| format!("{}. {} - {} ({}×)", i + 1, t.title, t.artist, t.plays))
                .collect(),
        ),
        _ => {
            let st = compute_status(s);
            let mut lns = vec![
                if ru { format!("{} · {} лет", st.title, s.listening_age) } else { format!("{} · Age {}", st.title, s.listening_age) },
                format!("{}: {} · {}: {}", loc("Genre", "Жанр"), s.top_genre, loc("Era", "Эпоха"), dominant_era_name(s)),
            ];
            if let Some(a) = s.top_artists_rich.first() {
                lns.push(format!("{}: {}", loc("Artist of the year", "Артист года"), a.artist));
            }
            if let Some(t) = s.top_tracks_rich.first() {
                lns.push(format!("{}: {}", loc("Track of the year", "Трек года"), t.title));
            }
            (format!("{} {year}", loc("Year card", "Карта года")), s.user_display_name.clone(), lns)
        }
    };
    QuoteCardRequest {
        title,
        artist,
        lines,
        accent_rgb,
        is_light: false,
        cover_rgba: None,
        cover_bytes: None,
    }
}

/// Razor-sharp SDF-clipped cover/avatar rendered 1:1 (ZERO beat-shaking, ZERO zoom jitter!).
fn render_clipped_uv_cover(
    image: Option<&Arc<Image>>,
    radius_px: f32,
    size_w: f32,
    size_h: f32,
    _clock_s: f32,
    _energy: f32,
    _animate: bool,
) -> AnyElement {
    let Some(img_arc) = image else {
        return div()
            .w(px(size_w))
            .h(px(size_h))
            .rounded(px(radius_px))
            .bg(rgba_u8(255, 255, 255, 32))
            .flex()
            .items_center()
            .justify_center()
            .child(
                icon_svg("icons/nimbus.svg")
                    .w(px(44.0))
                    .h(px(30.0))
                    .text_color(rgba_u8(255, 255, 255, 190)),
            )
            .into_any_element();
    };
    let corners = Corners::all(px(radius_px));
    let img_src = Arc::clone(img_arc);
    div()
        .w(px(size_w))
        .h(px(size_h))
        .rounded(px(radius_px))
        .overflow_hidden()
        .child(
            gpui::canvas(
                |_, _, _| (),
                move |bounds, (), window, cx| {
                    // Disable dynamic UV zoom/shake so artwork stays rock-solid & crisp!
                    crate::shader_bridge::set_nimbus_cover_uv_state(
                        crate::shader_bridge::NimbusCoverUvState::default(),
                    );
                    if let Some(r_img) = Arc::clone(&img_src).use_render_image(window, cx) {
                        window.with_content_mask(Some(ContentMask { bounds }), |window| {
                            let _ = window.paint_image(
                                bounds,
                                bounds,
                                corners,
                                r_img,
                                0,
                                false,
                            );
                        });
                    }
                },
            )
            .size_full(),
        )
        .into_any_element()
}

fn fill_circle(win: &mut gpui::Window, cx: f32, cy: f32, r: f32, col: Rgba) {
    win.paint_quad(quad(
        Bounds::new(point(px(cx - r), px(cy - r)), size(px(r * 2.0), px(r * 2.0))),
        Corners::all(px(r)),
        col,
        0.0,
        rgba_u8(0, 0, 0, 0),
        Default::default(),
    ));
}

/// Sculpted glossy studio-gradient D3D11 HLSL backdrop (exact SDF rounded-corner clip!).
#[allow(clippy::too_many_arguments)]
fn render_recap_shader_backdrop(
    slide: usize,
    clock_s: f32,
    energy: f32,
    slide_t: f32,
    param_a: f32,
    dir: f32,
    is_playing: bool,
    th: SlideTheme,
    shader_enabled: bool,
) -> AnyElement {
    crate::shader_bridge::set_nimbus_recap_state(crate::shader_bridge::NimbusRecapState {
        enabled: shader_enabled,
        bg_a: rgb_norm(th.bg_a),
        bg_b: rgb_norm(th.bg_b),
        slide_idx: slide as f32,
        accent: rgb_norm(th.accent),
        accent2: rgb_norm(th.accent2),
        time_secs: clock_s,
        energy,
        slide_t,
        param_a,
        is_playing: if is_playing { 1.0 } else { 0.0 },
        dir,
    });

    if shader_enabled {
        div()
            .absolute()
            .inset_0()
            .rounded(px(CARD_RADIUS))
            .bg(rgba_u8(2, 252, 250, 1))
            .into_any_element()
    } else {
        div()
            .absolute()
            .inset_0()
            .rounded(px(CARD_RADIUS))
            .bg(rgb(th.bg_a))
            .into_any_element()
    }
}

/// Clean boxless 24-hour wave with subtle translucent fill and glowing peak marker.
fn render_24h_area_wave(
    hour_counts: [u64; 24],
    peak_hour: u32,
    reveal_t: f32,
    accent: [u8; 3],
) -> AnyElement {
    let max_h = hour_counts.iter().copied().max().unwrap_or(1).max(1) as f32;
    div()
        .w_full()
        .h(px(124.0))
        .flex_shrink_0()
        .child(
            gpui::canvas(
                |_, _, _| (),
                move |bounds, (), win, _| {
                    let ox = f32::from(bounds.origin.x);
                    let oy = f32::from(bounds.origin.y);
                    let w = f32::from(bounds.size.width).max(1.0);
                    let h = f32::from(bounds.size.height).max(1.0);
                    let base_y = oy + h - 10.0;
                    let max_amp = h - 22.0;
                    let grow = ease_out_cubic((reveal_t / 0.72).clamp(0.0, 1.0));

                    let mut pts = Vec::with_capacity(24);
                    for (i, &hc) in hour_counts.iter().enumerate().take(24) {
                        let x = ox + (i as f32 / 23.0) * w;
                        let frac = (hc as f32 / max_h).clamp(0.05, 1.0) * grow;
                        pts.push(point(px(x), px(base_y - max_amp * frac)));
                    }

                    let mut area = gpui::PathBuilder::fill();
                    area.move_to(point(px(ox), px(base_y)));
                    for p in &pts {
                        area.line_to(*p);
                    }
                    area.line_to(point(px(ox + w), px(base_y)));
                    area.close();
                    if let Ok(path) = area.build() {
                        win.paint_path(path, rgba_u8(255, 255, 255, 42));
                    }

                    let mut line = gpui::PathBuilder::stroke(px(3.0));
                    for (i, p) in pts.iter().enumerate() {
                        if i == 0 {
                            line.move_to(*p);
                        } else {
                            line.line_to(*p);
                        }
                    }
                    if let Ok(path) = line.build() {
                        win.paint_path(path, rgb(accent));
                    }

                    let pk = pts[peak_hour.min(23) as usize];
                    fill_circle(win, f32::from(pk.x), f32::from(pk.y), 9.0, rgbaa(accent, 96));
                    fill_circle(win, f32::from(pk.x), f32::from(pk.y), 4.5, rgb(CHALK));
                },
            )
            .size_full(),
        )
        .into_any_element()
}

fn render_arc_ring(frac: f32, size_px: f32, stroke_w: f32, accent: [u8; 3]) -> AnyElement {
    div()
        .w(px(size_px))
        .h(px(size_px))
        .flex_shrink_0()
        .child(
            gpui::canvas(
                |_, _, _| (),
                move |bounds, (), win, _| {
                    let cx = f32::from(bounds.origin.x) + f32::from(bounds.size.width) * 0.5;
                    let cy = f32::from(bounds.origin.y) + f32::from(bounds.size.height) * 0.5;
                    let r = (f32::from(bounds.size.width).min(f32::from(bounds.size.height)) * 0.5
                        - stroke_w)
                        .max(4.0);
                    let mut bg = gpui::PathBuilder::stroke(px(stroke_w));
                    for i in 0..=52 {
                        let a = (i as f32 / 52.0) * std::f32::consts::TAU;
                        let p = point(px(cx + a.cos() * r), px(cy + a.sin() * r));
                        if i == 0 {
                            bg.move_to(p);
                        } else {
                            bg.line_to(p);
                        }
                    }
                    bg.close();
                    if let Ok(path) = bg.build() {
                        win.paint_path(path, rgba_u8(255, 255, 255, 62));
                    }
                    let span = frac.clamp(0.06, 1.0) * std::f32::consts::TAU;
                    let mut fg = gpui::PathBuilder::stroke(px(stroke_w));
                    for i in 0..=48 {
                        let a = -std::f32::consts::FRAC_PI_2 + span * (i as f32 / 48.0);
                        let p = point(px(cx + a.cos() * r), px(cy + a.sin() * r));
                        if i == 0 {
                            fg.move_to(p);
                        } else {
                            fg.line_to(p);
                        }
                    }
                    if let Ok(path) = fg.build() {
                        win.paint_path(path, rgb(accent));
                    }
                },
            )
            .size_full(),
        )
        .into_any_element()
}

/// Crisp floating circular avatar/cover strip (inspired by YM's effortless 3-circle storytelling).
fn render_avatar_trio(
    urls: Vec<String>,
    size_px: f32,
    app: &mut NimbusGpuiApp,
    pal: &GpuiPalette,
) -> AnyElement {
    let mut row = div().flex().items_center().justify_center().gap(px(14.0));
    for url in urls.into_iter().take(3) {
        let img_arc = app.images.get_or_load(&url);
        row = row.child(
            div()
                .rounded(px(size_px * 0.5))
                .border_2()
                .border_color(rgba_u8(255, 255, 255, 110))
                .shadow(vec![gpui::BoxShadow {
                    color: rgba_u8(0, 0, 0, 96).into(),
                    offset: point(px(0.0), px(12.0)),
                    blur_radius: px(28.0),
                    spread_radius: px(-2.0),
                    inset: false,
                }])
                .child(artwork_box(img_arc, size_px, size_px * 0.5, pal)),
        );
    }
    row.into_any_element()
}

/// Bold high-contrast display CTA pill (`Погнали` / `Далее` / `Открыть`).
fn next_cta_pill(
    id: &'static str,
    label: &'static str,
    bg_rgb: [u8; 3],
    target_slide: usize,
    cx: &mut Context<NimbusGpuiApp>,
) -> AnyElement {
    let fg = ink_on(bg_rgb);
    div()
        .id(id)
        .h(px(44.0))
        .px(px(26.0))
        .rounded(px(999.0))
        .bg(rgb(bg_rgb))
        .shadow(vec![gpui::BoxShadow {
            color: rgba_u8(0, 0, 0, 84).into(),
            offset: point(px(0.0), px(10.0)),
            blur_radius: px(24.0),
            spread_radius: px(0.0),
            inset: false,
        }])
        .cursor_pointer()
        .hover(|s| s.opacity(0.92))
        .active(|s| s.opacity(0.76))
        .flex()
        .items_center()
        .gap(px(8.0))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(cx.listener(move |_, _, _, cx| {
            go_to_slide(target_slide);
            cx.notify();
        }))
        .child(
            div()
                .font_family(DISPLAY_FONT)
                .text_xs()
                .font_weight(FontWeight::BOLD)
                .text_color(fg)
                .child(label),
        )
        .child(icon_svg("icons/forward.svg").size(px(13.0)).text_color(fg))
        .into_any_element()
}

pub fn render_stats(
    app: &mut NimbusGpuiApp,
    snap: &PlaybackSnapshot,
    pal: &GpuiPalette,
    cx: &mut Context<NimbusGpuiApp>,
) -> AnyElement {
    let (in_season, film_year, days_left) = is_year_end_season();

    let need_year_reload = {
        let mut st = recap_ui().lock();
        if !st.year_enforced || app.stats_period != 4 {
            st.year_enforced = true;
            true
        } else {
            false
        }
    };
    if need_year_reload {
        app.stats_period = 4;
        app.ensure_stats_loaded(true);
    } else {
        app.ensure_stats_loaded(false);
    }

    {
        let mut st = recap_ui().lock();
        if !st.in_recap {
            st.in_recap = true;
            st.auto_advance = true;
            st.pending_pause_toggle = None;
            st.slide_t = 0.0;
            st.last_tick = Instant::now();
            st.last_music_slide = None;
            st.last_music_track_id = 0;
            st.fade = FadePhase::Idle;
            st.saved_volume = Some(snap.volume.clamp(0.05, 1.0));
            if st.saved_main.is_none() {
                st.saved_main = Some(SavedMainPlayback {
                    queue: (*snap.queue).clone(),
                    queue_index: snap.queue_index,
                    position_secs: snap.position_secs,
                    volume: snap.volume.clamp(0.05, 1.0),
                    personal_wave: snap.personal_wave,
                });
            }
        }
    }

    let summary = app.stats_data.lock().clone().unwrap_or_default();
    let anim_on = app.hub.prefs.animations_enabled && !app.hub.prefs.performance_profile.is_lite();
    let shader_enabled =
        !pal.is_legacy && !app.safe_mode && !app.hub.prefs.performance_profile.is_lite();
    let stage_w = app.viewport_size[0].max(360.0);
    let stage_h = app.viewport_size[1].max(620.0);
    let pad_x = if stage_w < 860.0 { 16.0 } else { 28.0 };

    let (
        slide,
        slide_t,
        dir,
        auto_advance,
        music_enabled,
        energy,
        clock_s,
        preview_unlocked,
        _artist_focus,
        want_music_slide,
        is_first_track,
        fade_action,
        pause_cmd,
    ) = {
        let mut st = recap_ui().lock();
        let now = Instant::now();
        let dt = now.duration_since(st.last_tick).as_secs_f32().clamp(0.001, 0.05);
        st.last_tick = now;

        let active_film = (in_season || st.preview_unlocked) && summary.total_plays > 0;
        let is_playing_audio = snap.state.is_active();
        if active_film {
            st.clock_s = (st.clock_s + dt).rem_euclid(std::f32::consts::TAU * 200.0);
            let raw_e = if is_playing_audio && !snap.spectrum.is_empty() {
                let sum: f32 = snap.spectrum.iter().take(16).sum();
                (sum / 16.0 * 1.9).clamp(0.14, 1.0)
            } else {
                0.10
            };
            let k = 1.0 - (-dt * if raw_e > st.audio_energy { 12.0 } else { 4.5 }).exp();
            st.audio_energy += (raw_e - st.audio_energy) * k;

            let dur = slide_duration(st.slide);
            if st.auto_advance {
                st.slide_t += dt;
                if st.slide_t >= dur {
                    st.slide_t = 0.0;
                    st.dir = 1.0;
                    if st.slide + 1 < SLIDE_COUNT {
                        st.slide += 1;
                    }
                }
            } else {
                let min_cap = if st.slide == 1 { 4.2 } else { 3.5 };
                st.slide_t = (st.slide_t + dt).min(min_cap);
            }
        } else {
            st.clock_s = (st.clock_s + dt).rem_euclid(std::f32::consts::TAU * 200.0);
        }

        type FadeCmd = (Option<f32>, Option<(u64, bool)>);
        let mut fade_cmd: Option<FadeCmd> = None;
        match st.fade {
            FadePhase::Idle => {}
            FadePhase::FadeOut {
                target_tid,
                from_start,
                elapsed,
            } => {
                let next_e = elapsed + dt;
                let base_vol = st.saved_volume.unwrap_or(snap.volume.clamp(0.05, 1.0));
                if next_e >= FADE_OUT_SECS {
                    st.fade = FadePhase::FadeIn { elapsed: 0.0 };
                    st.last_music_track_id = target_tid;
                    fade_cmd = Some((Some(0.0), Some((target_tid, from_start))));
                } else {
                    let frac = cosine_ease(next_e / FADE_OUT_SECS);
                    st.fade = FadePhase::FadeOut {
                        target_tid,
                        from_start,
                        elapsed: next_e,
                    };
                    fade_cmd = Some((Some(base_vol * (1.0 - frac)), None));
                }
            }
            FadePhase::FadeIn { elapsed } => {
                let next_e = elapsed + dt;
                let base_vol = st.saved_volume.unwrap_or(snap.volume.clamp(0.05, 1.0));
                if next_e >= FADE_IN_SECS {
                    st.fade = FadePhase::Idle;
                    fade_cmd = Some((Some(base_vol), None));
                } else {
                    let frac = ease_out_cubic(next_e / FADE_IN_SECS);
                    st.fade = FadePhase::FadeIn { elapsed: next_e };
                    fade_cmd = Some((Some(base_vol * frac), None));
                }
            }
        }

        let first = st.last_music_track_id == 0;
        let trigger_music = active_film && st.music_enabled && st.last_music_slide != Some(st.slide);
        let p_cmd = st.pending_pause_toggle.take();
        (
            st.slide,
            st.slide_t,
            st.dir,
            st.auto_advance,
            st.music_enabled,
            st.audio_energy,
            st.clock_s,
            st.preview_unlocked,
            st.artist_focus,
            trigger_music.then_some(st.slide),
            first,
            fade_cmd,
            p_cmd,
        )
    };

    if let Some(should_play) = pause_cmd
        && !app.hub.jam_is_guest()
    {
        if should_play && !snap.state.is_active() {
            app.player_toggle_play_pause();
        } else if !should_play {
            app.audio.pause();
        }
    }

    if let Some((vol_opt, switch_opt)) = fade_action {
        if let Some(v) = vol_opt {
            app.audio.set_volume(v);
        }
        if let Some((tid, from_start)) = switch_opt {
            switch_track_now(app, tid, from_start);
        }
    }

    if let Some(m_slide) = want_music_slide
        && let Some((tid, _, from_start)) = slide_featured_track(m_slide, &summary)
    {
        let mut st = recap_ui().lock();
        st.last_music_slide = Some(m_slide);
        if is_first_track {
            let base_vol = st.saved_volume.unwrap_or(snap.volume.clamp(0.05, 1.0));
            st.last_music_track_id = tid;
            st.fade = FadePhase::Idle;
            st.auto_advance = true;
            drop(st);
            app.audio.set_volume(base_vol);
            switch_track_now(app, tid, from_start);
            warm_recap_audio(app, &summary, tid);
        } else {
            drop(st);
            if snap.current_track.as_ref().map(|t| t.id) != Some(tid) {
                request_crossfade(snap.volume, tid, from_start);
            }
            warm_recap_audio(app, &summary, tid);
        }
    }

    // Always keep cover UV shader disabled on recap so album artwork NEVER shakes!
    crate::shader_bridge::set_nimbus_cover_uv_state(
        crate::shader_bridge::NimbusCoverUvState::default(),
    );

    let chalk = rgb(CHALK);
    let soft_white = rgba_u8(255, 255, 255, 212);
    let glass_chip = rgba_u8(255, 255, 255, 34);
    let glass_chip_hi = rgba_u8(255, 255, 255, 58);
    let rim = rgba_u8(255, 255, 255, 64);
    let card_shadow = vec![
        gpui::BoxShadow {
            color: rgba_u8(0, 0, 0, 140).into(),
            offset: point(px(0.0), px(28.0)),
            blur_radius: px(72.0),
            spread_radius: px(-4.0),
            inset: false,
        },
        gpui::BoxShadow {
            color: rgba_u8(255, 255, 255, 52).into(),
            offset: point(px(0.0), px(1.0)),
            blur_radius: px(0.0),
            spread_radius: px(0.0),
            inset: true,
        },
    ];

    if !in_season && !preview_unlocked {
        let th0 = slide_theme(0, pal.accent_rgb);
        return div()
            .size_full()
            .min_w_0()
            .px(px(pad_x))
            .pt(px(76.0))
            .pb(px(36.0))
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .relative()
                    .w(px(412.0))
                    .max_w_full()
                    .h(px(560.0))
                    .rounded(px(CARD_RADIUS))
                    .overflow_hidden()
                    .border_1()
                    .border_color(rim)
                    .shadow(card_shadow)
                    .child(render_recap_shader_backdrop(
                        0, clock_s, 0.14, 1.0, 0.0, 1.0, false, th0, shader_enabled,
                    ))
                    .child(
                        div()
                            .relative()
                            .size_full()
                            .p(px(34.0))
                            .flex()
                            .flex_col()
                            .items_center()
                            .justify_center()
                            .gap(px(18.0))
                            .child(icon_svg("icons/nimbus.svg").w(px(40.0)).h(px(28.0)).text_color(rgb(th0.accent)))
                            .child(div().font_family(DISPLAY_FONT).text_size(px(58.0)).font_weight(FontWeight::BLACK).line_height(px(54.0)).text_color(rgb(th0.accent)).child(film_year.to_string()))
                            .child(div().font_family(BODY_FONT).text_sm().text_center().text_color(soft_white).child(if is_russian() { format!("Итоги откроются 20 декабря · осталось {days_left} дн.") } else { format!("Recap unlocks Dec 20 · {days_left} days left") }))
                            .child(
                                div()
                                    .id("rc_open_preview")
                                    .h(px(44.0)).px(px(26.0)).rounded(px(999.0)).bg(rgb(th0.accent))
                                    .cursor_pointer().hover(|s| s.opacity(0.92)).active(|s| s.opacity(0.76))
                                    .flex().items_center().justify_center()
                                    .font_family(DISPLAY_FONT).text_xs().font_weight(FontWeight::BOLD)
                                    .text_color(ink_on(th0.accent))
                                    .on_click(cx.listener(|_, _, _, cx| {
                                        let mut st = recap_ui().lock();
                                        st.preview_unlocked = true;
                                        st.slide = 0;
                                        st.slide_t = 0.0;
                                        st.auto_advance = true;
                                        st.last_music_slide = None;
                                        st.last_music_track_id = 0;
                                        cx.notify();
                                    }))
                                    .child(loc("Open preview", "Открыть превью")),
                            ),
                    ),
            )
            .into_any_element();
    }

    if summary.total_plays == 0 {
        let th0 = slide_theme(0, pal.accent_rgb);
        return div()
            .size_full().min_w_0().px(px(pad_x)).pt(px(76.0)).pb(px(36.0))
            .flex().items_center().justify_center()
            .child(
                div()
                    .relative().w(px(412.0)).h(px(460.0)).rounded(px(CARD_RADIUS))
                    .overflow_hidden().border_1().border_color(rim).shadow(card_shadow)
                    .child(render_recap_shader_backdrop(
                        0, clock_s, 0.14, 1.0, 0.0, 1.0, false, th0, shader_enabled,
                    ))
                    .child(
                        div().relative().size_full().p(px(32.0)).flex().flex_col().items_center().justify_center().gap(px(14.0))
                            .child(icon_svg("icons/nimbus.svg").w(px(44.0)).h(px(30.0)).text_color(chalk))
                            .child(div().font_family(DISPLAY_FONT).text_xl().font_weight(FontWeight::BOLD).text_center().text_color(chalk).child(if is_russian() { format!("Пока тихо за {film_year}") } else { format!("Quiet so far in {film_year}") }))
                            .child(div().font_family(BODY_FONT).text_sm().text_center().text_color(soft_white).child(loc("Play a few tracks and your story will come together.", "Послушай несколько треков - и история соберётся сама."))),
                    ),
            )
            .into_any_element();
    }

    let featured = slide_featured_track(slide, &summary);
    let raw_cover_acc = featured
        .as_ref()
        .and_then(|(_, u, _)| app.images.accent_for_url(u))
        .map(|c| [c[0], c[1], c[2]])
        .unwrap_or([120, 92, 224]);
    let boosted_acc = boost_editorial_accent(raw_cover_acc);
    let th = slide_theme(slide, boosted_acc);

    let shader_param_a = match slide {
        1 => (slide_t / FIRST_TRACK_REWIND_SECS).clamp(0.0, 1.0),
        8 => {
            let rep = summary.total_replays;
            let uniq = summary.unique_tracks as u64;
            (rep as f32 / (rep + uniq).max(1) as f32).clamp(0.15, 0.85)
        }
        _ => 0.5,
    };

    let card_h = (stage_h - 138.0).clamp(548.0, 758.0);
    let card_w = (card_h * 0.62).clamp(362.0, (stage_w - 150.0).clamp(326.0, 468.0));
    let enter_t = ease_out_quint((slide_t / 0.34).clamp(0.0, 1.0));
    let ui_is_playing = auto_advance && (!music_enabled || snap.state.is_active());

    let slide_label = match slide {
        0 => loc("Recap", "Итоги"),
        1 => loc("First track", "Первый трек"),
        2 => loc("Time", "Время"),
        3 => loc("Streak", "Серия"),
        4 => loc("Genre", "Жанр"),
        5 => loc("Era", "Эпоха"),
        6 => loc("Daily rhythm", "Ритм суток"),
        7 => loc("Peak day", "Пик дня"),
        8 => loc("Balance", "Баланс"),
        9 => loc("Top month", "Главный месяц"),
        10 => loc("Teaser", "Интрига"),
        11 => loc("Artist of the year", "Артист года"),
        12 => loc("Top 5 artists", "Топ-5 артистов"),
        13 => loc("Track of the year", "Трек года"),
        14 => loc("Top 5 tracks", "Топ-5 треков"),
        _ => loc("Year card", "Карта года"),
    };

    let mut progress_strip = div().w_full().flex().gap(px(4.0));
    for i in 0..SLIDE_COUNT {
        let fill = if i < slide {
            1.0
        } else if i == slide {
            (slide_t / slide_duration(slide)).clamp(0.0, 1.0)
        } else {
            0.0
        };
        progress_strip = progress_strip.child(
            div()
                .id(("rc_seg", i))
                .flex_1().h(px(3.0)).rounded(px(2.0)).bg(rgba_u8(255, 255, 255, 68))
                .cursor_pointer().active(|s| s.opacity(0.60)).overflow_hidden()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |_, _, _, cx| {
                    go_to_slide(i);
                    cx.notify();
                }))
                .child(div().h_full().w(gpui::relative(fill)).rounded(px(2.0)).bg(if i == slide { rgb(th.accent) } else { chalk })),
        );
    }

    let export_summary = summary.clone();
    let top_chrome = div()
        .w_full().flex().flex_col().gap(px(12.0))
        .child(progress_strip)
        .child(
            div().w_full().flex().items_center().justify_between().gap(px(8.0))
                .child(
                    div().flex().items_center().gap(px(8.0))
                        .child(icon_svg("icons/nimbus.svg").w(px(20.0)).h(px(14.0)).text_color(rgb(th.accent)))
                        .child(div().font_family(DISPLAY_FONT).text_size(px(11.0)).font_weight(FontWeight::BOLD).text_color(rgb(th.accent)).child(format!("{film_year}")))
                        .child(div().font_family(BODY_FONT).text_xs().font_weight(FontWeight::MEDIUM).text_color(soft_white).child(slide_label)),
                )
                .child(
                    div().flex().items_center().gap(px(4.0))
                        .child(
                            icon_btn_smooth("rc_save_any", "rc_save_any", "icons/download.svg", 28.0, 13.0, chalk, chalk, glass_chip, glass_chip_hi, 0.08, anim_on, cx)
                                .border_1().border_color(rim)
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(path) = rfd::FileDialog::new()
                                        .set_file_name(format!("nimbus_{film_year}_slide_{}.png", slide + 1))
                                        .add_filter("PNG Image", &["png"])
                                        .save_file()
                                    {
                                        let req = build_slide_export_request(slide, film_year, &export_summary, th.bg_a, false);
                                        this.hub.rt.spawn_blocking(move || {
                                            if let Ok(png) = render_quote_card_png(&req) {
                                                let _ = std::fs::write(&path, png);
                                            }
                                        });
                                        this.hub.push_toast_with_kind(rc_ui_core::hub::ToastKind::Save, loc("Slide saved as PNG", "Слайд сохранён в PNG"));
                                    }
                                    cx.notify();
                                })),
                        )
                        .child(
                            icon_btn_smooth(
                                "rc_sound_toggle", "rc_sound_toggle",
                                if music_enabled { "icons/volume.svg" } else { "icons/mute.svg" },
                                28.0, 13.0, if music_enabled { chalk } else { rgba_u8(255, 255, 255, 130) },
                                chalk, glass_chip, glass_chip_hi, 0.08, anim_on, cx,
                            )
                            .border_1().border_color(rim)
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(|this, _, _, cx| {
                                let enabled = {
                                    let mut st = recap_ui().lock();
                                    st.music_enabled = !st.music_enabled;
                                    if st.music_enabled {
                                        st.last_music_slide = None;
                                        st.auto_advance = true;
                                    }
                                    st.music_enabled
                                };
                                if !enabled { this.audio.pause(); }
                                cx.notify();
                            })),
                        )
                        .child(
                            icon_btn_smooth("rc_replay", "rc_replay", "icons/refresh.svg", 28.0, 12.0, chalk, chalk, glass_chip, glass_chip_hi, 0.08, anim_on, cx)
                                .border_1().border_color(rim)
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_click(cx.listener(|_, _, _, cx| {
                                    let mut st = recap_ui().lock();
                                    st.slide = 0;
                                    st.slide_t = 0.0;
                                    st.dir = -1.0;
                                    st.auto_advance = true;
                                    st.pending_pause_toggle = Some(true);
                                    st.last_music_slide = None;
                                    cx.notify();
                                })),
                        )
                        .child(
                            icon_btn_smooth(
                                "rc_play_pause", "rc_play_pause",
                                if ui_is_playing { "icons/pause.svg" } else { "icons/play.svg" },
                                28.0, 11.0, chalk, chalk, glass_chip, glass_chip_hi, 0.08, anim_on, cx,
                            )
                            .border_1().border_color(rim)
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(|_, _, _, cx| {
                                recap_toggle_pause_cmd();
                                cx.notify();
                            })),
                        ),
                ),
        );

    let scene: AnyElement = match slide {
        // 0: PURE INTRIGUE OPENER — monumental Unbounded 2026, ZERO spoilers, ZERO boxes!
        0 => {
            let name = summary.user_display_name.trim();
            let greet = if name.is_empty() {
                loc("Hear yourself in sound", "Узнай себя в звуке").to_string()
            } else {
                if is_russian() { format!("{name}, твой год готов") } else { format!("{name}, your year is ready") }
            };
            let t0 = ease_out_quint((slide_t / 0.45).clamp(0.0, 1.0));
            let t1 = ease_out_quint(((slide_t - 0.16) / 0.45).clamp(0.0, 1.0));
            let yr_top = film_year / 100;
            let yr_bot = film_year % 100;

            div()
                .flex_1().w_full().px(px(14.0)).py(px(10.0))
                .flex().flex_col().items_center().justify_between()
                .child(div().h(px(12.0)))
                .child(
                    div().flex().flex_col().items_center().gap(px(16.0))
                        .child(
                            div().opacity(t0).flex().flex_col().items_center()
                                .child(div().font_family(DISPLAY_FONT).text_size(px(104.0)).font_weight(FontWeight::BLACK).line_height(px(90.0)).text_color(rgb(th.accent)).child(format!("{yr_top}")))
                                .child(div().font_family(DISPLAY_FONT).text_size(px(104.0)).font_weight(FontWeight::BLACK).line_height(px(90.0)).text_color(chalk).child(format!("{yr_bot:02}"))),
                        )
                        .child(
                            div().opacity(t1).font_family(DISPLAY_FONT).text_size(px(20.0)).font_weight(FontWeight::BOLD).text_center().line_height(px(26.0)).text_color(chalk)
                                .child(greet),
                        )
                        .child(
                            div().opacity(t1).font_family(BODY_FONT).text_sm().text_center().text_color(soft_white)
                                .child(loc("15 chapters — from your first track to your top voice", "15 глав - от первого трека до главного голоса")),
                        ),
                )
                .child(div().w_full().flex().justify_center().child(next_cta_pill("rc_go_0", loc("Let’s go", "Погнали"), th.accent, 1, cx)))
                .into_any_element()
        }

        // 1: FIRST TRACK — 3.2s rewind + clean, boxless poster reveal (ZERO weird bar box!)
        1 => {
            let (title, artist, art_url, target_ts, tid) =
                if let Some((tid, ref t, ref a, ref art, ts)) = summary.first_track {
                    (t.clone(), a.clone(), art.clone().unwrap_or_default(), ts, tid)
                } else {
                    let first = summary.top_tracks_rich.first();
                    (
                        first.map(|t| t.title.clone()).unwrap_or_else(|| loc("First track", "Первый трек").into()),
                        first.map(|t| t.artist.clone()).unwrap_or_default(),
                        first.and_then(|t| t.artwork_url.clone()).unwrap_or_default(),
                        chrono::Utc::now().timestamp() - 86_400 * 30,
                        first.map(|t| t.track_id).unwrap_or(0),
                    )
                };
            let rewind_t = (slide_t / FIRST_TRACK_REWIND_SECS).clamp(0.0, 1.0);
            let rewind_e = 1.0 - (1.0 - rewind_t).powi(4);
            let now_ts = chrono::Utc::now().timestamp();
            let start_ts = now_ts.max(target_ts + 86_400 * 90);
            let shown_ts = if rewind_t >= 1.0 {
                target_ts
            } else {
                start_ts - (((start_ts - target_ts) as f64) * rewind_e as f64).round() as i64
            };
            let locked = rewind_t >= 1.0;
            let rev_t = ease_out_quint(((slide_t - FIRST_TRACK_REWIND_SECS) / 0.52).clamp(0.0, 1.0));
            let cover = app.images.get_or_load(&art_url);
            let cov_sz = (card_w * 0.60).clamp(192.0, 256.0);
            let days_ago = ((now_ts - target_ts).max(0) / 86_400).max(1);
            let start_time_str = chrono::Local
                .timestamp_opt(target_ts, 0)
                .single()
                .map(|d| format!("{:02}:{:02}", d.hour(), d.minute()))
                .unwrap_or_default();

            let body = if !locked {
                let short_mo = if is_russian() { ["Я", "Ф", "М", "А", "М", "И", "И", "А", "С", "О", "Н", "Д"] } else { ["J", "F", "M", "A", "M", "J", "J", "A", "S", "O", "N", "D"] };
                let active_mo = chrono::Local
                    .timestamp_opt(shown_ts, 0)
                    .single()
                    .map(|d| (d.month() - 1) as usize)
                    .unwrap_or(11);
                let mut mo_row = div().w_full().flex().justify_between().px(px(6.0));
                for (mi, lbl) in short_mo.iter().enumerate() {
                    let is_act = mi == active_mo;
                    mo_row = mo_row.child(
                        div()
                            .font_family(DISPLAY_FONT)
                            .text_size(px(10.0))
                            .font_weight(if is_act { FontWeight::BLACK } else { FontWeight::BOLD })
                            .text_color(if is_act { rgb(th.accent) } else { rgba_u8(255, 255, 255, 96) })
                            .child(*lbl),
                    );
                }
                div()
                    .flex_1().w_full().flex().flex_col().items_center().justify_center().gap(px(20.0))
                    .child(div().font_family(BODY_FONT).text_sm().font_weight(FontWeight::MEDIUM).text_color(soft_white).child(loc("Rewinding time…", "Отматываем время назад…")))
                    .child(div().font_family(DISPLAY_FONT).text_size(px(30.0)).font_weight(FontWeight::BLACK).text_center().text_color(rgb(th.accent)).child(format_ru_date_time(shown_ts)))
                    .child(
                        div().w(px(card_w * 0.78)).flex().flex_col().gap(px(10.0))
                            .child(div().w_full().h(px(3.5)).rounded(px(2.0)).bg(rgba_u8(255, 255, 255, 58)).overflow_hidden().child(div().h_full().w(gpui::relative((1.0 - rewind_e).clamp(0.02, 1.0))).rounded(px(2.0)).bg(rgb(th.accent))))
                            .child(mo_row),
                    )
                    .into_any_element()
            } else {
                div()
                    .flex_1().w_full().flex().flex_col().items_center().justify_center().gap(px(14.0))
                    .child(
                        div().opacity(rev_t).flex().flex_col().items_center().gap(px(4.0))
                            .child(div().font_family(BODY_FONT).text_xs().text_color(soft_white).child(loc("Where it all started", "С этого трека всё началось")))
                            .child(div().font_family(DISPLAY_FONT).text_size(px(26.0)).font_weight(FontWeight::BLACK).text_color(rgb(th.accent)).child(format_ru_date_short(target_ts))),
                    )
                    .child(
                        div()
                            .id("rc_spark_cov")
                            .opacity(rev_t)
                            .rounded(px(18.0))
                            .shadow(vec![gpui::BoxShadow {
                                color: rgba_u8(0, 0, 0, 148).into(),
                                offset: point(px(0.0), px(20.0)),
                                blur_radius: px(46.0),
                                spread_radius: px(-2.0),
                                inset: false,
                            }])
                            .cursor_pointer().active(|s| s.opacity(0.84))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                request_crossfade(this.audio.snapshot().volume, tid, true);
                                cx.notify();
                            }))
                            .child(render_clipped_uv_cover(cover.as_ref(), 18.0, cov_sz, cov_sz, clock_s, energy, anim_on)),
                    )
                    .child(
                        div().opacity(rev_t).w_full().flex().flex_col().items_center().gap(px(4.0))
                            .child(div().w_full().font_family(DISPLAY_FONT).text_size(px(23.0)).font_weight(FontWeight::BLACK).text_center().text_color(chalk).whitespace_nowrap().overflow_hidden().truncate().child(title))
                            .child(div().font_family(BODY_FONT).text_sm().font_weight(FontWeight::SEMIBOLD).text_color(soft_white).child(artist)),
                    )
                    // Clean typographic context — ZERO ugly horizontal bar boxes!
                    .child(
                        div().opacity(rev_t).pt(px(6.0)).font_family(BODY_FONT).text_xs().text_center().text_color(rgba_u8(255, 255, 255, 198))
                            .child(if is_russian() { format!("{start_time_str} · {days_ago} дн. назад · после него ещё {} запусков", format_spaced(summary.total_plays)) } else { format!("{start_time_str} · {days_ago}d ago · {} plays after it", format_spaced(summary.total_plays)) }),
                    )
                    .into_any_element()
            };
            div().flex_1().w_full().px(px(10.0)).flex().flex_col().justify_between()
                .child(body)
                .child(div().w_full().flex().justify_center().child(next_cta_pill("rc_go_1", loc("Next", "Далее"), th.accent, 2, cx)))
                .into_any_element()
        }

        // 2: LISTENING MINUTES — Pure Cobalt Monumental Poster (zero box soup!)
        2 => {
            let show_hours = summary.total_minutes >= 900;
            let final_val = if show_hours { summary.total_hours.round() as u64 } else { summary.total_minutes.max(1) };
            let unit = if show_hours { loc("hours", "часов") } else { loc("minutes", "минут") };
            let roll_t = ease_out_cubic(((slide_t - 0.12) / 1.1).clamp(0.0, 1.0));
            let shown_num = ((final_val as f32) * roll_t).round() as u64;
            let top_pct = ((42.0 - (summary.total_minutes as f32 / 1500.0).clamp(0.0, 1.0) * 36.0).round() as u32).max(1);

            div()
                .flex_1().w_full().px(px(12.0)).flex().flex_col().justify_between()
                .child(div().h(px(8.0)))
                .child(
                    div().flex().flex_col().items_center().gap(px(14.0))
                        .child(div().font_family(BODY_FONT).text_sm().text_center().text_color(rgb(th.accent)).child(loc("This year you listened to music for", "В этом году ты слушал музыку")))
                        .child(
                            div().flex().flex_col().items_center()
                                .child(div().font_family(DISPLAY_FONT).text_size(px(88.0)).font_weight(FontWeight::BLACK).line_height(px(80.0)).text_color(rgb(th.accent)).child(format_spaced(shown_num)))
                                .child(div().font_family(DISPLAY_FONT).text_size(px(28.0)).font_weight(FontWeight::BLACK).text_color(rgb(th.accent)).child(unit)),
                        )
                        .child(div().font_family(BODY_FONT).text_sm().text_center().line_height(px(21.0)).text_color(chalk).child(runtime_comparison(summary.total_minutes)))
                        .child(div().mt(px(8.0)).w(px(120.0)).h(px(1.5)).rounded(px(1.0)).bg(rgba_u8(255, 255, 255, 72)))
                        .child(
                            div().font_family(BODY_FONT).text_sm().text_center().text_color(soft_white)
                                .child(if is_russian() { format!("{} запусков · {} треков · {} артистов", format_spaced(summary.total_plays), format_spaced(summary.unique_tracks as u64), format_spaced(summary.unique_artists as u64)) } else { format!("{} plays · {} tracks · {} artists", format_spaced(summary.total_plays), format_spaced(summary.unique_tracks as u64), format_spaced(summary.unique_artists as u64)) }),
                        )
                        .child(
                            div().font_family(BODY_FONT).text_xs().text_center().text_color(rgba_u8(255, 255, 255, 178))
                                .child(if is_russian() { format!("Это больше, чем примерно у {}% слушателей", 100 - top_pct) } else { format!("More than roughly {}% of listeners", 100 - top_pct) }),
                        ),
                )
                .child(div().w_full().flex().justify_center().child(next_cta_pill("rc_go_2", loc("Next", "Далее"), th.accent, 3, cx)))
                .into_any_element()
        }

        // 3: DAILY STREAK — Warm Orange Sculpted Poster (clean boxless signal!)
        3 => {
            let streak = summary.streak_days.max(1);
            let active = summary.active_days.max(1);
            let streak_word = if is_russian() {
                match streak % 100 {
                    11..=14 => "дней",
                    _ => match streak % 10 {
                        1 => "день",
                        2..=4 => "дня",
                        _ => "дней",
                    },
                }
            } else if streak == 1 {
                "day"
            } else {
                "days"
            };
            let roll_t = ease_out_cubic(((slide_t - 0.15) / 0.85).clamp(0.0, 1.0));
            let shown_s = ((streak as f32) * roll_t).round().max(1.0) as u32;
            let lit_cells = streak.min(14) as usize;
            let mut chain = div().flex().justify_center().items_end().gap(px(7.0));
            for i in 0..14usize {
                let lit = i < lit_cells;
                chain = chain.child(
                    div()
                        .w(px(12.0))
                        .h(px(if lit { 30.0 + (i % 3) as f32 * 10.0 } else { 10.0 }))
                        .rounded(px(6.0))
                        .bg(if lit { rgb(th.accent) } else { rgba_u8(255, 255, 255, 52) }),
                );
            }
            div()
                .flex_1().w_full().px(px(12.0)).flex().flex_col().justify_between()
                .child(div().h(px(8.0)))
                .child(
                    div().flex().flex_col().items_center().gap(px(16.0))
                        .child(div().font_family(BODY_FONT).text_sm().text_center().text_color(soft_white).child(loc("Without a single quiet day", "Без единого тихого дня")))
                        .child(
                            div().flex().flex_col().items_center()
                                .child(div().font_family(DISPLAY_FONT).text_size(px(118.0)).font_weight(FontWeight::BLACK).line_height(px(102.0)).text_color(rgb(th.accent)).child(shown_s.to_string()))
                                .child(div().font_family(DISPLAY_FONT).text_size(px(22.0)).font_weight(FontWeight::BOLD).text_color(chalk).child(format!("{streak_word} {}", loc("in a row", "подряд")))),
                        )
                        .child(div().h(px(54.0)).flex().items_end().child(chain))
                        .child(
                            div().pt(px(6.0)).font_family(BODY_FONT).text_sm().text_center().text_color(chalk)
                                .child(if is_russian() { format!("Всего {active} дней с музыкой · {} лайков", format_spaced(summary.likes_count as u64)) } else { format!("{active} active days · {} likes", format_spaced(summary.likes_count as u64)) }),
                        ),
                )
                .child(div().w_full().flex().justify_center().child(next_cta_pill("rc_go_3", loc("Next", "Далее"), th.accent, 4, cx)))
                .into_any_element()
        }

        // 4: TOP GENRE — Bold Poster + 3 Floating Defining Covers!
        4 => {
            let total = summary.genre_total.max(1) as f32;
            let gs = &summary.top_genres;
            let g0 = gs.first().cloned().unwrap_or((summary.top_genre.clone(), 1));
            let g0_pct = ((g0.1 as f32 / total) * 100.0).round().clamp(1.0, 100.0) as u32;
            let trio_urls: Vec<String> = summary
                .top_tracks_rich
                .iter()
                .skip(1)
                .take(3)
                .filter_map(|t| t.artwork_url.clone())
                .collect();
            let others: Vec<String> = gs
                .iter()
                .skip(1)
                .take(3)
                .map(|(gn, gc)| {
                    let pct = ((*gc as f32 / total) * 100.0).round().clamp(1.0, 100.0) as u32;
                    format!("{gn} {pct}%")
                })
                .collect();
            let trio_el = render_avatar_trio(trio_urls, 68.0, app, pal);

            div()
                .flex_1().w_full().px(px(12.0)).flex().flex_col().justify_between()
                .child(div().h(px(8.0)))
                .child(
                    div().flex().flex_col().items_center().gap(px(18.0))
                        .child(div().font_family(BODY_FONT).text_sm().text_center().text_color(soft_white).child(loc("The sound that carried your year", "Звук, который вёл весь год")))
                        .child(
                            div().flex().flex_col().items_center().gap(px(6.0))
                                .child(div().font_family(DISPLAY_FONT).text_size(px(30.0)).font_weight(FontWeight::BLACK).text_center().line_height(px(34.0)).text_color(rgb(th.accent)).child(g0.0))
                                .child(div().font_family(DISPLAY_FONT).text_size(px(64.0)).font_weight(FontWeight::BLACK).line_height(px(60.0)).text_color(chalk).child(format!("{g0_pct}%"))),
                        )
                        .child(trio_el)
                        .children((!others.is_empty()).then(|| {
                            div().font_family(BODY_FONT).text_xs().text_center().text_color(soft_white)
                                .child(format!("{}: {}", loc("Also nearby", "А ещё рядом"), others.join(" · ")))
                        })),
                )
                .child(div().w_full().flex().justify_center().child(next_cta_pill("rc_go_4", loc("Next", "Далее"), th.accent, 5, cx)))
                .into_any_element()
        }

        // 5: LISTENING ERA — Ultra-clean, breathless, zero clutter (like the YM reference!)
        5 => {
            let era_name = match summary
                .era_buckets
                .iter()
                .enumerate()
                .max_by_key(|(_, c)| **c)
                .map(|(i, _)| i)
                .unwrap_or(0)
            {
                0 => loc("the 2020s", "2020-х"),
                1 => loc("the 2010s", "2010-х"),
                2 => loc("the 2000s", "2000-х"),
                _ => loc("the 90s", "90-х"),
            };
            let tot_e = summary.era_total.max(1) as f32;
            let best_cnt = summary.era_buckets.iter().copied().max().unwrap_or(0);
            let era_pct = ((best_cnt as f32 / tot_e) * 100.0).round().clamp(1.0, 100.0) as u32;
            let trio_urls: Vec<String> = summary
                .top_artists_rich
                .iter()
                .skip(1)
                .take(3)
                .filter_map(|a| a.artwork_url.clone())
                .collect();
            let trio_el = render_avatar_trio(trio_urls, 64.0, app, pal);

            div()
                .flex_1().w_full().px(px(14.0)).flex().flex_col().justify_between()
                .child(div().h(px(10.0)))
                .child(
                    div().flex().flex_col().items_center().gap(px(20.0))
                        .child(
                            div().font_family(BODY_FONT).text_base().font_weight(FontWeight::MEDIUM).text_center().line_height(px(22.0)).text_color(chalk)
                                .child(if is_russian() { format!("Шёл {film_year}-й,\nа ты пропадал в") } else { format!("It was {film_year},\nand you lived in") }),
                        )
                        .child(
                            div().font_family(DISPLAY_FONT).text_size(px(58.0)).font_weight(FontWeight::BLACK).line_height(px(56.0)).text_center().text_color(rgb(th.accent))
                                .child(era_name),
                        )
                        .child(trio_el)
                        .child(
                            div().flex().flex_col().items_center().gap(px(4.0))
                                .child(div().font_family(BODY_FONT).text_sm().text_center().text_color(chalk).child(if is_russian() { format!("{era_pct}% треков · пик релизов - {}", summary.peak_release_year) } else { format!("{era_pct}% of tracks · peak release year {}", summary.peak_release_year) }))
                                .child(div().font_family(BODY_FONT).text_xs().text_center().text_color(soft_white).child(if is_russian() { format!("Музыкальный возраст: {} лет · {}", summary.listening_age, summary.listening_age_label) } else { format!("Listening age: {} · {}", summary.listening_age, summary.listening_age_label) })),
                        ),
                )
                .child(div().w_full().flex().justify_center().child(next_cta_pill("rc_go_5", loc("Next", "Далее"), th.accent, 6, cx)))
                .into_any_element()
        }

        // 6: DAY / NIGHT RHYTHM — Clean Boxless Sunset Poster + 24h Wave + Weekday Strip!
        6 => {
            let night_pct = (summary.night_ratio * 100.0).round() as u32;
            let day_pct = 100u32.saturating_sub(night_pct);
            let foot_t = ease_out_quint(((slide_t - 0.30) / 0.42).clamp(0.0, 1.0));
            let wd_lbls = if is_russian() { ["ПН", "ВТ", "СР", "ЧТ", "ПТ", "СБ", "ВС"] } else { ["MO", "TU", "WE", "TH", "FR", "SA", "SU"] };
            let max_wd = summary.weekday_counts.iter().copied().max().unwrap_or(1).max(1) as f32;
            let mut wd_bars = div().w_full().h(px(44.0)).flex().items_end().gap(px(6.0));
            for i in 0..7usize {
                let is_p = i == summary.peak_weekday;
                let bh = (28.0 * (summary.weekday_counts[i] as f32 / max_wd).clamp(0.16, 1.0) * foot_t).max(4.0);
                wd_bars = wd_bars.child(
                    div().flex_1().flex().flex_col().items_center().gap(px(4.0))
                        .child(div().w_full().h(px(bh)).rounded(px(4.0)).bg(if is_p { rgb(th.accent) } else { rgba_u8(255, 255, 255, 72) }))
                        .child(div().font_family(BODY_FONT).text_size(px(10.0)).font_weight(if is_p { FontWeight::BOLD } else { FontWeight::NORMAL }).text_color(if is_p { rgb(th.accent) } else { soft_white }).child(wd_lbls[i])),
                );
            }

            div()
                .flex_1().w_full().px(px(12.0)).flex().flex_col().justify_between()
                .child(div().h(px(6.0)))
                .child(
                    div().flex().flex_col().gap(px(14.0))
                        .child(
                            div().flex().flex_col().items_center().gap(px(4.0))
                                .child(div().font_family(BODY_FONT).text_sm().text_color(soft_white).child(loc("Loudest hour was", "Громче всего было в")))
                                .child(div().font_family(DISPLAY_FONT).text_size(px(58.0)).font_weight(FontWeight::BLACK).line_height(px(56.0)).text_color(rgb(th.accent)).child(format!("{:02}:00", summary.peak_hour)))
                                .child(div().font_family(BODY_FONT).text_xs().text_color(chalk).child(if is_russian() { format!("{} · ночь {night_pct}% / день {day_pct}%", hour_caption(summary.peak_hour)) } else { format!("{} · night {night_pct}% / day {day_pct}%", hour_caption(summary.peak_hour)) })),
                        )
                        .child(render_24h_area_wave(summary.hour_counts, summary.peak_hour, slide_t, th.accent))
                        .child(div().w_full().flex().justify_between().font_family(BODY_FONT).text_size(px(10.0)).text_color(rgba_u8(255, 255, 255, 175)).child("00:00").child("06:00").child("12:00").child("18:00").child("23:00"))
                        .child(div().pt(px(6.0)).opacity(foot_t).child(wd_bars)),
                )
                .child(div().w_full().flex().justify_center().child(next_cta_pill("rc_go_6", loc("Next", "Далее"), th.accent, 7, cx)))
                .into_any_element()
        }

        // 7: PEAK DAY — Sculpted Teal Monumental Calendar Poster (zero boxes!)
        7 => {
            let (pd_ts, pd_plays, pd_secs) = summary.peak_day.unwrap_or((chrono::Utc::now().timestamp(), summary.total_plays, summary.total_minutes * 60));
            let pd_mins = (pd_secs / 60).max(1);
            let avg_day = (summary.total_plays as f32 / summary.active_days.max(1) as f32).max(1.0);
            let mult = (pd_plays as f32 / avg_day).max(1.1);

            div()
                .flex_1().w_full().px(px(12.0)).flex().flex_col().justify_between()
                .child(div().h(px(8.0)))
                .child(
                    div().flex().flex_col().items_center().gap(px(14.0))
                        .child(div().font_family(BODY_FONT).text_sm().text_color(soft_white).child(loc("Loudest day of the year", "Самый громкий день года")))
                        .child(div().font_family(DISPLAY_FONT).text_size(px(38.0)).font_weight(FontWeight::BLACK).text_center().line_height(px(40.0)).text_color(rgb(th.accent)).child(format_ru_date_short(pd_ts)))
                        .child(
                            div().px(px(16.0)).py(px(6.0)).rounded(px(999.0)).bg(rgba_u8(255, 255, 255, 36))
                                .font_family(DISPLAY_FONT).text_xs().font_weight(FontWeight::BOLD).text_color(chalk)
                                .child(if is_russian() { format!("в {mult:.1}× громче обычного") } else { format!("{mult:.1}× louder than usual") }),
                        )
                        .child(div().pt(px(8.0)).font_family(BODY_FONT).text_base().text_center().text_color(chalk).child(if is_russian() { format!("{pd_plays} запусков · {pd_mins} мин музыки") } else { format!("{pd_plays} plays · {pd_mins} min of music") }))
                        .child(div().w(px(110.0)).h(px(1.5)).bg(rgba_u8(255, 255, 255, 68)))
                        .child(
                            div().flex().flex_col().items_center().gap(px(2.0))
                                .child(div().font_family(DISPLAY_FONT).text_size(px(46.0)).font_weight(FontWeight::BLACK).text_color(chalk).child(format!("{}", summary.longest_session_tracks)))
                                .child(div().font_family(BODY_FONT).text_xs().text_color(soft_white).child(loc("tracks in a row without a pause", "треков подряд без единой паузы"))),
                        ),
                )
                .child(div().w_full().flex().justify_center().child(next_cta_pill("rc_go_7", loc("Next", "Далее"), th.accent, 8, cx)))
                .into_any_element()
        }

        // 8: REPLAYS VS NEW — Typography Floating Directly Over Split Coral ↔ Mint Shader!
        8 => {
            let rep = summary.total_replays;
            let uniq = summary.unique_tracks as u64;
            let tot = (rep + uniq).max(1) as f32;
            let rep_pct = ((rep as f32 / tot) * 100.0).round() as u32;
            let new_pct = 100u32.saturating_sub(rep_pct);
            let verdict = if rep_pct >= 55 {
                loc("When a track hits, you play it on repeat.", "Если трек зашёл - ты гоняешь его до дыр.")
            } else if new_pct >= 68 {
                loc("A true hunter for fresh sounds.", "Настоящий охотник за свежей музыкой.")
            } else {
                loc("A balanced mix of favorites and discovery.", "Идеальный баланс любимых хитов и открытий.")
            };
            div()
                .flex_1().w_full().px(px(12.0)).flex().flex_col().justify_between()
                .child(div().h(px(10.0)))
                .child(
                    div().flex().flex_col().items_center().gap(px(26.0))
                        .child(div().font_family(DISPLAY_FONT).text_size(px(22.0)).font_weight(FontWeight::BLACK).text_center().line_height(px(28.0)).text_color(chalk).child(loc("Repeats or\nall new?", "Повторы или\nвсё новое?")))
                        .child(
                            div().w_full().flex().items_center().justify_between().gap(px(10.0))
                                .child(
                                    div().flex_1().flex().flex_col().items_center().gap(px(4.0))
                                        .child(div().font_family(DISPLAY_FONT).text_size(px(48.0)).font_weight(FontWeight::BLACK).line_height(px(48.0)).text_color(chalk).child(format!("{rep_pct}%")))
                                        .child(div().font_family(BODY_FONT).text_xs().font_weight(FontWeight::SEMIBOLD).text_color(chalk).child(format!("{} · {rep}×", loc("replays", "повторы")))),
                                )
                                .child(
                                    div().flex_1().flex().flex_col().items_center().gap(px(4.0))
                                        .child(div().font_family(DISPLAY_FONT).text_size(px(48.0)).font_weight(FontWeight::BLACK).line_height(px(48.0)).text_color(rgb(WARM_GOLD)).child(format!("{new_pct}%")))
                                        .child(div().font_family(BODY_FONT).text_xs().font_weight(FontWeight::SEMIBOLD).text_color(chalk).child(if is_russian() { format!("новые · {uniq} шт.") } else { format!("new · {uniq}") })),
                                ),
                        )
                        .child(div().font_family(BODY_FONT).text_sm().text_center().text_color(chalk).child(verdict)),
                )
                .child(div().w_full().flex().justify_center().child(next_cta_pill("rc_go_8", loc("Next", "Далее"), WARM_GOLD, 9, cx)))
                .into_any_element()
        }

        // 9: PEAK MONTH — Bold Ruby Poster + Boxless 12-Month Skyline (NO Track #1 Spoiler!)
        9 => {
            let mo_name = month_name_full(summary.peak_month);
            let mo_plays = summary.month_counts[summary.peak_month];
            let top1_tid = summary.top_tracks_rich.first().map(|t| t.track_id).unwrap_or(0);
            let safe_track = summary
                .peak_month_top_track
                .as_ref()
                .filter(|t| t.track_id != top1_tid)
                .cloned()
                .or_else(|| summary.top_tracks_rich.iter().find(|t| t.track_id != top1_tid).cloned());
            let m_cov = safe_track
                .as_ref()
                .and_then(|t| app.images.get_or_load(t.artwork_url.as_deref().unwrap_or("")));
            let pop_t = ease_out_cubic(((slide_t - 0.12) / 0.55).clamp(0.0, 1.0));
            let max_m = summary.month_counts.iter().copied().max().unwrap_or(1).max(1) as f32;
            let short_mo = if is_russian() { ["Я", "Ф", "М", "А", "М", "И", "И", "А", "С", "О", "Н", "Д"] } else { ["J", "F", "M", "A", "M", "J", "J", "A", "S", "O", "N", "D"] };
            let mut m_strip = div().w_full().h(px(86.0)).flex().items_end().gap(px(5.0));
            for i in 0..12usize {
                let is_p = i == summary.peak_month;
                let h_px = (60.0 * (summary.month_counts[i] as f32 / max_m).clamp(0.14, 1.0) * pop_t).max(5.0);
                m_strip = m_strip.child(
                    div().flex_1().flex().flex_col().items_center().gap(px(4.0))
                        .child(div().w_full().h(px(h_px)).rounded(px(4.0)).bg(if is_p { rgb(th.accent) } else { rgba_u8(255, 255, 255, 68) }))
                        .child(div().font_family(BODY_FONT).text_size(px(10.0)).font_weight(if is_p { FontWeight::BOLD } else { FontWeight::NORMAL }).text_color(if is_p { rgb(th.accent) } else { soft_white }).child(short_mo[i])),
                );
            }
            div()
                .flex_1().w_full().px(px(12.0)).flex().flex_col().justify_between()
                .child(div().h(px(6.0)))
                .child(
                    div().flex().flex_col().items_center().gap(px(18.0))
                        .child(
                            div().flex().flex_col().items_center().gap(px(4.0))
                                .child(div().font_family(BODY_FONT).text_sm().text_color(soft_white).child(loc("Peak month", "Месяц на максималках")))
                                .child(div().font_family(DISPLAY_FONT).text_size(px(40.0)).font_weight(FontWeight::BLACK).text_center().line_height(px(42.0)).text_color(rgb(th.accent)).child(mo_name))
                                .child(div().font_family(BODY_FONT).text_sm().text_color(chalk).child(format!("{mo_plays} {}", loc("plays", "запусков")))),
                        )
                        .children(safe_track.map(|t| {
                            div().flex().items_center().gap(px(12.0))
                                .child(artwork_box(m_cov, 52.0, 12.0, pal))
                                .child(
                                    div().flex().flex_col()
                                        .child(div().font_family(BODY_FONT).text_xs().text_color(soft_white).child(loc("Hit of the month", "Хит месяца")))
                                        .child(div().font_family(DISPLAY_FONT).text_sm().font_weight(FontWeight::BOLD).text_color(chalk).child(t.title))
                                        .child(div().font_family(BODY_FONT).text_xs().text_color(soft_white).child(t.artist)),
                                )
                        }))
                        .child(m_strip),
                )
                .child(div().w_full().flex().justify_center().child(next_cta_pill("rc_go_9", loc("Next", "Далее"), th.accent, 10, cx)))
                .into_any_element()
        }

        // 10: SUSPENSE HOOK before Artist #1 (dramatic velvet wine halo!)
        10 => {
            let loy = compute_artist_loyalty(&summary);
            let t0 = ease_out_quint((slide_t / 0.42).clamp(0.0, 1.0));
            let t1 = ease_out_quint(((slide_t - 0.50) / 0.45).clamp(0.0, 1.0));
            div()
                .flex_1().w_full().px(px(16.0)).flex().flex_col().justify_between()
                .child(div().h(px(10.0)))
                .child(
                    div().flex().flex_col().items_center().gap(px(20.0))
                        .child(div().opacity(t0).font_family(BODY_FONT).text_sm().text_color(soft_white).child(loc("Voice of the year", "Главный голос года")))
                        .child(div().opacity(t0).font_family(DISPLAY_FONT).text_size(px(30.0)).font_weight(FontWeight::BLACK).text_center().line_height(px(36.0)).text_color(rgb(th.accent)).child(loc("You played them\nmore than anyone.", "Ты включал его\nчаще всех.")))
                        .child(
                            div().opacity(t1).flex().items_center().gap(px(24.0))
                                .child(div().flex().flex_col().items_center()
                                    .child(div().font_family(DISPLAY_FONT).text_size(px(38.0)).font_weight(FontWeight::BLACK).text_color(chalk).child(format!("{}%", loy.share_pct)))
                                    .child(div().font_family(BODY_FONT).text_xs().text_color(soft_white).child(loc("of all plays", "всех запусков"))))
                                .child(div().w(px(1.5)).h(px(40.0)).bg(rgba_u8(255, 255, 255, 64)))
                                .child(div().flex().flex_col().items_center()
                                    .child(div().font_family(DISPLAY_FONT).text_size(px(38.0)).font_weight(FontWeight::BLACK).text_color(chalk).child(loy.tracks_heard.to_string()))
                                    .child(div().font_family(BODY_FONT).text_xs().text_color(soft_white).child(loc("their tracks", "его треков")))),
                        )
                        .child(div().opacity(t1).font_family(BODY_FONT).text_sm().text_color(soft_white).child(loc("Ready to see who it is?", "Готов увидеть, кто это?"))),
                )
                .child(div().w_full().flex().justify_center().child(next_cta_pill("rc_go_10", loc("Reveal", "Открыть"), th.accent, 11, cx)))
                .into_any_element()
        }

        // 11: ARTIST #1 — Saturated Album-Color Poster + HUGE Clean Portrait (zero shake!)
        11 => {
            let Some(art) = summary.top_artists_rich.first().cloned() else {
                return div().into_any_element();
            };
            let loy = compute_artist_loyalty(&summary);
            let pop_t = ease_out_quint((slide_t / 0.45).clamp(0.0, 1.0));
            let loy_t = ease_out_cubic(((slide_t - 0.20) / 0.85).clamp(0.0, 1.0));
            let shown_pct = (50.0 - (50.0 - loy.top_percent as f32) * loy_t).round().clamp(1.0, 50.0) as u32;
            let ring_frac = (1.0 - (loy.top_percent as f32 / 100.0)).clamp(0.55, 0.99) * loy_t;
            let cover = app.images.get_or_load(art.artwork_url.as_deref().unwrap_or(""));
            let cov_sz = (card_w * 0.62).clamp(206.0, 260.0);
            let ring_sz = cov_sz + 22.0;
            let tid = art.top_track_id;

            div()
                .flex_1().w_full().px(px(12.0)).flex().flex_col().justify_between()
                .child(div().h(px(6.0)))
                .child(
                    div().flex().flex_col().items_center().gap(px(14.0))
                        .child(
                            div().font_family(BODY_FONT).text_sm().text_center().text_color(rgb(th.accent))
                                .child(if is_russian() { format!("Твой артист года · ты в топ-{shown_pct}%") } else { format!("Artist of the year · top {shown_pct}%") }),
                        )
                        .child(div().font_family(DISPLAY_FONT).text_size(px(30.0)).font_weight(FontWeight::BLACK).text_center().line_height(px(34.0)).text_color(chalk).child(art.artist))
                        .child(
                            div()
                                .id("rc_a1_cov")
                                .opacity(pop_t)
                                .relative().w(px(ring_sz)).h(px(ring_sz))
                                .flex().items_center().justify_center()
                                .cursor_pointer().active(|s| s.opacity(0.84))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    request_crossfade(this.audio.snapshot().volume, tid, false);
                                    cx.notify();
                                }))
                                .child(div().absolute().inset_0().child(render_arc_ring(ring_frac, ring_sz, 4.0, th.accent)))
                                .child(render_clipped_uv_cover(cover.as_ref(), cov_sz * 0.5, cov_sz, cov_sz, clock_s, energy, anim_on)),
                        )
                        .child(
                            div().opacity(loy_t).font_family(BODY_FONT).text_sm().text_color(soft_white)
                                .child(if is_russian() { format!("{}× запусков · {} мин · {} треков", format_spaced(art.plays), loy.minutes, loy.tracks_heard) } else { format!("{}× plays · {} min · {} tracks", format_spaced(art.plays), loy.minutes, loy.tracks_heard) }),
                        ),
                )
                .child(div().w_full().flex().justify_center().child(next_cta_pill("rc_go_11", loc("Next", "Далее"), th.accent, 12, cx)))
                .into_any_element()
        }

        // 12: TOP-5 ARTISTS — Iconic Boxless Scarlet Poster with Giant Circular Photos!
        12 => {
            let count_len = summary.top_artists_rich.len().min(5);
            let mut list = div().w_full().flex().flex_col().gap(px(14.0));
            for (i, a) in summary.top_artists_rich.iter().take(5).enumerate() {
                let rev = count_len.saturating_sub(1).saturating_sub(i);
                let st_a = ease_out_quint(((slide_t - 0.08 - rev as f32 * 0.08) / 0.36).clamp(0.0, 1.0));
                let cov = app.images.get_or_load(a.artwork_url.as_deref().unwrap_or(""));
                let tid = a.top_track_id;
                let hkey = hover_key("rc_a5", i);
                let ht = hover_progress(hkey, 125.0, anim_on);
                let sz = if i == 0 { 66.0 } else { 54.0 };

                list = list.child(
                    div()
                        .id(("rc_a5", i))
                        .opacity(st_a * (0.92 + 0.08 * ht))
                        .w_full().flex().items_center().gap(px(14.0))
                        .cursor_pointer().active(|s| s.opacity(0.76))
                        .on_hover(cx.listener(move |_, hovered: &bool, _, cx| {
                            set_hover_state(hkey, *hovered);
                            cx.notify();
                        }))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            recap_ui().lock().artist_focus = i;
                            if tid > 0 { request_crossfade(this.audio.snapshot().volume, tid, false); }
                            cx.notify();
                        }))
                        .child(
                            div().w(px(28.0)).font_family(DISPLAY_FONT).text_size(px(if i == 0 { 26.0 } else { 20.0 })).font_weight(FontWeight::BLACK).text_color(rgb(th.accent))
                                .child(format!("{}", i + 1)),
                        )
                        .child(
                            div().rounded(px(sz * 0.5)).shadow(vec![gpui::BoxShadow {
                                color: rgba_u8(0, 0, 0, 88).into(),
                                offset: point(px(0.0), px(8.0)),
                                blur_radius: px(20.0),
                                spread_radius: px(-2.0),
                                inset: false,
                            }])
                            .child(artwork_box(cov, sz, sz * 0.5, pal)),
                        )
                        .child(
                            div().flex_1().min_w_0().flex().flex_col().gap(px(1.0))
                                .child(
                                    div().font_family(DISPLAY_FONT).text_size(px(if i == 0 { 18.0 } else { 14.5 })).font_weight(FontWeight::BOLD)
                                        .text_color(if i == 0 { rgb(th.accent) } else { chalk })
                                        .whitespace_nowrap().overflow_hidden().truncate().child(a.artist.clone()),
                                )
                                .child(div().font_family(BODY_FONT).text_xs().text_color(soft_white).child(format!("{}× · {} {}", format_spaced(a.plays), (a.secs / 60).max(1), loc("min", "мин")))),
                        ),
                );
            }
            div()
                .flex_1().w_full().px(px(14.0)).flex().flex_col().justify_between()
                .child(
                    div().flex_1().flex().flex_col().justify_center().gap(px(20.0))
                        .child(div().font_family(BODY_FONT).text_sm().text_center().text_color(rgb(th.accent)).child(loc("Top voices of your year", "Главные голоса твоего года")))
                        .child(list),
                )
                .child(div().w_full().flex().justify_center().child(next_cta_pill("rc_go_12", loc("Next", "Далее"), th.accent, 13, cx)))
                .into_any_element()
        }

        // 13: TRACK #1 — Iconic Poster Layout (BIG crisp square cover, ZERO boxes, ZERO shake!)
        13 => {
            let Some(top) = summary.top_tracks_rich.first().cloned() else {
                return div().into_any_element();
            };
            let t1_pop = ease_out_quint((slide_t / 0.45).clamp(0.0, 1.0));
            let top_cov = app.images.get_or_load(top.artwork_url.as_deref().unwrap_or(""));
            let top_tid = top.track_id;
            let cov_sz = (card_w * 0.64).clamp(210.0, 276.0);
            let runners: Vec<String> = summary
                .top_tracks_rich
                .iter()
                .skip(1)
                .take(3)
                .enumerate()
                .map(|(i, t)| format!("{}. {}", i + 2, t.title))
                .collect();

            div()
                .flex_1().w_full().px(px(12.0)).flex().flex_col().justify_between()
                .child(div().h(px(6.0)))
                .child(
                    div().flex().flex_col().items_center().gap(px(14.0))
                        .child(div().font_family(BODY_FONT).text_sm().font_weight(FontWeight::MEDIUM).text_color(rgb(th.accent)).child(top.artist))
                        .child(
                            div().w_full().font_family(DISPLAY_FONT).text_size(px(30.0)).font_weight(FontWeight::BLACK).text_center().line_height(px(34.0)).text_color(rgb(th.accent))
                                .whitespace_nowrap().overflow_hidden().truncate().child(top.title),
                        )
                        .child(
                            div()
                                .id("rc_t1_hero")
                                .opacity(t1_pop)
                                .rounded(px(16.0))
                                .shadow(vec![gpui::BoxShadow {
                                    color: rgba_u8(0, 0, 0, 150).into(),
                                    offset: point(px(0.0), px(22.0)),
                                    blur_radius: px(48.0),
                                    spread_radius: px(-2.0),
                                    inset: false,
                                }])
                                .cursor_pointer().active(|s| s.opacity(0.84))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    request_crossfade(this.audio.snapshot().volume, top_tid, false);
                                    cx.notify();
                                }))
                                .child(render_clipped_uv_cover(top_cov.as_ref(), 16.0, cov_sz, cov_sz, clock_s, energy, anim_on)),
                        )
                        .child(
                            div().font_family(BODY_FONT).text_sm().text_center().text_color(chalk)
                                .child(if is_russian() { format!("Это твой трек года - ты включил его {} раз", top.plays) } else { format!("Your track of the year — played {} times", top.plays) }),
                        )
                        .children((!runners.is_empty()).then(|| {
                            div().font_family(BODY_FONT).text_xs().text_center().text_color(soft_white)
                                .child(format!("{}: {}", loc("Next up", "Следом"), runners.join(" · ")))
                        })),
                )
                .child(div().w_full().flex().justify_center().child(next_cta_pill("rc_go_13", loc("Next", "Далее"), th.accent, 14, cx)))
                .into_any_element()
        }

        // 14: TOP-5 TRACKS — Crisp Boxless Square Covers Poster!
        14 => {
            let count_len = summary.top_tracks_rich.len().min(5);
            let mut list = div().w_full().flex().flex_col().gap(px(14.0));
            for (i, t) in summary.top_tracks_rich.iter().take(5).enumerate() {
                let rev = count_len.saturating_sub(1).saturating_sub(i);
                let st_a = ease_out_quint(((slide_t - 0.08 - rev as f32 * 0.08) / 0.36).clamp(0.0, 1.0));
                let cov = app.images.get_or_load(t.artwork_url.as_deref().unwrap_or(""));
                let tid = t.track_id;
                let hkey = hover_key("rc_t5", i);
                let ht = hover_progress(hkey, 125.0, anim_on);
                let sz = if i == 0 { 64.0 } else { 52.0 };

                list = list.child(
                    div()
                        .id(("rc_t5", i))
                        .opacity(st_a * (0.92 + 0.08 * ht))
                        .w_full().flex().items_center().gap(px(14.0))
                        .cursor_pointer().active(|s| s.opacity(0.76))
                        .on_hover(cx.listener(move |_, hovered: &bool, _, cx| {
                            set_hover_state(hkey, *hovered);
                            cx.notify();
                        }))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if tid > 0 { request_crossfade(this.audio.snapshot().volume, tid, false); }
                            cx.notify();
                        }))
                        .child(
                            div().w(px(28.0)).font_family(DISPLAY_FONT).text_size(px(if i == 0 { 26.0 } else { 20.0 })).font_weight(FontWeight::BLACK).text_color(rgb(th.accent))
                                .child(format!("{}", i + 1)),
                        )
                        .child(
                            div().rounded(px(10.0)).shadow(vec![gpui::BoxShadow {
                                color: rgba_u8(0, 0, 0, 96).into(),
                                offset: point(px(0.0), px(8.0)),
                                blur_radius: px(20.0),
                                spread_radius: px(-2.0),
                                inset: false,
                            }])
                            .child(artwork_box(cov, sz, 10.0, pal)),
                        )
                        .child(
                            div().flex_1().min_w_0().flex().flex_col().gap(px(1.0))
                                .child(
                                    div().font_family(DISPLAY_FONT).text_size(px(if i == 0 { 16.5 } else { 13.5 })).font_weight(FontWeight::BOLD)
                                        .text_color(if i == 0 { rgb(th.accent) } else { chalk })
                                        .whitespace_nowrap().overflow_hidden().truncate().child(t.title.clone()),
                                )
                                .child(
                                    div().font_family(BODY_FONT).text_xs().text_color(soft_white)
                                        .whitespace_nowrap().overflow_hidden().truncate().child(t.artist.clone()),
                                ),
                        )
                        .child(
                            div().font_family(DISPLAY_FONT).text_xs().font_weight(FontWeight::BOLD)
                                .text_color(if i == 0 { rgb(th.accent) } else { soft_white })
                                .child(format!("{}×", t.plays)),
                        ),
                );
            }
            div()
                .flex_1().w_full().px(px(14.0)).flex().flex_col().justify_between()
                .child(
                    div().flex_1().flex().flex_col().justify_center().gap(px(20.0))
                        .child(div().font_family(BODY_FONT).text_sm().text_center().text_color(rgb(th.accent)).child(loc("Your top 5 tracks", "Пятёрка главных треков")))
                        .child(list),
                )
                .child(div().w_full().flex().justify_center().child(next_cta_pill("rc_go_14", loc("To year card", "К карте года"), th.accent, 15, cx)))
                .into_any_element()
        }

        // 15: YEAR CARD FINALE — Shareable Collector's Summary Poster (side-by-side covers + Top-5 × Top-5!)
        _ => {
            let st_prof = compute_status(&summary);
            let sum_png = summary.clone();
            let top_artist = summary.top_artists_rich.first().cloned();
            let top_track = summary.top_tracks_rich.first().cloned();
            let a_img = top_artist.as_ref().and_then(|a| app.images.get_or_load(a.artwork_url.as_deref().unwrap_or("")));
            let t_img = top_track.as_ref().and_then(|t| app.images.get_or_load(t.artwork_url.as_deref().unwrap_or("")));

            let mut col_artists = div().flex_1().min_w_0().flex().flex_col().gap(px(6.0))
                .child(div().font_family(DISPLAY_FONT).text_size(px(10.0)).font_weight(FontWeight::BOLD).text_color(rgb(th.accent)).child(loc("Top artists", "Топ артисты")));
            for (i, a) in summary.top_artists_rich.iter().take(5).enumerate() {
                col_artists = col_artists.child(
                    div().w_full().flex().items_center().gap(px(6.0))
                        .child(div().w(px(12.0)).font_family(DISPLAY_FONT).text_size(px(10.0)).font_weight(FontWeight::BOLD).text_color(rgba_u8(255, 224, 92, if i == 0 { 255 } else { 190 })).child(format!("{}", i + 1)))
                        .child(div().flex_1().min_w_0().font_family(BODY_FONT).text_xs().font_weight(if i == 0 { FontWeight::BOLD } else { FontWeight::MEDIUM }).text_color(chalk).whitespace_nowrap().overflow_hidden().truncate().child(a.artist.clone())),
                );
            }

            let mut col_tracks = div().flex_1().min_w_0().flex().flex_col().gap(px(6.0))
                .child(div().font_family(DISPLAY_FONT).text_size(px(10.0)).font_weight(FontWeight::BOLD).text_color(rgb(th.accent)).child(loc("Top tracks", "Топ треки")));
            for (i, t) in summary.top_tracks_rich.iter().take(5).enumerate() {
                col_tracks = col_tracks.child(
                    div().w_full().flex().items_center().gap(px(6.0))
                        .child(div().w(px(12.0)).font_family(DISPLAY_FONT).text_size(px(10.0)).font_weight(FontWeight::BOLD).text_color(rgba_u8(255, 224, 92, if i == 0 { 255 } else { 190 })).child(format!("{}", i + 1)))
                        .child(div().flex_1().min_w_0().font_family(BODY_FONT).text_xs().font_weight(if i == 0 { FontWeight::BOLD } else { FontWeight::MEDIUM }).text_color(chalk).whitespace_nowrap().overflow_hidden().truncate().child(t.title.clone())),
                );
            }

            div()
                .flex_1().w_full().px(px(14.0)).flex().flex_col().justify_between().gap(px(10.0))
                .child(
                    div().flex_1().flex().flex_col().justify_center().gap(px(18.0))
                        // Clean side-by-side Artist circle + Track square (zero ugly overlap!)
                        .child(
                            div().w_full().flex().items_center().justify_center().gap(px(16.0))
                                .child(
                                    div().flex().flex_col().items_center().gap(px(6.0))
                                        .child(
                                            div().rounded(px(54.0)).shadow(vec![gpui::BoxShadow {
                                                color: rgba_u8(0, 0, 0, 120).into(),
                                                offset: point(px(0.0), px(12.0)),
                                                blur_radius: px(28.0),
                                                spread_radius: px(-2.0),
                                                inset: false,
                                            }])
                                            .child(artwork_box(a_img, 108.0, 54.0, pal)),
                                        )
                                        .child(div().font_family(BODY_FONT).text_size(px(10.0)).text_color(soft_white).child(loc("Artist #1", "Артист №1"))),
                                )
                                .child(
                                    div().flex().flex_col().items_center().gap(px(6.0))
                                        .child(
                                            div().rounded(px(14.0)).shadow(vec![gpui::BoxShadow {
                                                color: rgba_u8(0, 0, 0, 120).into(),
                                                offset: point(px(0.0), px(12.0)),
                                                blur_radius: px(28.0),
                                                spread_radius: px(-2.0),
                                                inset: false,
                                            }])
                                            .child(artwork_box(t_img, 108.0, 14.0, pal)),
                                        )
                                        .child(div().font_family(BODY_FONT).text_size(px(10.0)).text_color(soft_white).child(loc("Track #1", "Трек №1"))),
                                ),
                        )
                        .child(
                            div().flex().flex_col().items_center().gap(px(3.0))
                                .child(div().font_family(DISPLAY_FONT).text_size(px(22.0)).font_weight(FontWeight::BLACK).text_center().text_color(rgb(th.accent)).child(st_prof.title))
                                .child(div().font_family(BODY_FONT).text_xs().text_center().text_color(soft_white).child(format!("{} · {}", summary.user_display_name, st_prof.badge))),
                        )
                        .child(div().w_full().h(px(1.0)).bg(rgba_u8(255, 255, 255, 48)))
                        // Classic 2-column Wrapped summary: Top-5 Artists + Top-5 Tracks!
                        .child(div().w_full().flex().gap(px(16.0)).child(col_artists).child(col_tracks))
                        .child(div().w_full().h(px(1.0)).bg(rgba_u8(255, 255, 255, 48)))
                        .child(
                            div().w_full().flex().justify_between().items_center()
                                .child(
                                    div().flex().flex_col()
                                        .child(div().font_family(BODY_FONT).text_size(px(10.0)).text_color(soft_white).child(loc("Minutes", "Минут")))
                                        .child(div().font_family(DISPLAY_FONT).text_base().font_weight(FontWeight::BLACK).text_color(rgb(th.accent)).child(format_spaced(summary.total_minutes.max(1)))),
                                )
                                .child(
                                    div().flex().flex_col().items_center()
                                        .child(div().font_family(BODY_FONT).text_size(px(10.0)).text_color(soft_white).child(loc("Genre", "Жанр")))
                                        .child(div().font_family(DISPLAY_FONT).text_xs().font_weight(FontWeight::BOLD).text_color(chalk).child(summary.top_genre.clone())),
                                )
                                .child(
                                    div().flex().flex_col().items_end()
                                        .child(div().font_family(BODY_FONT).text_size(px(10.0)).text_color(soft_white).child(loc("Era / age", "Эпоха / возраст")))
                                        .child(div().font_family(DISPLAY_FONT).text_xs().font_weight(FontWeight::BOLD).text_color(chalk).child(format!("{} · {}", dominant_era_name(&summary), summary.listening_age))),
                                ),
                        ),
                )
                .child(
                    div().w_full().flex().justify_center().child(
                        div()
                            .id("rc_save_final")
                            .h(px(44.0)).px(px(28.0)).rounded(px(999.0)).bg(rgb(th.accent))
                            .cursor_pointer().hover(|s| s.opacity(0.92)).active(|s| s.opacity(0.76))
                            .flex().items_center().gap(px(8.0))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(path) = rfd::FileDialog::new()
                                    .set_file_name(format!("nimbus_year_{film_year}.png"))
                                    .add_filter("PNG Image", &["png"])
                                    .save_file()
                                {
                                    let req = build_slide_export_request(15, film_year, &sum_png, th.bg_a, false);
                                    this.hub.rt.spawn_blocking(move || {
                                        if let Ok(png) = render_quote_card_png(&req) {
                                            let _ = std::fs::write(&path, png);
                                        }
                                    });
                                    this.hub.push_toast_with_kind(rc_ui_core::hub::ToastKind::Save, loc("Year card saved", "Карта года сохранена"));
                                }
                                cx.notify();
                            }))
                            .child(icon_svg("icons/download.svg").size(px(15.0)).text_color(ink_on(th.accent)))
                            .child(div().font_family(DISPLAY_FONT).text_xs().font_weight(FontWeight::BOLD).text_color(ink_on(th.accent)).child(loc("Save PNG", "Сохранить PNG"))),
                    ),
                )
                .into_any_element()
        }
    };

    let prev_slot: AnyElement = if slide > 0 {
        icon_btn_smooth("rc_prev", "rc_prev", "icons/back.svg", 40.0, 15.0, chalk, chalk, glass_chip, glass_chip_hi, 0.08, anim_on, cx)
            .border_1().border_color(rim)
            .on_click(cx.listener(|_, _, _, cx| {
                recap_step_cmd(-1);
                cx.notify();
            }))
            .into_any_element()
    } else {
        div().w(px(40.0)).h(px(40.0)).flex_shrink_0().into_any_element()
    };
    let next_slot: AnyElement = if slide + 1 < SLIDE_COUNT {
        icon_btn_smooth("rc_next", "rc_next", "icons/forward.svg", 40.0, 15.0, chalk, chalk, glass_chip, glass_chip_hi, 0.08, anim_on, cx)
            .border_1().border_color(rim)
            .on_click(cx.listener(|_, _, _, cx| {
                recap_step_cmd(1);
                cx.notify();
            }))
            .into_any_element()
    } else {
        div().w(px(40.0)).h(px(40.0)).flex_shrink_0().into_any_element()
    };

    let card_mid_x = Rc::new(Cell::new(0.0_f32));
    let mid_probe = Rc::clone(&card_mid_x);
    let mid_click = Rc::clone(&card_mid_x);

    let card = div()
        .id("rc_stage_card")
        .relative()
        .w(px(card_w))
        .h(px(card_h))
        .rounded(px(CARD_RADIUS))
        .overflow_hidden()
        .border_1()
        .border_color(rim)
        .shadow(card_shadow)
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |_, ev: &gpui::MouseDownEvent, _, cx| {
                let mid = mid_click.get();
                let delta = if mid > 1.0 && f32::from(ev.position.x) < mid { -1 } else { 1 };
                recap_step_cmd(delta);
                cx.notify();
            }),
        )
        .child(div().absolute().inset_0().child(gpui::canvas(move |b, _, _| { mid_probe.set(f32::from(b.origin.x) + f32::from(b.size.width) * 0.5); }, |_, (), _, _| {}).size_full()))
        .child(render_recap_shader_backdrop(
            slide,
            clock_s,
            energy,
            slide_t,
            shader_param_a,
            dir,
            snap.state.is_active(),
            th,
            shader_enabled,
        ))
        .child(
            div()
                .relative()
                .size_full()
                .p(px(20.0))
                .flex()
                .flex_col()
                .justify_between()
                .child(top_chrome)
                .child(div().opacity(enter_t).flex_1().w_full().min_h_0().flex().flex_col().child(scene)),
        );

    let mut dots = div().flex().items_center().gap(px(5.0));
    for i in 0..SLIDE_COUNT {
        let active = i == slide;
        dots = dots.child(
            div()
                .id(("rc_dot", i))
                .w(px(if active { 22.0 } else { 5.0 }))
                .h(px(5.0))
                .rounded(px(3.0))
                .bg(if active { rgb(th.accent) } else { rgba_u8(255, 255, 255, 68) })
                .cursor_pointer()
                .active(|s| s.opacity(0.60))
                .on_click(cx.listener(move |_, _, _, cx| {
                    go_to_slide(i);
                    cx.notify();
                })),
        );
    }

    div()
        .size_full()
        .min_w_0()
        .overflow_hidden()
        .px(px(pad_x))
        .pt(px(72.0))
        .pb(px(28.0))
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(14.0))
        .child(div().flex().items_center().gap(px(22.0)).child(prev_slot).child(card).child(next_slot))
        .child(dots)
        .into_any_element()
}
