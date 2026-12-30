use crate::theme::{GpuiPalette, rgba_u8};
use chrono::Datelike;
use gpui::{AnyElement, Bounds, Corners, Path, PathBuilder, Rgba, canvas, div, fill, point, prelude::*, px, size};
use rc_ui_core::i18n::loc;
use std::cell::RefCell;
use std::f32::consts::TAU;
use std::time::{Duration, Instant};

struct CachedPinePaths {
    key: (i32, i32, i32, u32, bool),
    paths: [Option<Path>; 6],
}

thread_local! {
    static PINE_PATH_CACHE: RefCell<Option<CachedPinePaths>> = const { RefCell::new(None) };
}

/// Storage key used in SQLite settings alongside other UI preferences.
pub const SEASON_MODE_STORAGE_KEY: &str = "season_mode_v1";

/// Inclusive calendar range that supports year-wrapping intervals (e.g. Dec 15 – Jan 15).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CalendarRange {
    pub start_month: u32,
    pub start_day: u32,
    pub end_month: u32,
    pub end_day: u32,
}

impl CalendarRange {
    #[inline]
    pub const fn contains(self, month: u32, day: u32) -> bool {
        let cur = month * 100 + day;
        let start = self.start_month * 100 + self.start_day;
        let end = self.end_month * 100 + self.end_day;
        if start <= end {
            cur >= start && cur <= end
        } else {
            cur >= start || cur <= end
        }
    }
}

/// Maps a calendar window to an [`ActiveSeason`] when [`SeasonMode::Auto`] is selected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SeasonRule {
    pub season: ActiveSeason,
    pub range: CalendarRange,
}

/// Calendar ranges checked in order for [`SeasonMode::Auto`].
/// To enable future seasons (Spring / Summer / Autumn), add variants and append entries here.
pub const SEASON_RULES: &[SeasonRule] = &[
    SeasonRule {
        season: ActiveSeason::WinterNewYear,
        range: CalendarRange {
            start_month: 12,
            start_day: 15,
            end_month: 1,
            end_day: 15,
        },
    },
    // Future calendar slots:
    // SeasonRule { season: ActiveSeason::Spring, range: CalendarRange { start_month: 3, start_day: 1, end_month: 5, end_day: 31 } },
    // SeasonRule { season: ActiveSeason::Summer, range: CalendarRange { start_month: 6, start_day: 1, end_month: 8, end_day: 31 } },
    // SeasonRule { season: ActiveSeason::Autumn, range: CalendarRange { start_month: 9, start_day: 1, end_month: 11, end_day: 30 } },
];

/// User-configurable seasonal atmosphere mode.
/// New seasons can be appended here and to [`SeasonMode::ALL`] without reworking renderers or settings layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SeasonMode {
    #[default]
    Auto,
    Winter,
    // Future:
    // Spring,
    // Summer,
    // Autumn,
    Off,
}

impl SeasonMode {
    /// Ordered list used by the Settings UI switcher.
    pub const ALL: &'static [SeasonMode] = &[Self::Auto, Self::Winter, Self::Off];

    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => loc("Auto", "Авто"),
            Self::Winter => loc("Winter", "Зима"),
            Self::Off => loc("Off", "Выкл"),
        }
    }

    pub const fn storage_tag(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Winter => "winter",
            Self::Off => "off",
        }
    }

    pub fn from_storage_tag(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "winter" | "new_year" | "newyear" => Self::Winter,
            "off" | "disabled" | "none" => Self::Off,
            _ => Self::Auto,
        }
    }
}

/// Resolved visual season currently rendered across Nimbus.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ActiveSeason {
    #[default]
    None,
    WinterNewYear,
    // Future:
    // Spring,
    // Summer,
    // Autumn,
}

impl ActiveSeason {
    #[inline]
    pub const fn is_active(self) -> bool {
        !matches!(self, Self::None)
    }

    /// Quiet status caption displayed next to the Settings switcher.
    pub fn status_caption(self, mode: SeasonMode) -> &'static str {
        match (mode, self) {
            (SeasonMode::Off, _) => loc("Now: disabled", "Сейчас: отключено"),
            (SeasonMode::Winter, Self::WinterNewYear) => {
                loc("Now: New Year (forced)", "Сейчас: Новый год (вручную)")
            }
            (_, Self::WinterNewYear) => loc(
                "Now: New Year (Dec 15 - Jan 15)",
                "Сейчас: Новый год (15 дек - 15 янв)",
            ),
            (_, Self::None) => loc("Now: no effect", "Сейчас: без эффекта"),
        }
    }
}

/// Pure function mapping `(mode, month, day)` to the effective [`ActiveSeason`].
pub fn resolve_active_season(mode: SeasonMode, month: u32, day: u32) -> ActiveSeason {
    match mode {
        SeasonMode::Off => ActiveSeason::None,
        SeasonMode::Winter => ActiveSeason::WinterNewYear,
        SeasonMode::Auto => {
            if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
                return ActiveSeason::None;
            }
            for rule in SEASON_RULES {
                if rule.range.contains(month, day) {
                    return rule.season;
                }
            }
            ActiveSeason::None
        }
    }
}

/// Returns the current local `(month, day)` via cross-platform `chrono`.
pub fn current_local_month_day() -> (u32, u32) {
    let today = chrono::Local::now().date_naive();
    (today.month(), today.day())
}

/// Runtime animation state and cached calendar lookup for seasonal effects.
pub struct SeasonState {
    pub anim_time_s: f32,
    cached_month_day: (u32, u32),
    last_date_check: Instant,
}

impl Default for SeasonState {
    fn default() -> Self {
        Self::new()
    }
}

impl SeasonState {
    const DATE_REFRESH_INTERVAL: Duration = Duration::from_secs(60);

    pub fn new() -> Self {
        Self {
            anim_time_s: 0.0,
            cached_month_day: current_local_month_day(),
            last_date_check: Instant::now(),
        }
    }

    /// Resolves the active season, refreshing today's local date at most once per minute.
    pub fn active_season(&mut self, mode: SeasonMode) -> ActiveSeason {
        if self.last_date_check.elapsed() >= Self::DATE_REFRESH_INTERVAL {
            self.cached_month_day = current_local_month_day();
            self.last_date_check = Instant::now();
        }
        let (month, day) = self.cached_month_day;
        resolve_active_season(mode, month, day)
    }

    /// Fast read-only resolution using the last cached local date (safe inside sub-views).
    #[inline]
    pub fn cached_active_season(&self, mode: SeasonMode) -> ActiveSeason {
        let (month, day) = self.cached_month_day;
        resolve_active_season(mode, month, day)
    }

    /// Advances the seasonal animation clock using an already-clamped frame delta (`<= 0.05s`).
    #[inline]
    pub fn step(&mut self, dt_s: f32, active: ActiveSeason) {
        if !active.is_active() {
            return;
        }
        let dt = dt_s.clamp(0.0, 0.05);
        self.anim_time_s = (self.anim_time_s + dt).rem_euclid(3600.0);
    }

    /// Forces an immediate calendar re-check (e.g. when user switches modes in Settings).
    pub fn refresh_date(&mut self) {
        self.cached_month_day = current_local_month_day();
        self.last_date_check = Instant::now();
    }
}

/// Single entry point for the full-window non-interactive seasonal backdrop layer.
/// Never registers hitboxes, ids, mouse handlers, or focus handles so clicks, hover,
/// scroll, and overlays pass through untouched.
pub fn render_season_backdrop(
    active: ActiveSeason,
    time_s: f32,
    pal: &GpuiPalette,
) -> Option<AnyElement> {
    match active {
        ActiveSeason::None => None,
        ActiveSeason::WinterNewYear => Some(render_winter_snowfall(time_s, pal.is_light)),
    }
}

/// Single entry point for the seasonal decorative accent on the "My Wave" hero card.
/// Completely non-interactive (no ids, hitboxes, or pointer handlers) so the headline
/// and controls remain fully clickable and unobstructed at every window width.
pub fn render_season_wave_accent(
    active: ActiveSeason,
    time_s: f32,
    pal: &GpuiPalette,
) -> Option<AnyElement> {
    match active {
        ActiveSeason::None => None,
        ActiveSeason::WinterNewYear => Some(render_winter_pine_branch(time_s, pal.is_light)),
    }
}

// ---------------------------------------------------------------------------
// Winter / New Year procedural visuals
// ---------------------------------------------------------------------------

const SNOWFLAKE_COUNT: usize = 32;

#[derive(Clone, Copy)]
struct SnowflakeSpec {
    x_norm: f32,
    y_norm: f32,
    radius_px: f32,
    speed_y: f32,
    sway_amp: f32,
    sway_freq: f32,
    sway_phase: f32,
    alpha_mul: f32,
    has_halo: bool,
}

#[inline]
const fn hash_u32(mut x: u32) -> u32 {
    x ^= x >> 16;
    x = x.wrapping_mul(0x7feb_352d);
    x ^= x >> 15;
    x = x.wrapping_mul(0x846c_a68b);
    x ^= x >> 16;
    x
}

#[inline]
const fn hash_01(seed: u32) -> f32 {
    (hash_u32(seed) & 0x00ff_ffff) as f32 / 16_777_215.0
}

const fn build_snowflakes() -> [SnowflakeSpec; SNOWFLAKE_COUNT] {
    let mut out = [SnowflakeSpec {
        x_norm: 0.0,
        y_norm: 0.0,
        radius_px: 1.5,
        speed_y: 20.0,
        sway_amp: 10.0,
        sway_freq: 0.5,
        sway_phase: 0.0,
        alpha_mul: 0.5,
        has_halo: false,
    }; SNOWFLAKE_COUNT];

    let mut i = 0usize;
    while i < SNOWFLAKE_COUNT {
        let s = (i as u32).wrapping_mul(97).wrapping_add(13);
        let stratum = (i as f32 + 0.15 + hash_01(s) * 0.70) / SNOWFLAKE_COUNT as f32;
        let depth = hash_01(s + 2); // 0 = far/tiny/slow, 1 = nearer/soft/faster
        out[i] = SnowflakeSpec {
            x_norm: stratum,
            y_norm: hash_01(s + 1),
            radius_px: 1.05 + depth * 1.65,
            speed_y: 12.0 + depth * 22.0,
            sway_amp: 6.0 + hash_01(s + 3) * 14.0,
            sway_freq: 0.34 + hash_01(s + 4) * 0.52,
            sway_phase: hash_01(s + 5) * TAU,
            alpha_mul: 0.38 + depth * 0.62,
            has_halo: depth > 0.72,
        };
        i += 1;
    }
    out
}

const SNOWFLAKES: [SnowflakeSpec; SNOWFLAKE_COUNT] = build_snowflakes();

fn render_winter_snowfall(time_s: f32, is_light: bool) -> AnyElement {
    // Separate tasteful palette for dark vs light themes so flakes read softly without hurting contrast.
    let (r, g, b, max_alpha) = if is_light {
        (108_u8, 130_u8, 168_u8, 0.25_f32)
    } else {
        (234_u8, 243_u8, 255_u8, 0.27_f32)
    };

    div()
        .absolute()
        .inset_0()
        .overflow_hidden()
        .child(
            canvas(
                move |_, _, _| (),
                move |bounds, (), window, _| {
                    let ox = f32::from(bounds.origin.x);
                    let oy = f32::from(bounds.origin.y);
                    let w = f32::from(bounds.size.width).max(1.0);
                    let h = f32::from(bounds.size.height).max(1.0);
                    let wrap_h = h + 16.0;

                    for f in &SNOWFLAKES {
                        let y_local = (f.y_norm * wrap_h + time_s * f.speed_y).rem_euclid(wrap_h) - 8.0;
                        let sway = (time_s * f.sway_freq + f.sway_phase).sin() * f.sway_amp;
                        let x_local = (f.x_norm * w + sway).rem_euclid(w);

                        // Soft fade near very top and bottom edges to avoid abrupt pop-in/out.
                        let edge_fade = (y_local / 28.0)
                            .clamp(0.0, 1.0)
                            .min(((h - y_local) / 36.0).clamp(0.0, 1.0));
                        let alpha = (max_alpha * f.alpha_mul * edge_fade).clamp(0.0, 1.0);
                        if alpha <= 0.01 {
                            continue;
                        }

                        let px_x = ox + x_local;
                        let px_y = oy + y_local;

                        if f.has_halo {
                            let hr = f.radius_px * 2.05;
                            let halo_a = (alpha * 0.24 * 255.0).round() as u8;
                            if halo_a > 1 {
                                let mut halo = fill(
                                    Bounds::new(
                                        point(px(px_x - hr), px(px_y - hr)),
                                        size(px(hr * 2.0), px(hr * 2.0)),
                                    ),
                                    rgba_u8(r, g, b, halo_a),
                                );
                                halo.corner_radii = Corners::all(px(hr));
                                window.paint_quad(halo);
                            }
                        }

                        let core_a = (alpha * 255.0).round() as u8;
                        if core_a > 1 {
                            let rad = f.radius_px;
                            let mut dot = fill(
                                Bounds::new(
                                    point(px(px_x - rad), px(px_y - rad)),
                                    size(px(rad * 2.0), px(rad * 2.0)),
                                ),
                                rgba_u8(r, g, b, core_a),
                            );
                            dot.corner_radii = Corners::all(px(rad));
                            window.paint_quad(dot);
                        }
                    }
                },
            )
            .size_full(),
        )
        .into_any_element()
}

#[inline]
fn cubic_bezier(p0: (f32, f32), p1: (f32, f32), p2: (f32, f32), p3: (f32, f32), t: f32) -> (f32, f32) {
    let u = 1.0 - t;
    let uu = u * u;
    let tt = t * t;
    let uuu = uu * u;
    let ttt = tt * t;
    let x = uuu * p0.0 + 3.0 * uu * t * p1.0 + 3.0 * u * tt * p2.0 + ttt * p3.0;
    let y = uuu * p0.1 + 3.0 * uu * t * p1.1 + 3.0 * u * tt * p2.1 + ttt * p3.1;
    (x, y)
}

/// Handcrafted full-width dual lush spruce garland with a clearly wrapped glowing fairy-light
/// strand, tiny glass ornaments (baubles), delicate frost dusting, and a crimson-and-gold velvet
/// ribbon bow meeting at top center. Batched strokes + GPU bokeh keep it silky smooth.
fn render_winter_pine_branch(time_s: f32, is_light: bool) -> AnyElement {
    let bark_col = if is_light {
        rgba_u8(66, 46, 34, 245)
    } else {
        rgba_u8(50, 34, 24, 248)
    };
    let needle_deep = if is_light {
        rgba_u8(12, 46, 34, 242)
    } else {
        rgba_u8(10, 38, 28, 246)
    };
    let needle_mid = if is_light {
        rgba_u8(28, 92, 66, 232)
    } else {
        rgba_u8(26, 86, 62, 236)
    };
    let needle_bright = if is_light {
        rgba_u8(62, 134, 98, 210)
    } else {
        rgba_u8(56, 128, 94, 210)
    };
    let needle_frost = if is_light {
        rgba_u8(205, 224, 226, 195)
    } else {
        rgba_u8(186, 216, 212, 180)
    };
    let shadow_col = rgba_u8(4, 9, 10, if is_light { 42 } else { 88 });
    // Clearly visible warm gold/copper fairy-light cord wrapped across the front of the evergreen
    let cord_col = rgba_u8(216, 174, 106, 168);
    let socket_col = rgba_u8(42, 34, 24, 242);
    let bow_dark = rgba_u8(116, 18, 32, 248);
    let bow_mid = rgba_u8(178, 30, 48, 252);
    let bow_gold = rgba_u8(236, 198, 120, 215);

    // Rich festive-yet-refined palette: warm golds + soft pearl + subtle ruby fairy bulbs
    let bulb_palette: [(u8, u8, u8); 4] = [
        (255, 218, 132), // warm golden amber
        (255, 242, 206), // candlelight ivory
        (255, 184, 96),  // honey gold
        (255, 128, 132), // soft festive ruby glow
    ];

    div()
        .absolute()
        .inset_0()
        .overflow_hidden()
        .child(
            canvas(
                move |_, _, _| (),
                move |bounds, (), window, _| {
                    let ox = f32::from(bounds.origin.x);
                    let oy = f32::from(bounds.origin.y);
                    let w = f32::from(bounds.size.width).max(1.0);
                    if w < 260.0 {
                        return;
                    }

                    // Quantize slow breeze sway to 24 Hz so 144-240 FPS frames reuse cached
                    // stroked paths instead of re-tessellating ~500 pine needles every 4 ms.
                    let sway_bucket = (time_s * 24.0).floor() as u32;
                    let sway_t = sway_bucket as f32 / 24.0;
                    let mid_x = w * 0.5;
                    let clasp_x = mid_x;
                    let clasp_y = 20.0_f32 + (sway_t * 0.95).sin() * 1.4;
                    let swag_depth = (w * 0.048).clamp(36.0, 56.0);

                    // Dynamic graceful breeze sway (kept smooth & lively per user feedback!)
                    let wing_pt = |side: f32, t: f32| -> (f32, f32) {
                        let edge_x = if side < 0.0 { -12.0 } else { w + 12.0 };
                        let p0 = (edge_x, 8.0);
                        let p1 = (
                            if side < 0.0 { w * 0.16 } else { w * 0.84 },
                            swag_depth + 12.0,
                        );
                        let p2 = (
                            if side < 0.0 { w * 0.34 } else { w * 0.66 },
                            swag_depth * 0.58 + 8.0,
                        );
                        let p3 = (clasp_x, clasp_y);
                        let (mut bx, mut by) = cubic_bezier(p0, p1, p2, p3, t);
                        let env = (t * std::f32::consts::PI).sin();
                        let phase = if side < 0.0 { 0.0 } else { 1.35 };
                        let sway_y = (sway_t * 1.35 + t * 2.4 + phase).sin() * (5.2 * env)
                            + (sway_t * 0.78 + phase).sin() * (2.0 * env);
                        let sway_x = (sway_t * 0.95 + t * 1.8 + phase).sin() * (2.8 * env);
                        bx += sway_x;
                        by += sway_y;
                        (ox + bx, oy + by)
                    };

                    let wing_tan = |side: f32, t: f32| -> (f32, f32) {
                        let dt = 0.024;
                        let a = wing_pt(side, (t - dt).max(0.0));
                        let b = wing_pt(side, (t + dt).min(1.0));
                        let dx = b.0 - a.0;
                        let dy = b.1 - a.1;
                        let len = (dx * dx + dy * dy).sqrt().max(1e-4);
                        (dx / len, dy / len)
                    };

                    // Lush corner drapes framing left & right top rounded edges
                    let sprig_pt = |side: f32, t: f32| -> (f32, f32) {
                        let edge_x = if side < 0.0 { -4.0 } else { w + 4.0 };
                        let p0 = (edge_x, 12.0);
                        let p1 = (edge_x - side * 18.0, 38.0);
                        let p2 = (edge_x - side * 28.0, 66.0);
                        let p3 = (edge_x - side * 14.0, 88.0);
                        let (mut bx, mut by) = cubic_bezier(p0, p1, p2, p3, t);
                        bx += (sway_t * 1.18 + if side < 0.0 { 0.6 } else { 2.0 }).sin() * (4.0 * t);
                        by += (sway_t * 1.65 + t).cos() * (1.2 * t);
                        (ox + bx, oy + by)
                    };

                    let cache_key = (
                        ox.round() as i32,
                        oy.round() as i32,
                        w.round() as i32,
                        sway_bucket,
                        is_light,
                    );
                    let cached_paths: Option<[Option<Path>; 6]> =
                        PINE_PATH_CACHE.with(|cell| {
                            cell.borrow()
                                .as_ref()
                                .filter(|c| c.key == cache_key)
                                .map(|c| c.paths.clone())
                        });

                    let paths_to_paint = if let Some(hit) = cached_paths {
                        hit
                    } else {
                        // Soft dark volume backing behind greenery so the garland silhouette feels lush & 3D
                        let mut shadow_pb = PathBuilder::stroke(px(24.0));
                        let mut deep_pb = PathBuilder::stroke(px(1.55));
                        let mut mid_pb = PathBuilder::stroke(px(1.15));
                    let mut bright_pb = PathBuilder::stroke(px(0.95));
                    let mut frost_pb = PathBuilder::stroke(px(0.75));
                    let mut bark_pb = PathBuilder::stroke(px(2.8));

                    let add_full_bough = |sample_pt: &dyn Fn(f32) -> (f32, f32),
                                          sample_tan: &dyn Fn(f32) -> (f32, f32),
                                          tufts: usize,
                                          base_len: f32,
                                          seed: u32,
                                          shadow_pb: &mut PathBuilder,
                                          deep_pb: &mut PathBuilder,
                                          mid_pb: &mut PathBuilder,
                                          bright_pb: &mut PathBuilder,
                                          frost_pb: &mut PathBuilder,
                                          bark_pb: &mut PathBuilder| {
                        let stem_segs = 22usize;
                        for i in 0..=stem_segs {
                            let t = i as f32 / stem_segs as f32;
                            let (px0, py0) = sample_pt(t);
                            if i == 0 {
                                bark_pb.move_to(point(px(px0), px(py0)));
                                shadow_pb.move_to(point(px(px0), px(py0 + 5.0)));
                            } else {
                                bark_pb.line_to(point(px(px0), px(py0)));
                                shadow_pb.line_to(point(px(px0), px(py0 + 5.0)));
                            }
                        }

                        // Dense chevron spruce fans (3 feathery needles per side per tuft = real lush evergreen!)
                        for i in 1..tufts {
                            let t = i as f32 / tufts as f32;
                            let (bx, by) = sample_pt(t);
                            let (tx, ty) = sample_tan(t);
                            let tang = ty.atan2(tx);
                            let fullness = 0.76 + 0.36 * (1.0 - (t - 0.36).abs().min(0.75));

                            for side_n in [-1.0_f32, 1.0_f32] {
                                for k in 0..3u32 {
                                    let s = seed
                                        .wrapping_add((i as u32).wrapping_mul(53))
                                        .wrapping_add(if side_n > 0.0 { 19 } else { 0 })
                                        .wrapping_add(k * 11);
                                    let fan = 0.36 + k as f32 * 0.28 + hash_01(s) * 0.16;
                                    let ang = tang + side_n * fan + (hash_01(s + 1) - 0.5) * 0.12;
                                    let len = base_len * fullness * (0.76 + hash_01(s + 2) * 0.46);
                                    let mx = bx + ang.cos() * len * 0.54;
                                    let my = by + ang.sin() * len * 0.54 + 0.9;
                                    let ex = bx + (ang + side_n * 0.09).cos() * len;
                                    let ey = by + (ang + side_n * 0.09).sin() * len + 2.2;

                                    match k {
                                        0 => {
                                            deep_pb.move_to(point(px(bx), px(by)));
                                            deep_pb.line_to(point(px(mx), px(my)));
                                            deep_pb.line_to(point(px(ex), px(ey)));
                                        }
                                        1 => {
                                            mid_pb.move_to(point(px(bx), px(by)));
                                            mid_pb.line_to(point(px(mx), px(my)));
                                            mid_pb.line_to(point(px(ex), px(ey)));
                                        }
                                        _ => {
                                            bright_pb.move_to(point(px(bx), px(by)));
                                            bright_pb.line_to(point(px(mx), px(my)));
                                            bright_pb.line_to(point(px(ex), px(ey)));
                                        }
                                    }

                                    // Crisp frosted needle tips along outer upper silhouette
                                    if k >= 1 && hash_01(s + 3) > (if ang.sin() < 0.20 { 0.36 } else { 0.68 }) {
                                        frost_pb.move_to(point(px(mx), px(my)));
                                        frost_pb.line_to(point(px(ex), px(ey)));
                                    }
                                }
                            }
                        }
                    };

                    let main_tufts = ((w * 0.072).round() as usize).clamp(22, 46);
                    for &side in &[-1.0_f32, 1.0_f32] {
                        let seed_base = if side < 0.0 { 101 } else { 509 };
                        add_full_bough(
                            &|t| wing_pt(side, t),
                            &|t| wing_tan(side, t),
                            main_tufts,
                            21.5,
                            seed_base,
                            &mut shadow_pb,
                            &mut deep_pb,
                            &mut mid_pb,
                            &mut bright_pb,
                            &mut frost_pb,
                            &mut bark_pb,
                        );
                        add_full_bough(
                            &|t| sprig_pt(side, t),
                            &|t| {
                                let a = sprig_pt(side, (t - 0.04).max(0.0));
                                let b = sprig_pt(side, (t + 0.04).min(1.0));
                                let dx = b.0 - a.0;
                                let dy = b.1 - a.1;
                                let l = (dx * dx + dy * dy).sqrt().max(1e-4);
                                (dx / l, dy / l)
                            },
                            11,
                            14.0,
                            seed_base + 77,
                            &mut shadow_pb,
                            &mut deep_pb,
                            &mut mid_pb,
                            &mut bright_pb,
                            &mut frost_pb,
                            &mut bark_pb,
                        );
                    }

                    let built: [Option<Path>; 6] = [
                        shadow_pb.build().ok(),
                        deep_pb.build().ok(),
                        mid_pb.build().ok(),
                        bright_pb.build().ok(),
                        bark_pb.build().ok(),
                        frost_pb.build().ok(),
                    ];
                    PINE_PATH_CACHE.with(|cell| {
                        *cell.borrow_mut() = Some(CachedPinePaths {
                            key: cache_key,
                            paths: built.clone(),
                        });
                    });
                    built
                    };

                    let palette: [Rgba; 6] = [
                        shadow_col,
                        needle_deep,
                        needle_mid,
                        needle_bright,
                        bark_col,
                        needle_frost,
                    ];
                    for (path_opt, col) in paths_to_paint.into_iter().zip(palette) {
                        if let Some(p) = path_opt {
                            window.paint_path(p, col);
                        }
                    }

                    // Delicate frost dusting scattered softly over upper pine crests
                    for &side in &[-1.0_f32, 1.0_f32] {
                        let s_base = if side < 0.0 { 701_u32 } else { 919_u32 };
                        for i in 0..38usize {
                            let s = s_base.wrapping_add((i as u32).wrapping_mul(31));
                            let t = 0.03 + (i as f32 / 38.0) * 0.92;
                            let (bx, by) = wing_pt(side, t);
                            let jx = (hash_01(s) - 0.5) * 14.0;
                            let jy = -5.0 - hash_01(s + 1) * 9.5;
                            let rad = 0.9 + hash_01(s + 2) * 1.75;
                            let alpha = (115.0 + hash_01(s + 3) * 110.0) as u8;
                            let mut q = fill(
                                Bounds::new(
                                    point(px(bx + jx - rad), px(by + jy - rad * 0.7)),
                                    size(px(rad * 2.0), px(rad * 1.4)),
                                ),
                                rgba_u8(246, 251, 255, alpha),
                            );
                            q.corner_radii = Corners::all(px(rad));
                            window.paint_quad(q);
                        }
                    }

                    // 4 small glossy festive baubles nestled naturally into the spruce swags
                    for &(side, t, col, spec) in &[
                        (-1.0_f32, 0.24_f32, rgba_u8(196, 44, 58, 250), rgba_u8(255, 224, 224, 220)),
                        (-1.0, 0.62, rgba_u8(226, 178, 86, 250), rgba_u8(255, 248, 220, 230)),
                        (1.0, 0.26, rgba_u8(226, 178, 86, 250), rgba_u8(255, 248, 220, 230)),
                        (1.0, 0.64, rgba_u8(196, 44, 58, 250), rgba_u8(255, 224, 224, 220)),
                    ] {
                        let (bx, by) = wing_pt(side, t);
                        let swing = (time_s * 1.55 + side * 0.8 + t * 2.5).sin() * 2.2;
                        let ox_b = bx + swing;
                        let oy_b = by + 13.5;

                        // Tiny gold hanging cap + cord
                        let mut cord = PathBuilder::stroke(px(0.8));
                        cord.move_to(point(px(bx), px(by + 2.0)));
                        cord.line_to(point(px(ox_b), px(oy_b - 5.2)));
                        if let Ok(p) = cord.build() {
                            window.paint_path(p, bow_gold);
                        }
                        let mut cap = fill(
                            Bounds::new(point(px(ox_b - 2.2), px(oy_b - 6.6)), size(px(4.4), px(2.6))),
                            bow_gold,
                        );
                        cap.corner_radii = Corners::all(px(1.0));
                        window.paint_quad(cap);

                        // Bauble shadow
                        let r = 5.4;
                        let mut sh = fill(
                            Bounds::new(point(px(ox_b - r + 0.8), px(oy_b - r + 1.8)), size(px(r * 2.0), px(r * 2.0))),
                            rgba_u8(0, 0, 0, 88),
                        );
                        sh.corner_radii = Corners::all(px(r));
                        window.paint_quad(sh);

                        // Glossy bauble sphere
                        let mut ball = fill(
                            Bounds::new(point(px(ox_b - r), px(oy_b - r)), size(px(r * 2.0), px(r * 2.0))),
                            col,
                        );
                        ball.corner_radii = Corners::all(px(r));
                        window.paint_quad(ball);

                        // Curved specular highlight dot
                        let mut hl = fill(
                            Bounds::new(point(px(ox_b - 2.8), px(oy_b - 3.0)), size(px(2.6), px(2.2))),
                            spec,
                        );
                        hl.corner_radii = Corners::all(px(1.3));
                        window.paint_quad(hl);
                    }

                    // UNMISTAKABLE glowing copper fairy-light strand coiled across & draping below the garland
                    let mut wire_pb = PathBuilder::stroke(px(1.15));
                    let mut bulbs: Vec<(f32, f32, f32)> = Vec::with_capacity(16);
                    for &side in &[-1.0_f32, 1.0_f32] {
                        let segs = 40usize;
                        for k in 0..=segs {
                            let u = k as f32 / segs as f32;
                            let t = 0.04 + u * 0.90;
                            let (bx, by) = wing_pt(side, t);
                            // Graceful spiraling wrap around the spruce bough (2.5 visible loops per wing!)
                            let wrap_phase = u * std::f32::consts::PI * 5.0;
                            let wave_y = wrap_phase.sin() * 14.5 + 3.0;
                            let wx = bx;
                            let wy = by + wave_y;
                            if k == 0 {
                                wire_pb.move_to(point(px(wx), px(wy)));
                            } else {
                                wire_pb.line_to(point(px(wx), px(wy)));
                            }
                        }
                        // Place 8 prominent glowing fairy bulbs directly along the coiled strand per wing (16 total!)
                        for i in 0..8usize {
                            let u = (i as f32 + 0.35) / 8.0;
                            let t = 0.04 + u * 0.90;
                            let (bx, by) = wing_pt(side, t);
                            let wrap_phase = u * std::f32::consts::PI * 5.0;
                            let wave_y = wrap_phase.sin() * 14.5 + 3.0;
                            bulbs.push((bx, by + wave_y, side * 1.2 + i as f32 * 0.95));
                        }
                    }
                    if let Ok(path) = wire_pb.build() {
                        window.paint_path(path, cord_col);
                    }

                    // 16 bright warm & subtle ruby fairy bulbs with silky 4-layer GPU bokeh bloom
                    for (i, (bx, by, ph)) in bulbs.into_iter().enumerate() {
                        let swing = (time_s * 1.9 + ph).sin() * 1.2;
                        let gx = bx + swing;
                        let gy = by + 2.8;

                        // Tiny socket collar right on the wire
                        let mut sock = fill(
                            Bounds::new(point(px(bx - 1.3), px(by - 0.8)), size(px(2.6), px(2.8))),
                            socket_col,
                        );
                        sock.corner_radii = Corners::all(px(0.8));
                        window.paint_quad(sock);

                        // Lively warm candlelight twinkle
                        let s1 = 0.5 + 0.5 * (time_s * (1.35 + (i % 3) as f32 * 0.34) + ph).sin();
                        let s2 = 0.5 + 0.5 * (time_s * (2.75 + (i % 2) as f32 * 0.42) + ph * 1.6).cos();
                        let glow = (0.48 + 0.52 * (s1 * 0.7 + s2 * 0.3)).powf(1.15);
                        let (br, bg, bb) = bulb_palette[i % bulb_palette.len()];

                        for &(rad, alpha_k) in &[
                            (22.0_f32, 0.055_f32),
                            (13.0, 0.11),
                            (7.2, 0.24),
                            (4.2, 0.46),
                        ] {
                            let r = rad * (0.90 + 0.20 * glow);
                            let a = (alpha_k * glow * 255.0).round().clamp(0.0, 255.0) as u8;
                            if a > 1 {
                                let mut q = fill(
                                    Bounds::new(
                                        point(px(gx - r), px(gy - r)),
                                        size(px(r * 2.0), px(r * 2.0)),
                                    ),
                                    rgba_u8(br, bg, bb, a),
                                );
                                q.corner_radii = Corners::all(px(r));
                                window.paint_quad(q);
                            }
                        }

                        // Crisp glowing teardrop bulb glass + incandescent filament pinpoint
                        let gr = 2.65;
                        let mut glass = fill(
                            Bounds::new(
                                point(px(gx - gr), px(gy - gr * 1.1)),
                                size(px(gr * 2.0), px(gr * 2.2)),
                            ),
                            rgba_u8(br, bg, bb, (200.0 + 55.0 * glow) as u8),
                        );
                        glass.corner_radii = Corners::all(px(gr));
                        window.paint_quad(glass);

                        let cr = 1.25;
                        let mut core = fill(
                            Bounds::new(
                                point(px(gx - cr), px(gy - cr - 0.3)),
                                size(px(cr * 2.0), px(cr * 2.0)),
                            ),
                            rgba_u8(255, 254, 246, (215.0 + 40.0 * glow) as u8),
                        );
                        core.corner_radii = Corners::all(px(cr));
                        window.paint_quad(core);
                    }

                    // Rich crimson velvet bow with golden edge trim at top center clasp
                    let cx_p = ox + clasp_x;
                    let cy_p = oy + clasp_y;
                    let tail_sway = (time_s * 1.45).sin() * 3.0;

                    for &ts in &[-1.0_f32, 1.0_f32] {
                        let mut tail = PathBuilder::fill();
                        tail.move_to(point(px(cx_p + ts * 2.0), px(cy_p + 2.0)));
                        tail.line_to(point(px(cx_p + ts * 12.5 + tail_sway), px(cy_p + 24.5)));
                        tail.line_to(point(px(cx_p + ts * 6.8 + tail_sway * 0.8), px(cy_p + 20.0)));
                        tail.line_to(point(px(cx_p + ts * 2.6 + tail_sway * 0.6), px(cy_p + 25.5)));
                        tail.line_to(point(px(cx_p - ts * 1.0), px(cy_p + 3.0)));
                        tail.close();
                        if let Ok(p) = tail.build() {
                            window.paint_path(p, bow_dark);
                        }
                        let mut trim = PathBuilder::stroke(px(0.95));
                        trim.move_to(point(px(cx_p + ts * 2.0), px(cy_p + 2.0)));
                        trim.line_to(point(px(cx_p + ts * 12.5 + tail_sway), px(cy_p + 24.5)));
                        if let Ok(p) = trim.build() {
                            window.paint_path(p, bow_gold);
                        }
                    }

                    for &ls in &[-1.0_f32, 1.0_f32] {
                        let mut loop_pb = PathBuilder::fill();
                        loop_pb.move_to(point(px(cx_p), px(cy_p)));
                        loop_pb.line_to(point(px(cx_p + ls * 14.5), px(cy_p - 9.5)));
                        loop_pb.line_to(point(px(cx_p + ls * 20.5), px(cy_p - 2.0)));
                        loop_pb.line_to(point(px(cx_p + ls * 16.0), px(cy_p + 6.8)));
                        loop_pb.line_to(point(px(cx_p), px(cy_p + 2.5)));
                        loop_pb.close();
                        if let Ok(p) = loop_pb.build() {
                            window.paint_path(p, bow_mid);
                        }
                        let mut rim = PathBuilder::stroke(px(1.0));
                        rim.move_to(point(px(cx_p + ls * 2.5), px(cy_p - 1.5)));
                        rim.line_to(point(px(cx_p + ls * 14.5), px(cy_p - 8.2)));
                        rim.line_to(point(px(cx_p + ls * 19.6), px(cy_p - 2.0)));
                        if let Ok(p) = rim.build() {
                            window.paint_path(p, bow_gold);
                        }
                    }

                    let mut knot = fill(
                        Bounds::new(point(px(cx_p - 4.6), px(cy_p - 3.9)), size(px(9.2), px(8.2))),
                        bow_dark,
                    );
                    knot.corner_radii = Corners::all(px(3.2));
                    window.paint_quad(knot);

                    for &(dx, dy, r) in &[
                        (-5.5_f32, 6.2_f32, 2.5_f32),
                        (5.2, 5.8, 2.3),
                        (0.0, 9.0, 2.6),
                    ] {
                        let mut berry = fill(
                            Bounds::new(
                                point(px(cx_p + dx - r), px(cy_p + dy - r)),
                                size(px(r * 2.0), px(r * 2.0)),
                            ),
                            rgba_u8(204, 28, 48, 252),
                        );
                        berry.corner_radii = Corners::all(px(r));
                        window.paint_quad(berry);
                        let mut spec = fill(
                            Bounds::new(
                                point(px(cx_p + dx - r * 0.45), px(cy_p + dy - r * 0.55)),
                                size(px(1.5), px(1.5)),
                            ),
                            rgba_u8(255, 228, 228, 220),
                        );
                        spec.corner_radii = Corners::all(px(0.75));
                        window.paint_quad(spec);
                    }
                },
            )
            .size_full(),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_auto_boundary_dates() {
        assert_eq!(
            resolve_active_season(SeasonMode::Auto, 12, 14),
            ActiveSeason::None
        );
        assert_eq!(
            resolve_active_season(SeasonMode::Auto, 12, 15),
            ActiveSeason::WinterNewYear
        );
        assert_eq!(
            resolve_active_season(SeasonMode::Auto, 12, 31),
            ActiveSeason::WinterNewYear
        );
        assert_eq!(
            resolve_active_season(SeasonMode::Auto, 1, 15),
            ActiveSeason::WinterNewYear
        );
        assert_eq!(
            resolve_active_season(SeasonMode::Auto, 1, 16),
            ActiveSeason::None
        );
        assert_eq!(
            resolve_active_season(SeasonMode::Auto, 7, 20),
            ActiveSeason::None
        );
    }

    #[test]
    fn resolve_manual_modes_override_calendar() {
        assert_eq!(
            resolve_active_season(SeasonMode::Winter, 7, 20),
            ActiveSeason::WinterNewYear
        );
        assert_eq!(
            resolve_active_season(SeasonMode::Winter, 12, 14),
            ActiveSeason::WinterNewYear
        );
        assert_eq!(
            resolve_active_season(SeasonMode::Off, 12, 28),
            ActiveSeason::None
        );
        assert_eq!(
            resolve_active_season(SeasonMode::Off, 1, 1),
            ActiveSeason::None
        );
    }

    #[test]
    fn resolve_auto_rejects_invalid_dates() {
        assert_eq!(
            resolve_active_season(SeasonMode::Auto, 0, 15),
            ActiveSeason::None
        );
        assert_eq!(
            resolve_active_season(SeasonMode::Auto, 13, 1),
            ActiveSeason::None
        );
        assert_eq!(
            resolve_active_season(SeasonMode::Auto, 12, 0),
            ActiveSeason::None
        );
        assert_eq!(
            resolve_active_season(SeasonMode::Auto, 1, 32),
            ActiveSeason::None
        );
    }

    #[test]
    fn storage_tag_round_trips_and_defaults_to_auto() {
        for &mode in SeasonMode::ALL {
            assert_eq!(SeasonMode::from_storage_tag(mode.storage_tag()), mode);
        }
        assert_eq!(SeasonMode::from_storage_tag("unknown"), SeasonMode::Auto);
        assert_eq!(SeasonMode::default(), SeasonMode::Auto);
    }
}
