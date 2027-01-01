pub mod auth;
pub mod overlays;
pub mod pages;
pub mod settings;
pub mod shell;

use crate::app::NimbusGpuiApp;
use crate::assets::icon_svg;
use crate::smooth_scroll::ScrollKey;
use crate::theme::{GpuiPalette, rgba_u8};
use gpui::{
    AnyElement, Bounds, Context, Corners, ElementId, FontWeight, Image, MouseButton,
    MouseDownEvent, Rgba, SharedString, div, fill, img, linear_color_stop, linear_gradient, point,
    prelude::*, px, size,
};
use rc_core::{Playlist, Track};
use rc_ui_core::anim::{AnimKind, AnimSlot};
use rc_ui_core::i18n::loc;
use rc_ui_core::theme::WaveStyle;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use parking_lot::Mutex;

#[derive(Clone, Copy, Debug)]
struct HoverEntry {
    raw: f32,
    target: f32,
    last: Instant,
    duration_s: f32,
}

fn hover_store() -> &'static Mutex<HashMap<u64, HoverEntry>> {
    static STORE: OnceLock<Mutex<HashMap<u64, HoverEntry>>> = OnceLock::new();
    STORE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Stable FNV-1a key for smooth button/pill hover interpolation.
#[inline]
pub fn hover_key(tag: &str, idx: usize) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for &b in tag.as_bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h ^= idx as u64;
    h = h.wrapping_mul(0x100000001b3);
    h
}

/// Stable FNV-1a key for a named button without an index.
#[inline]
pub fn hover_key_str(tag: &str) -> u64 {
    hover_key(tag, 0)
}

/// Updates the target hover state (`true` -> `1.0`, `false` -> `0.0`).
pub fn set_hover_state(key: u64, hovered: bool) {
    let now = Instant::now();
    let target = if hovered { 1.0 } else { 0.0 };
    let mut map = hover_store().lock();
    if let Some(entry) = map.get_mut(&key) {
        if (entry.target - target).abs() > 1e-4 {
            entry.target = target;
            entry.last = now;
        }
    } else if hovered {
        if map.len() > 512 {
            map.retain(|_, v| {
                ((v.raw - v.target).abs() > 0.002 && now.duration_since(v.last) < Duration::from_secs(2))
                    || (v.target > 0.5 && now.duration_since(v.last) < Duration::from_secs(5))
            });
        }
        map.insert(
            key,
            HoverEntry {
                raw: 0.0,
                target: 1.0,
                last: now,
                duration_s: 0.14,
            },
        );
    }
}

/// Advances and returns the hover progress in `0.0..=1.0` with crisp symmetric easing
/// (ease-out on BOTH hover-in and hover-out so buttons feel springy and never lag on exit).
pub fn hover_progress(key: u64, duration_ms: f32, animated: bool) -> f32 {
    let dur = (duration_ms * 0.001).clamp(0.06, 0.40);
    let now = Instant::now();
    let mut map = hover_store().lock();
    let Some(entry) = map.get_mut(&key) else {
        return 0.0;
    };
    entry.duration_s = dur;
    if !animated {
        entry.raw = entry.target;
        entry.last = now;
        let out = entry.raw;
        if out <= 0.001 && entry.target <= 0.001 {
            map.remove(&key);
        }
        return out;
    }
    let dt = now.duration_since(entry.last).as_secs_f32().clamp(0.0, 0.05);
    entry.last = now;
    // Critically crisp exponential damper: fast initial response on both enter & leave,
    // settles smoothly within ~duration_ms with zero sluggish tail or harsh snap.
    let tau = (dur * 0.30).max(0.022);
    let k = 1.0 - (-dt / tau).exp();
    entry.raw += (entry.target - entry.raw) * k;
    if (entry.raw - entry.target).abs() < 0.003 {
        entry.raw = entry.target;
    }
    let out = entry.raw.clamp(0.0, 1.0);
    if out <= 0.001 && entry.target <= 0.001 {
        map.remove(&key);
        return 0.0;
    }
    out
}

/// Returns `true` while any button hover interpolation is actively moving.
/// Hook this into `high_hz` in `app.rs` so hovers animate at full refresh rate even when paused.
/// Ignores orphaned entries whose elements were unmounted/scrolled off-screen (>450 ms stale).
pub fn has_active_hover_animations() -> bool {
    let now = Instant::now();
    let mut map = hover_store().lock();
    let mut active = false;
    map.retain(|_, e| {
        let moving = (e.raw - e.target).abs() > 0.002;
        if !moving {
            return e.target > 0.5 && now.duration_since(e.last) < Duration::from_secs(5);
        }
        if now.duration_since(e.last) < Duration::from_millis(450) {
            active = true;
            true
        } else {
            // Unmounted/scrolled-away hover entry: drop so it never latches high_hz forever.
            false
        }
    });
    active
}

/// Immediately clears all tracked hover states so buttons never stay visually stuck
/// after window blur, minimize/restore, or pointer exit outside the window.
pub fn clear_all_hover_states() {
    hover_store().lock().clear();
}

#[derive(Clone, Copy, Debug)]
struct PressPulse {
    started: Instant,
    duration_s: f32,
}

fn press_store() -> &'static Mutex<HashMap<u64, PressPulse>> {
    static STORE: OnceLock<Mutex<HashMap<u64, PressPulse>>> = OnceLock::new();
    STORE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Fires a crisp tactile press/state-swap impulse (~220ms) for a control button.
pub fn trigger_btn_press(key: u64) {
    let mut map = press_store().lock();
    if map.len() > 128 {
        let now = Instant::now();
        map.retain(|_, p| now.duration_since(p.started).as_secs_f32() < p.duration_s);
    }
    map.insert(
        key,
        PressPulse {
            started: Instant::now(),
            duration_s: 0.24,
        },
    );
}

/// Returns a smooth damped bounce envelope in `0.0..=1.0` (0 = idle, peaks early after click).
/// Useful for tactile scale-dip-and-pop (`1.0 - 0.14 * dip + 0.06 * pop`) and flash highlights.
pub fn btn_press_envelope(key: u64, animated: bool) -> (f32, f32) {
    if !animated {
        return (0.0, 0.0);
    }
    let mut map = press_store().lock();
    let Some(entry) = map.get(&key).copied() else {
        return (0.0, 0.0);
    };
    let t = entry.started.elapsed().as_secs_f32() / entry.duration_s;
    if t >= 1.0 {
        map.remove(&key);
        return (0.0, 0.0);
    }
    // `dip_pop`: negative first (crisp inward press), positive overshoot (springy rebound), settles to 0
    let decay = (1.0 - t).powi(2);
    let dip_pop = -(t * std::f32::consts::PI * 2.0).sin() * decay;
    // `flash`: quick bright ripple that fades smoothly to 0
    let flash = (1.0 - t).powi(3);
    (dip_pop, flash)
}

pub fn has_active_press_animations() -> bool {
    let now = Instant::now();
    let map = press_store().lock();
    map.values()
        .any(|p| now.duration_since(p.started).as_secs_f32() < p.duration_s)
}

#[derive(Clone, Copy, Debug)]
struct TabAnimEntry {
    last_value: u64,
    started: Option<Instant>,
}

fn tab_anim_store() -> &'static Mutex<HashMap<&'static str, TabAnimEntry>> {
    static STORE: OnceLock<Mutex<HashMap<&'static str, TabAnimEntry>>> = OnceLock::new();
    STORE.get_or_init(|| Mutex::new(HashMap::new()))
}

const TAB_ANIM_DURATION_S: f32 = 0.24;

/// Smoothly animates content entrance (`0.0 -> 1.0`, ease-out quint) whenever `current_value` changes.
/// Ideal for Library sub-tabs, Search tabs, Artist/Profile tabs, and artist profile switches.
/// Driven by wall-clock `started: Instant` so leaving a page mid-transition never latches `high_hz`.
pub fn tab_transition_progress(key: &'static str, current_value: u64, animated: bool) -> f32 {
    let now = Instant::now();
    let mut map = tab_anim_store().lock();
    let entry = map.entry(key).or_insert(TabAnimEntry {
        last_value: current_value,
        started: animated.then_some(now),
    });
    if entry.last_value != current_value {
        entry.last_value = current_value;
        entry.started = animated.then_some(now);
    } else if !animated {
        entry.started = None;
    }
    let raw = match entry.started {
        Some(started) => {
            let p = (now.duration_since(started).as_secs_f32() / TAB_ANIM_DURATION_S).clamp(0.0, 1.0);
            if p >= 1.0 {
                entry.started = None;
            }
            p
        }
        None => 1.0,
    };
    let inv = 1.0 - raw;
    1.0 - inv * inv * inv * inv * inv
}

pub fn has_active_tab_transitions() -> bool {
    let now = Instant::now();
    let mut map = tab_anim_store().lock();
    let mut active = false;
    for entry in map.values_mut() {
        if let Some(started) = entry.started {
            if now.duration_since(started).as_secs_f32() < TAB_ANIM_DURATION_S + 0.01 {
                active = true;
            } else {
                entry.started = None;
            }
        }
    }
    active
}

#[inline]
pub fn lerp_rgba(a: Rgba, b: Rgba, t: f32) -> Rgba {
    let t = t.clamp(0.0, 1.0);
    Rgba {
        r: a.r + (b.r - a.r) * t,
        g: a.g + (b.g - a.g) * t,
        b: a.b + (b.b - a.b) * t,
        a: a.a + (b.a - a.a) * t,
    }
}

/// Measured layout of a sliding pill bar and its tab items for spring interpolation.
#[derive(Clone, Default)]
pub struct PillBarLayout {
    pub bar_x: f32,
    pub bar_w: f32,
    pub tabs: Vec<(f32, f32)>, // (origin_x, width)
}

pub type SharedPillLayouts = Rc<RefCell<HashMap<&'static str, PillBarLayout>>>;

/// Critically-damped spring state for sliding pill capsules (`k = 320.0`, `damp = 35.8`).
#[derive(Clone, Copy, Debug)]
pub struct PillSpring {
    pub pos: f32,
    pub vel: f32,
    pub target: f32,
    pub active: bool,
}

impl PillSpring {
    pub fn snapped(idx: usize) -> Self {
        let f = idx as f32;
        Self {
            pos: f,
            vel: 0.0,
            target: f,
            active: false,
        }
    }

    pub fn set_target(&mut self, idx: usize, animated: bool) {
        let t = idx as f32;
        if !animated {
            self.pos = t;
            self.vel = 0.0;
            self.target = t;
            self.active = false;
            return;
        }
        if (self.target - t).abs() > 1e-4 {
            self.target = t;
            self.active = true;
        }
    }

    pub fn step(&mut self, dt_secs: f32, animated: bool) -> bool {
        if !self.active {
            return false;
        }
        if !animated {
            self.pos = self.target;
            self.vel = 0.0;
            self.active = false;
            return false;
        }
        let dt = dt_secs.clamp(0.001, 0.033);
        let accel = (self.target - self.pos) * 320.0 - self.vel * 35.8;
        self.vel += accel * dt;
        self.pos += self.vel * dt;
        if (self.target - self.pos).abs() < 0.002 && self.vel.abs() < 0.01 {
            self.pos = self.target;
            self.vel = 0.0;
            self.active = false;
        }
        self.active
    }
}

pub fn format_time_secs(secs: f64) -> String {
    let total = secs.max(0.0).round() as u64;
    let m = total / 60;
    let s = total % 60;
    format!("{m}:{s:02}")
}

/// Renders a compact `m:ss` timestamp with fixed per-glyph horizontal advance so digits never
/// jitter left/right as playback seconds tick.
pub fn render_tabular_time(
    text: String,
    width_px: f32,
    color: Rgba,
    align_right: bool,
) -> AnyElement {
    let mut row = div()
        .w(px(width_px))
        .flex_shrink_0()
        .flex()
        .items_center()
        .text_xs()
        .text_color(color);
    if align_right {
        row = row.justify_end();
    } else {
        row = row.justify_start();
    }
    for ch in text.chars() {
        let adv = if ch == ':' { 3.6 } else { 7.0 };
        row = row.child(
            div()
                .w(px(adv))
                .flex()
                .items_center()
                .justify_center()
                .child(ch.to_string()),
        );
    }
    row.into_any_element()
}

/// Silky-smooth continuous GPU arc spinner (Linear/Apple style) with faint track ring
/// and breathing sweep length — zero chunky dots or choppy stepping.
pub fn render_loading_spinner(size_px: f32, color: Rgba, elapsed_secs: f32) -> AnyElement {
    div()
        .w(px(size_px))
        .h(px(size_px))
        .flex_shrink_0()
        .child(
            gpui::canvas(
                move |_, _, _| (),
                move |bounds, (), window, _| {
                    let cx = f32::from(bounds.origin.x) + f32::from(bounds.size.width) * 0.5;
                    let cy = f32::from(bounds.origin.y) + f32::from(bounds.size.height) * 0.5;
                    let stroke_w = (size_px * 0.125).clamp(1.8, 2.5);
                    let radius = (f32::from(bounds.size.width).min(f32::from(bounds.size.height))
                        * 0.5
                        - stroke_w * 0.85)
                        .max(3.0);

                    // Subtle full background ring
                    let ring_segs = 28usize;
                    let mut track = gpui::PathBuilder::stroke(px(stroke_w));
                    for i in 0..=ring_segs {
                        let a = (i as f32 / ring_segs as f32) * std::f32::consts::TAU;
                        let p = point(px(cx + a.cos() * radius), px(cy + a.sin() * radius));
                        if i == 0 {
                            track.move_to(p);
                        } else {
                            track.line_to(p);
                        }
                    }
                    if let Ok(path) = track.build() {
                        window.paint_path(
                            path,
                            Rgba {
                                r: color.r,
                                g: color.g,
                                b: color.b,
                                a: color.a * 0.18,
                            },
                        );
                    }

                    // Continuously rotating partial arc with graceful breathing sweep
                    let rot = elapsed_secs * 5.2;
                    let sweep = 1.45 + 1.55 * (0.5 + 0.5 * (elapsed_secs * 2.15).sin());
                    let arc_segs = 22usize;
                    let mut arc = gpui::PathBuilder::stroke(px(stroke_w));
                    for i in 0..=arc_segs {
                        let a = rot + (i as f32 / arc_segs as f32) * sweep;
                        let p = point(px(cx + a.cos() * radius), px(cy + a.sin() * radius));
                        if i == 0 {
                            arc.move_to(p);
                        } else {
                            arc.line_to(p);
                        }
                    }
                    if let Ok(path) = arc.build() {
                        window.paint_path(path, color);
                    }
                },
            )
            .size_full(),
        )
        .into_any_element()
}

/// Renders a compact `m:ss` timestamp with fixed per-glyph horizontal advance so digits never
/// jitter left/right inside scrubber tooltips.
fn render_tabular_tooltip_time(text: &str, color: Rgba) -> AnyElement {
    let mut row = div().flex().items_center().justify_center();
    for ch in text.chars() {
        let adv = if ch == ':' { 3.2 } else { 6.2 };
        row = row.child(
            div()
                .w(px(adv))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(10.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(color)
                .child(ch.to_string()),
        );
    }
    row.into_any_element()
}

/// Deterministic pixel width of `render_tabular_tooltip_time` plus capsule horizontal padding & border.
#[inline]
fn tooltip_capsule_width(text: &str) -> f32 {
    let glyphs_w: f32 = text
        .chars()
        .map(|ch| if ch == ':' { 3.2 } else { 6.2 })
        .sum();
    // 7px left + 7px right padding + 2px total horizontal border
    glyphs_w + 16.0
}

fn scrub_hover_fracs() -> &'static Mutex<HashMap<u64, f32>> {
    static MAP: OnceLock<Mutex<HashMap<u64, f32>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

fn scrub_track_bounds() -> &'static Mutex<HashMap<u64, (f32, f32)>> {
    static MAP: OnceLock<Mutex<HashMap<u64, (f32, f32)>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

fn scrub_active_drag_key() -> &'static Mutex<Option<u64>> {
    static KEY: OnceLock<Mutex<Option<u64>>> = OnceLock::new();
    KEY.get_or_init(|| Mutex::new(None))
}

/// Unified, tactile capsule timeline scrubber used across the bottom player dock and Karaoke view.
/// - Calm `4px` capsule that smoothly thickens to `5px` on hover/drag (zero layout shift).
/// - Horizontal gradient fill from muted accent to bright tip with soft glow.
/// - Crisp thumb knob + fixed-height tabular `m:ss` tooltip dead-center above cursor on hover/drag,
///   clamped cleanly inside the track bounds so it never overhangs edges or overlaps Play/Next.
/// - Soft silky shimmer sweep when `is_loading` is `true` (never shows stale previous progress).
#[allow(clippy::too_many_arguments)]
pub fn render_timeline_scrubber(
    app: &NimbusGpuiApp,
    id: &'static str,
    prog: f32,
    buf_frac: f32,
    duration_secs: f64,
    is_loading: bool,
    locked: bool,
    pal: &GpuiPalette,
    anim_on: bool,
    cx: &mut Context<NimbusGpuiApp>,
) -> AnyElement {
    let hkey = hover_key_str(id);
    if !app.scrub_dragging {
        let mut active = scrub_active_drag_key().lock();
        if *active == Some(hkey) {
            *active = None;
        }
    }
    let is_dragging = app.scrub_dragging && *scrub_active_drag_key().lock() == Some(hkey);
    let hover_t = hover_progress(hkey, 125.0, anim_on);
    let active_t = if is_dragging { 1.0_f32 } else { hover_t };
    let show_prog = if is_loading && prog <= 0.001 {
        0.0
    } else {
        prog.clamp(0.0, 1.0)
    };
    let show_buf = if is_loading {
        0.0
    } else {
        buf_frac.clamp(0.0, 1.0)
    };
    let bar_h = 4.0 + 1.0 * active_t;
    let hover_frac = scrub_hover_fracs()
        .lock()
        .get(&hkey)
        .copied()
        .unwrap_or(show_prog)
        .clamp(0.0, 1.0);

    let track_bg = if pal.is_light {
        rgba_u8(20, 22, 28, 28)
    } else {
        rgba_u8(255, 255, 255, 28)
    };
    let buf_bg = if pal.is_light {
        rgba_u8(20, 22, 28, 44)
    } else {
        rgba_u8(255, 255, 255, 42)
    };
    let acc = pal.accent_rgb;
    let (fill_left, fill_right, glow_col) = if pal.is_light {
        let muted = rgba_u8(
            ((acc[0] as f32 * 0.65) + 42.0).clamp(0.0, 255.0) as u8,
            ((acc[1] as f32 * 0.65) + 42.0).clamp(0.0, 255.0) as u8,
            ((acc[2] as f32 * 0.65) + 42.0).clamp(0.0, 255.0) as u8,
            232,
        );
        let tip = rgba_u8(acc[0], acc[1], acc[2], 255);
        let glow = rgba_u8(acc[0], acc[1], acc[2], (52.0 + active_t * 48.0) as u8);
        (muted, tip, glow)
    } else {
        let muted = rgba_u8(
            ((acc[0] as f32 * 0.48) + 106.0).clamp(0.0, 255.0) as u8,
            ((acc[1] as f32 * 0.48) + 106.0).clamp(0.0, 255.0) as u8,
            ((acc[2] as f32 * 0.48) + 106.0).clamp(0.0, 255.0) as u8,
            232,
        );
        let tip = rgba_u8(
            ((acc[0] as f32 * 0.22) + 198.0).clamp(0.0, 255.0) as u8,
            ((acc[1] as f32 * 0.22) + 198.0).clamp(0.0, 255.0) as u8,
            ((acc[2] as f32 * 0.22) + 198.0).clamp(0.0, 255.0) as u8,
            255,
        );
        let glow = rgba_u8(
            ((acc[0] as f32 * 0.30) + 178.0).clamp(0.0, 255.0) as u8,
            ((acc[1] as f32 * 0.30) + 178.0).clamp(0.0, 255.0) as u8,
            ((acc[2] as f32 * 0.30) + 178.0).clamp(0.0, 255.0) as u8,
            (58.0 + active_t * 52.0) as u8,
        );
        (muted, tip, glow)
    };

    let elapsed = app.anim_elapsed_secs();

    let mut capsule = div()
        .relative()
        .w_full()
        .h(px(bar_h))
        .rounded(px(bar_h * 0.5))
        .bg(track_bg)
        .overflow_hidden();

    if is_loading {
        // Silky symmetric soft sheen sweep (no hard right edge or harsh flash)
        let phase = (elapsed * 0.78).fract();
        let peak_a = if pal.is_light { 110.0_f32 } else { 130.0_f32 };
        let shim_r = ((acc[0] as f32 * 0.35) + 165.0).clamp(0.0, 255.0) as u8;
        let shim_g = ((acc[1] as f32 * 0.35) + 165.0).clamp(0.0, 255.0) as u8;
        let shim_b = ((acc[2] as f32 * 0.35) + 165.0).clamp(0.0, 255.0) as u8;
        capsule = capsule.child(
            gpui::canvas(
                move |_, _, _| (),
                move |bounds, (), window, _| {
                    let ox = f32::from(bounds.origin.x);
                    let oy = f32::from(bounds.origin.y);
                    let w = f32::from(bounds.size.width).max(1.0);
                    let h = f32::from(bounds.size.height).max(1.0);
                    let sw = (w * 0.38).max(36.0);
                    let center = ox - sw * 0.5 + (w + sw) * phase;
                    let half = sw * 0.5;
                    let l0 = (center - half).max(ox);
                    let l1 = center.clamp(ox, ox + w);
                    if l1 > l0 + 0.5 {
                        let t0 = ((l0 - (center - half)) / half).clamp(0.0, 1.0);
                        let t1 = ((l1 - (center - half)) / half).clamp(0.0, 1.0);
                        let c0 = rgba_u8(shim_r, shim_g, shim_b, (peak_a * t0 * t0) as u8);
                        let c1 = rgba_u8(shim_r, shim_g, shim_b, (peak_a * t1 * t1) as u8);
                        let q = fill(
                            Bounds::new(point(px(l0), px(oy)), size(px(l1 - l0), px(h))),
                            linear_gradient(
                                90.0,
                                linear_color_stop(c0, 0.0),
                                linear_color_stop(c1, 1.0),
                            ),
                        );
                        window.paint_quad(q);
                    }
                    let r0 = center.clamp(ox, ox + w);
                    let r1 = (center + half).min(ox + w);
                    if r1 > r0 + 0.5 {
                        let t0 = (1.0 - ((r0 - center) / half)).clamp(0.0, 1.0);
                        let t1 = (1.0 - ((r1 - center) / half)).clamp(0.0, 1.0);
                        let c0 = rgba_u8(shim_r, shim_g, shim_b, (peak_a * t0 * t0) as u8);
                        let c1 = rgba_u8(shim_r, shim_g, shim_b, (peak_a * t1 * t1) as u8);
                        let q = fill(
                            Bounds::new(point(px(r0), px(oy)), size(px(r1 - r0), px(h))),
                            linear_gradient(
                                90.0,
                                linear_color_stop(c0, 0.0),
                                linear_color_stop(c1, 1.0),
                            ),
                        );
                        window.paint_quad(q);
                    }
                },
            )
            .size_full(),
        );
    } else {
        if show_buf > 0.002 {
            capsule = capsule.child(
                div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left_0()
                    .w(gpui::relative(show_buf))
                    .rounded(px(bar_h * 0.5))
                    .bg(buf_bg),
            );
        }
        if show_prog > 0.002 {
            capsule = capsule.child(
                div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left_0()
                    .w(gpui::relative(show_prog))
                    .rounded(px(bar_h * 0.5))
                    .bg(linear_gradient(
                        90.0,
                        linear_color_stop(fill_left, 0.0),
                        linear_color_stop(fill_right, 1.0),
                    )),
            );
        }
    }

    let thumb_sz = 10.0;
    let tooltip_alpha = if !is_loading && duration_secs > 0.1 {
        ((active_t - 0.08) / 0.92).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let tooltip_time = format_time_secs(duration_secs * hover_frac as f64);
    let tip_w = tooltip_capsule_width(&tooltip_time);
    let track_w_est = scrub_track_bounds()
        .lock()
        .get(&hkey)
        .map(|&(_, w)| w)
        .unwrap_or(0.0);
    let show_tooltip = tooltip_alpha > 0.02 && track_w_est >= 40.0;
    let tip_left_px =
        (hover_frac * track_w_est - tip_w * 0.5).clamp(0.0, (track_w_est - tip_w).max(0.0));
    let tt_rgb = if pal.is_light {
        [24, 26, 34]
    } else {
        rc_ui_core::theme::adaptive_tint_rgb(18, pal.accent_rgb, 0.06, None)
    };
    let tt_bg = rgba_u8(tt_rgb[0], tt_rgb[1], tt_rgb[2], if pal.is_light { 236 } else { 246 });
    let tt_border = if pal.is_light {
        rgba_u8(255, 255, 255, 24)
    } else {
        rgba_u8(255, 255, 255, 34)
    };

    let mut root = div()
        .id(id)
        .relative()
        .flex_1()
        .min_w_0()
        .h(px(16.0))
        .opacity(if locked { 0.55 } else { 1.0 })
        .cursor_pointer()
        .flex()
        .items_center()
        .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
            set_hover_state(hkey, *hovered);
            if !*hovered && !this.scrub_dragging {
                scrub_hover_fracs().lock().remove(&hkey);
            }
            cx.notify();
        }))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                if this.hub.jam_is_guest() {
                    this.notify_host_controls_only();
                    cx.stop_propagation();
                    cx.notify();
                    return;
                }
                if let Some((ox, w)) = scrub_track_bounds().lock().get(&hkey).copied() {
                    let frac = ((f32::from(ev.position.x) - ox) / w.max(1.0)).clamp(0.0, 1.0);
                    scrub_hover_fracs().lock().insert(hkey, frac);
                    *scrub_active_drag_key().lock() = Some(hkey);
                    this.scrub_dragging = true;
                    this.player_seek_fraction(frac);
                }
                cx.stop_propagation();
                cx.notify();
            }),
        )
        .on_mouse_move(cx.listener(move |this, ev: &gpui::MouseMoveEvent, _, cx| {
            // Never seek or stick to cursor unless Left mouse button is actively held down
            let left_held = ev.pressed_button == Some(MouseButton::Left);
            if !left_held && this.scrub_dragging {
                this.scrub_dragging = false;
                let mut active = scrub_active_drag_key().lock();
                if *active == Some(hkey) {
                    *active = None;
                }
            }
            if let Some((ox, w)) = scrub_track_bounds().lock().get(&hkey).copied() {
                let frac = ((f32::from(ev.position.x) - ox) / w.max(1.0)).clamp(0.0, 1.0);
                scrub_hover_fracs().lock().insert(hkey, frac);
                if left_held
                    && this.scrub_dragging
                    && *scrub_active_drag_key().lock() == Some(hkey)
                    && !this.hub.jam_is_guest()
                {
                    this.player_seek_fraction(frac);
                    cx.stop_propagation();
                }
                cx.notify();
            }
        }))
        .child(
            div().absolute().inset_0().child(
                gpui::canvas(
                    move |_, _, _| (),
                    move |bounds, (), _, _| {
                        let ox = f32::from(bounds.origin.x);
                        let w = f32::from(bounds.size.width).max(1.0);
                        scrub_track_bounds().lock().insert(hkey, (ox, w));
                    },
                )
                .size_full(),
            ),
        )
        .child(capsule);

    // Steady-size crisp thumb knob that fades in smoothly on hover/drag (zero fractional jitter)
    if !is_loading && active_t > 0.02 {
        let thumb_col = Rgba {
            r: fill_right.r,
            g: fill_right.g,
            b: fill_right.b,
            a: active_t,
        };
        let glow_alpha = glow_col.a * active_t;
        root = root.child(
            div()
                .absolute()
                .left(gpui::relative(show_prog))
                .top(px(8.0 - thumb_sz * 0.5))
                .ml(px(-thumb_sz * 0.5))
                .w(px(thumb_sz))
                .h(px(thumb_sz))
                .rounded(px(thumb_sz * 0.5))
                .bg(thumb_col)
                .shadow(vec![gpui::BoxShadow {
                    color: Rgba {
                        r: glow_col.r,
                        g: glow_col.g,
                        b: glow_col.b,
                        a: glow_alpha,
                    }
                    .into(),
                    offset: point(px(0.0), px(0.0)),
                    blur_radius: px(8.0),
                    spread_radius: px(0.0),
                    inset: false,
                }]),
        );
    }

    // Crisp fixed-height floating capsule tooltip centered strictly over cursor, clamped to track edges
    if show_tooltip {
        root = root.child(
            div()
                .absolute()
                .left(px(tip_left_px))
                .top(px(-15.5))
                .w(px(tip_w))
                .h(px(17.5))
                .rounded(px(6.0))
                .bg(tt_bg)
                .border_1()
                .border_color(tt_border)
                .opacity(tooltip_alpha)
                .flex()
                .items_center()
                .justify_center()
                .shadow(vec![gpui::BoxShadow {
                    color: rgba_u8(0, 0, 0, 120).into(),
                    offset: point(px(0.0), px(3.0)),
                    blur_radius: px(8.0),
                    spread_radius: px(0.0),
                    inset: false,
                }])
                .child(render_tabular_tooltip_time(
                    &tooltip_time,
                    rgba_u8(246, 248, 255, 255),
                )),
        );
    }

    root.into_any_element()
}

/// Precision full-width architectural top-rail scrubber for the floating bottom player deck.
/// Hovering shows a faint ghost preview + floating `m:ss` capsule in open air ABOVE the deck —
/// playback position NEVER moves or sticks to the cursor unless Left mouse button is held down.
#[allow(clippy::too_many_arguments)]
pub fn render_dock_rail_scrubber(
    app: &NimbusGpuiApp,
    id: &'static str,
    prog: f32,
    buf_frac: f32,
    duration_secs: f64,
    is_loading: bool,
    locked: bool,
    pal: &GpuiPalette,
    anim_on: bool,
    cx: &mut Context<NimbusGpuiApp>,
) -> AnyElement {
    let hkey = hover_key_str(id);
    if !app.scrub_dragging {
        let mut active = scrub_active_drag_key().lock();
        if *active == Some(hkey) {
            *active = None;
        }
    }
    let is_dragging = app.scrub_dragging && *scrub_active_drag_key().lock() == Some(hkey);
    let hover_t = hover_progress(hkey, 125.0, anim_on);
    let active_t = if is_dragging { 1.0_f32 } else { hover_t };
    let show_prog = if is_loading && prog <= 0.001 {
        0.0
    } else {
        prog.clamp(0.0, 1.0)
    };
    let show_buf = if is_loading {
        0.0
    } else {
        buf_frac.clamp(0.0, 1.0)
    };
    let bar_h = 3.0 + 2.0 * active_t;
    let hover_opt = scrub_hover_fracs().lock().get(&hkey).copied();
    let hover_frac = hover_opt.unwrap_or(show_prog).clamp(0.0, 1.0);

    let acc = pal.accent_rgb;
    let track_bg = if pal.is_light {
        rgba_u8(20, 22, 28, (22.0 + active_t * 16.0) as u8)
    } else {
        rgba_u8(255, 255, 255, (26.0 + active_t * 16.0) as u8)
    };
    let buf_bg = if pal.is_light {
        rgba_u8(20, 22, 28, 38)
    } else {
        rgba_u8(255, 255, 255, 40)
    };
    let fill_left = rgba_u8(acc[0], acc[1], acc[2], if pal.is_light { 220 } else { 235 });
    let fill_right = if pal.is_light {
        rgba_u8(acc[0], acc[1], acc[2], 255)
    } else {
        rgba_u8(
            ((acc[0] as f32 * 0.25) + 190.0).clamp(0.0, 255.0) as u8,
            ((acc[1] as f32 * 0.25) + 190.0).clamp(0.0, 255.0) as u8,
            ((acc[2] as f32 * 0.25) + 190.0).clamp(0.0, 255.0) as u8,
            255,
        )
    };
    let ghost_bg = if pal.is_light {
        rgba_u8(acc[0], acc[1], acc[2], (62.0 * active_t) as u8)
    } else {
        rgba_u8(255, 255, 255, (58.0 * active_t) as u8)
    };

    let elapsed = app.anim_elapsed_secs();
    let mut rail = div()
        .relative()
        .w_full()
        .h(px(bar_h))
        .rounded(px(bar_h * 0.5))
        .bg(track_bg)
        .overflow_hidden();

    if is_loading {
        let phase = (elapsed * 0.85).fract();
        let shim_r = ((acc[0] as f32 * 0.40) + 150.0).clamp(0.0, 255.0) as u8;
        let shim_g = ((acc[1] as f32 * 0.40) + 150.0).clamp(0.0, 255.0) as u8;
        let shim_b = ((acc[2] as f32 * 0.40) + 150.0).clamp(0.0, 255.0) as u8;
        rail = rail.child(
            gpui::canvas(
                move |_, _, _| (),
                move |bounds, (), window, _| {
                    let ox = f32::from(bounds.origin.x);
                    let oy = f32::from(bounds.origin.y);
                    let w = f32::from(bounds.size.width).max(1.0);
                    let h = f32::from(bounds.size.height).max(1.0);
                    let sw = (w * 0.34).max(48.0);
                    let center = ox - sw * 0.5 + (w + sw) * phase;
                    let half = sw * 0.5;
                    let l0 = (center - half).max(ox);
                    let l1 = center.clamp(ox, ox + w);
                    if l1 > l0 + 0.5 {
                        let t0 = ((l0 - (center - half)) / half).clamp(0.0, 1.0);
                        let t1 = ((l1 - (center - half)) / half).clamp(0.0, 1.0);
                        window.paint_quad(fill(
                            Bounds::new(point(px(l0), px(oy)), size(px(l1 - l0), px(h))),
                            linear_gradient(
                                90.0,
                                linear_color_stop(rgba_u8(shim_r, shim_g, shim_b, (150.0 * t0 * t0) as u8), 0.0),
                                linear_color_stop(rgba_u8(shim_r, shim_g, shim_b, (150.0 * t1 * t1) as u8), 1.0),
                            ),
                        ));
                    }
                    let r0 = center.clamp(ox, ox + w);
                    let r1 = (center + half).min(ox + w);
                    if r1 > r0 + 0.5 {
                        let t0 = (1.0 - ((r0 - center) / half)).clamp(0.0, 1.0);
                        let t1 = (1.0 - ((r1 - center) / half)).clamp(0.0, 1.0);
                        window.paint_quad(fill(
                            Bounds::new(point(px(r0), px(oy)), size(px(r1 - r0), px(h))),
                            linear_gradient(
                                90.0,
                                linear_color_stop(rgba_u8(shim_r, shim_g, shim_b, (150.0 * t0 * t0) as u8), 0.0),
                                linear_color_stop(rgba_u8(shim_r, shim_g, shim_b, (150.0 * t1 * t1) as u8), 1.0),
                            ),
                        ));
                    }
                },
            )
            .size_full(),
        );
    } else {
        if show_buf > 0.002 {
            rail = rail.child(
                div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left_0()
                    .w(gpui::relative(show_buf))
                    .rounded(px(bar_h * 0.5))
                    .bg(buf_bg),
            );
        }
        // Subtle ghost preview range when hovering ahead of actual playback position (never moves playback!)
        if hover_opt.is_some() && active_t > 0.05 && !is_dragging && hover_frac > show_prog + 0.004 {
            rail = rail.child(
                div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left(gpui::relative(show_prog))
                    .w(gpui::relative(hover_frac - show_prog))
                    .bg(ghost_bg),
            );
        }
        if show_prog > 0.001 {
            rail = rail.child(
                div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left_0()
                    .w(gpui::relative(show_prog))
                    .rounded(px(bar_h * 0.5))
                    .bg(linear_gradient(
                        90.0,
                        linear_color_stop(fill_left, 0.0),
                        linear_color_stop(fill_right, 1.0),
                    )),
            );
        }
    }

    let track_w_est = scrub_track_bounds()
        .lock()
        .get(&hkey)
        .map(|&(_, w)| w)
        .unwrap_or(0.0);
    let tooltip_alpha = if !is_loading && duration_secs > 0.1 && (hover_opt.is_some() || is_dragging) {
        ((active_t - 0.06) / 0.94).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let tooltip_time = format_time_secs(duration_secs * hover_frac as f64);
    let tip_w = tooltip_capsule_width(&tooltip_time) + 2.0;
    let tip_left_px =
        (hover_frac * track_w_est - tip_w * 0.5).clamp(0.0, (track_w_est - tip_w).max(0.0));
    let tt_rgb = rc_ui_core::theme::adaptive_tint_rgb(if pal.is_light { 24 } else { 22 }, acc, 0.18, None);
    let tt_bg = rgba_u8(tt_rgb[0], tt_rgb[1], tt_rgb[2], 246);
    let tt_border = rgba_u8(255, 255, 255, 38);

    let mut root = div()
        .id(id)
        .relative()
        .w_full()
        .h(px(14.0))
        .opacity(if locked { 0.5 } else { 1.0 })
        .cursor_pointer()
        .flex()
        .items_center()
        .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
            set_hover_state(hkey, *hovered);
            if !*hovered && !this.scrub_dragging {
                scrub_hover_fracs().lock().remove(&hkey);
            }
            cx.notify();
        }))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                if this.hub.jam_is_guest() {
                    this.notify_host_controls_only();
                    cx.stop_propagation();
                    cx.notify();
                    return;
                }
                if let Some((ox, w)) = scrub_track_bounds().lock().get(&hkey).copied() {
                    let frac = ((f32::from(ev.position.x) - ox) / w.max(1.0)).clamp(0.0, 1.0);
                    scrub_hover_fracs().lock().insert(hkey, frac);
                    *scrub_active_drag_key().lock() = Some(hkey);
                    this.scrub_dragging = true;
                    this.player_seek_fraction(frac);
                }
                cx.stop_propagation();
                cx.notify();
            }),
        )
        .on_mouse_move(cx.listener(move |this, ev: &gpui::MouseMoveEvent, _, cx| {
            // Strict guard: hovering without Left button pressed ONLY updates preview tooltip!
            let left_held = ev.pressed_button == Some(MouseButton::Left);
            if !left_held && this.scrub_dragging {
                this.scrub_dragging = false;
                let mut active = scrub_active_drag_key().lock();
                if *active == Some(hkey) {
                    *active = None;
                }
            }
            if let Some((ox, w)) = scrub_track_bounds().lock().get(&hkey).copied() {
                let frac = ((f32::from(ev.position.x) - ox) / w.max(1.0)).clamp(0.0, 1.0);
                scrub_hover_fracs().lock().insert(hkey, frac);
                if left_held
                    && this.scrub_dragging
                    && *scrub_active_drag_key().lock() == Some(hkey)
                    && !this.hub.jam_is_guest()
                {
                    this.player_seek_fraction(frac);
                    cx.stop_propagation();
                }
                cx.notify();
            }
        }))
        .child(
            div().absolute().inset_0().child(
                gpui::canvas(
                    move |_, _, _| (),
                    move |bounds, (), _, _| {
                        let ox = f32::from(bounds.origin.x);
                        let w = f32::from(bounds.size.width).max(1.0);
                        scrub_track_bounds().lock().insert(hkey, (ox, w));
                    },
                )
                .size_full(),
            ),
        )
        .child(rail);

    // Subtle crisp playback knob centered on the top rail (steady 10.5px circle on hover/drag)
    if !is_loading && active_t > 0.02 {
        let knob_sz = 10.5;
        root = root.child(
            div()
                .absolute()
                .left(gpui::relative(show_prog))
                .top(px(7.0 - knob_sz * 0.5))
                .ml(px(-knob_sz * 0.5))
                .w(px(knob_sz))
                .h(px(knob_sz))
                .rounded(px(knob_sz * 0.5))
                .bg(Rgba {
                    r: fill_right.r,
                    g: fill_right.g,
                    b: fill_right.b,
                    a: active_t,
                })
                .shadow(vec![gpui::BoxShadow {
                    color: rgba_u8(acc[0], acc[1], acc[2], (140.0 * active_t) as u8).into(),
                    offset: point(px(0.0), px(0.0)),
                    blur_radius: px(10.0),
                    spread_radius: px(0.0),
                    inset: false,
                }]),
        );
    }

    // Floating hairline tick + time capsule cleanly in open air ABOVE the deck
    if tooltip_alpha > 0.02 && track_w_est >= 40.0 {
        let tick_x = (hover_frac * track_w_est).clamp(2.0, (track_w_est - 2.0).max(2.0));
        root = root
            .child(
                div()
                    .absolute()
                    .left(px(tick_x - 0.75))
                    .top(px(-7.0))
                    .w(px(1.5))
                    .h(px(7.0))
                    .rounded(px(1.0))
                    .bg(rgba_u8(255, 255, 255, (140.0 * tooltip_alpha) as u8)),
            )
            .child(
                div()
                    .absolute()
                    .left(px(tip_left_px))
                    .top(px(-27.0))
                    .w(px(tip_w))
                    .h(px(20.0))
                    .rounded(px(7.0))
                    .bg(tt_bg)
                    .border_1()
                    .border_color(tt_border)
                    .opacity(tooltip_alpha)
                    .flex()
                    .items_center()
                    .justify_center()
                    .shadow(vec![gpui::BoxShadow {
                        color: rgba_u8(0, 0, 0, 145).into(),
                        offset: point(px(0.0), px(4.0)),
                        blur_radius: px(12.0),
                        spread_radius: px(0.0),
                        inset: false,
                    }])
                    .child(render_tabular_tooltip_time(
                        &tooltip_time,
                        rgba_u8(248, 250, 255, 255),
                    )),
            );
    }

    root.into_any_element()
}

pub fn format_time_ms(ms: u64) -> String {
    format_time_secs(ms as f64 / 1000.0)
}

pub fn format_compact_num(n: u64) -> String {
    if n >= 1_000_000 {
        format!("{:.1}M", n as f64 / 1_000_000.0)
    } else if n >= 1_000 {
        format!("{:.1}K", n as f64 / 1_000.0)
    } else {
        n.to_string()
    }
}

pub fn clean_toast_text(raw: &str) -> String {
    raw.replace("Related tracks: ", "")
        .replace("Stations based on ", "")
}

pub fn clean_playlist_title(raw: &str) -> &str {
    raw.strip_prefix("Related tracks: ")
        .or_else(|| raw.strip_prefix("Stations based on "))
        .unwrap_or(raw)
}

/// True hardware-interpolated linear fade behind the floating topbar (zero stepped seams!).
pub fn top_gradient_scrim(pal: &GpuiPalette) -> AnyElement {
    let top_alpha = if pal.is_legacy {
        if pal.is_light { 165 } else { 175 }
    } else if pal.is_light {
        118
    } else {
        92
    };
    let r = (pal.bg.r * 255.0).round().clamp(0.0, 255.0) as u8;
    let g = (pal.bg.g * 255.0).round().clamp(0.0, 255.0) as u8;
    let b = (pal.bg.b * 255.0).round().clamp(0.0, 255.0) as u8;
    div()
        .w_full()
        .h(px(74.0))
        .bg(linear_gradient(
            180.0,
            linear_color_stop(rgba_u8(r, g, b, top_alpha), 0.0),
            linear_color_stop(rgba_u8(r, g, b, 0), 1.0),
        ))
        .into_any_element()
}

/// Soft hardware-interpolated fade-out scrim behind the floating bottom dock so scrolled cards
/// dissolve gracefully instead of hard-clipping against the player capsule.
pub fn bottom_gradient_scrim(pal: &GpuiPalette) -> AnyElement {
    let bot_alpha = if pal.is_legacy {
        if pal.is_light { 205 } else { 215 }
    } else if pal.is_light {
        142
    } else {
        156
    };
    let r = (pal.bg.r * 255.0).round().clamp(0.0, 255.0) as u8;
    let g = (pal.bg.g * 255.0).round().clamp(0.0, 255.0) as u8;
    let b = (pal.bg.b * 255.0).round().clamp(0.0, 255.0) as u8;
    div()
        .w_full()
        .h(px(100.0))
        .bg(linear_gradient(
            180.0,
            linear_color_stop(rgba_u8(r, g, b, 0), 0.0),
            linear_color_stop(rgba_u8(r, g, b, bot_alpha), 1.0),
        ))
        .into_any_element()
}

/// Selects up to `max_pins` non-overlapping timed comments distributed cleanly along `[0.02..=0.98]`.
pub fn pick_spaced_comments<'a>(
    comments: &'a [rc_core::TrackComment],
    duration_ms: u64,
    max_pins: usize,
) -> Vec<(&'a rc_core::TrackComment, f32)> {
    if comments.is_empty() || duration_ms < 1_000 || max_pins == 0 {
        return Vec::new();
    }
    let dur = duration_ms as f32;
    let min_gap = (0.85 / max_pins as f32).clamp(0.055, 0.12);
    let mut out: Vec<(&'a rc_core::TrackComment, f32)> = Vec::with_capacity(max_pins);
    for c in comments {
        if c.body.trim().is_empty() || c.timestamp_ms == 0 || c.timestamp_ms >= duration_ms {
            continue;
        }
        let frac = (c.timestamp_ms as f32 / dur).clamp(0.02, 0.98);
        if out.last().is_some_and(|(_, prev)| (frac - *prev).abs() < min_gap) {
            continue;
        }
        out.push((c, frac));
        if out.len() >= max_pins {
            break;
        }
    }
    out
}

/// Horizontal cover/card shelf with smooth inertial X scrolling and strict direction separation:
/// - Vertical wheel (without Shift) ALWAYS bubbles through untouched to scroll the main page.
/// - Horizontal scrolling triggers via Shift+Wheel, native horizontal wheel/trackpad swipe
///   (`dx.abs() > 0.5 && dx.abs() >= dy.abs()`), or the header `< >` buttons.
pub fn horizontal_shelf_scroll<I>(
    app: &mut NimbusGpuiApp,
    id: impl Into<ElementId>,
    key: impl Into<ScrollKey>,
    gap_px: f32,
    pad_bottom: f32,
    cx: &mut Context<NimbusGpuiApp>,
    children: I,
) -> AnyElement
where
    I: IntoIterator<Item = AnyElement>,
{
    let scroll_key: ScrollKey = key.into();
    let handle = app.smooth_scroll.handle(scroll_key);
    div()
        .id(id)
        .track_scroll(&handle)
        .w_full()
        .min_w_0()
        .flex()
        .flex_row()
        .overflow_x_scroll()
        .overflow_y_hidden()
        .restrict_scroll_to_axis()
        .child(
            div()
                .min_w_full()
                .flex()
                .flex_none()
                .gap(px(gap_px))
                .pt(px(8.0))
                .pb(px(pad_bottom.max(22.0)))
                .px(px(6.0))
                .on_scroll(cx.listener(move |this, ev: &gpui::ScrollEvent, _, cx| {
                    let delta = ev.delta.pixel_delta(px(48.0));
                    let dx = f32::from(delta.x);
                    let dy = f32::from(delta.y);
                    let is_explicit_horiz =
                        ev.modifiers.shift || (dx.abs() > 0.5 && dx.abs() >= dy.abs());
                    if !is_explicit_horiz {
                        return;
                    }
                    let max_x = this.smooth_scroll.max_offset_x(scroll_key);
                    if max_x <= 2.0 {
                        return;
                    }
                    let scroll_d = if dx.abs() > 0.5 { dx } else { dy };
                    if scroll_d.abs() > 0.01 {
                        this.smooth_scroll.push_scroll_x(
                            scroll_key,
                            scroll_d,
                            ev.delta.precise(),
                            Some(max_x),
                        );
                        cx.stop_propagation();
                        cx.notify();
                    }
                }))
                .children(children),
        )
        .into_any_element()
}

/// Reusable `< >` smooth horizontal step buttons for any shelf header.
pub fn shelf_scroll_arrows(
    key: impl Into<ScrollKey>,
    arrow_id: &'static str,
    arrow_idx: usize,
    pal: &GpuiPalette,
    cx: &mut Context<NimbusGpuiApp>,
) -> AnyElement {
    let scroll_key: ScrollKey = key.into();
    let transp = rgba_u8(0, 0, 0, 0);
    div()
        .flex()
        .items_center()
        .gap(px(4.0))
        .child(
            icon_btn(
                (arrow_id, arrow_idx * 2),
                "icons/back.svg",
                28.0,
                13.0,
                pal.text_secondary,
                transp,
                pal.surface_hover,
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                let max_x = this.smooth_scroll.max_offset_x(scroll_key);
                if max_x > 2.0 {
                    this.smooth_scroll
                        .push_step_x(scroll_key, 340.0, Some(max_x));
                    cx.notify();
                }
            })),
        )
        .child(
            icon_btn(
                (arrow_id, arrow_idx * 2 + 1),
                "icons/forward.svg",
                28.0,
                13.0,
                pal.text_secondary,
                transp,
                pal.surface_hover,
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                let max_x = this.smooth_scroll.max_offset_x(scroll_key);
                if max_x > 2.0 {
                    this.smooth_scroll
                        .push_step_x(scroll_key, -340.0, Some(max_x));
                    cx.notify();
                }
            })),
        )
        .into_any_element()
}

/// Shelf section header with subtle Spotify-style left/right scroll chevron buttons.
pub fn shelf_header_with_arrows(
    title: impl Into<SharedString>,
    key: impl Into<ScrollKey>,
    arrow_id: &'static str,
    arrow_idx: usize,
    pal: &GpuiPalette,
    cx: &mut Context<NimbusGpuiApp>,
) -> AnyElement {
    div()
        .w_full()
        .flex()
        .items_center()
        .justify_between()
        .child(
            div()
                .text_lg()
                .font_weight(FontWeight::BOLD)
                .text_color(pal.text_primary)
                .child(title.into()),
        )
        .child(shelf_scroll_arrows(key, arrow_id, arrow_idx, pal, cx))
        .into_any_element()
}

fn tile_hover_slot(prefix: &str, idx: usize) -> AnimSlot {
    let mut h: u64 = 0xcbf29ce484222325;
    for &b in prefix.as_bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h ^= idx as u64;
    h = h.wrapping_mul(0x100000001b3);
    AnimSlot::Hover(h)
}

pub fn artwork_box(
    art: Option<Arc<Image>>,
    size_px: f32,
    rounding: f32,
    pal: &GpuiPalette,
) -> AnyElement {
    let base = div()
        .relative()
        .w(px(size_px))
        .h(px(size_px))
        .flex_shrink_0()
        .rounded(px(rounding))
        .overflow_hidden();

    if let Some(image) = art {
        // Keep outer clipped container completely transparent when an image is loaded so
        // no dark corner pixels or border fringes bleed behind anti-aliased rounded corners.
        base.child(
            img(image)
                .w(px(size_px))
                .h(px(size_px))
                .object_fit(gpui::ObjectFit::Cover)
                .rounded(px(rounding)),
        )
        .into_any_element()
    } else {
        base.bg(pal.surface)
            .border_1()
            .border_color(pal.border)
            .flex()
            .items_center()
            .justify_center()
            .child(
                icon_svg("icons/nimbus.svg")
                    .size(px((size_px * 0.42).clamp(16.0, 64.0)))
                    .text_color(pal.text_muted),
            )
            .into_any_element()
    }
}

/// Smooth ~250ms crossfade artwork box for Now Playing & Karaoke track transitions.
pub fn artwork_crossfade_box(
    prev_art: Option<Arc<Image>>,
    cur_art: Option<Arc<Image>>,
    fade_t: f32,
    size_px: f32,
    rounding: f32,
    pal: &GpuiPalette,
) -> AnyElement {
    let t = fade_t.clamp(0.0, 1.0);
    let eased = 1.0 - (1.0 - t).powi(3);
    let has_visible_old = eased < 0.995 && prev_art.is_some();
    let has_image = cur_art.is_some() || has_visible_old;

    let mut base = div()
        .relative()
        .w(px(size_px))
        .h(px(size_px))
        .flex_shrink_0()
        .rounded(px(rounding))
        .overflow_hidden();

    if !has_image {
        return base
            .bg(pal.surface)
            .border_1()
            .border_color(pal.border)
            .flex()
            .items_center()
            .justify_center()
            .child(
                icon_svg("icons/nimbus.svg")
                    .size(px((size_px * 0.42).clamp(16.0, 64.0)))
                    .text_color(pal.text_muted),
            )
            .into_any_element();
    }

    if eased < 0.995
        && let Some(old_img) = prev_art
    {
        base = base.child(
            img(old_img)
                .absolute()
                .inset_0()
                .w(px(size_px))
                .h(px(size_px))
                .object_fit(gpui::ObjectFit::Cover)
                .rounded(px(rounding)),
        );
    }
    if let Some(new_img) = cur_art {
        let mut el = img(new_img)
            .absolute()
            .inset_0()
            .w(px(size_px))
            .h(px(size_px))
            .object_fit(gpui::ObjectFit::Cover)
            .rounded(px(rounding));
        if eased < 0.995 {
            el = el.opacity(eased);
        }
        base = base.child(el);
    }
    base.into_any_element()
}

/// Compact muted pill badge shown on tracks that failed playback / are unavailable.
pub fn unavailable_badge(pal: &GpuiPalette) -> AnyElement {
    div()
        .flex_shrink_0()
        .px(px(6.0))
        .py(px(1.5))
        .rounded(px(999.0))
        .bg(pal.surface)
        .border_1()
        .border_color(pal.border)
        .text_size(px(10.0))
        .font_weight(FontWeight::MEDIUM)
        .text_color(pal.text_muted)
        .whitespace_nowrap()
        .child(loc("Unavailable", "Недоступен"))
        .into_any_element()
}

/// Crisp circular/rounded SVG icon button with smooth hover tint and tactile press feedback.
pub fn icon_btn(
    id: impl Into<ElementId>,
    icon_path: &'static str,
    btn_size: f32,
    icon_size: f32,
    fg: Rgba,
    bg: Rgba,
    hover_bg: Rgba,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .w(px(btn_size))
        .h(px(btn_size))
        .flex_shrink_0()
        .rounded(px(btn_size * 0.5))
        .bg(bg)
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .hover(move |s| s.bg(hover_bg))
        .active(|s| s.opacity(0.68))
        .child(icon_svg(icon_path).size(px(icon_size)).text_color(fg))
}

/// Circular/rounded SVG icon button with 140ms ease-out hover interpolation (background, fg, subtle scale)
/// and crisp tactile press feedback.
#[allow(clippy::too_many_arguments)]
pub fn icon_btn_smooth(
    id: impl Into<ElementId>,
    hover_tag: &str,
    icon_path: &'static str,
    btn_size: f32,
    icon_size: f32,
    fg: Rgba,
    fg_hover: Rgba,
    bg: Rgba,
    hover_bg: Rgba,
    scale_boost: f32,
    animated: bool,
    cx: &mut Context<NimbusGpuiApp>,
) -> gpui::Stateful<gpui::Div> {
    let hkey = hover_key_str(hover_tag);
    let t = hover_progress(hkey, 140.0, animated);
    let cur_bg = lerp_rgba(bg, hover_bg, t);
    let cur_fg = lerp_rgba(fg, fg_hover, t);
    let cur_icon_sz = icon_size * (1.0 + scale_boost * t);
    div()
        .id(id)
        .w(px(btn_size))
        .h(px(btn_size))
        .flex_shrink_0()
        .rounded(px(btn_size * 0.5))
        .bg(cur_bg)
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .active(|s| s.opacity(0.70))
        .on_hover(cx.listener(move |_, hovered: &bool, _, cx| {
            set_hover_state(hkey, *hovered);
            cx.notify();
        }))
        .child(icon_svg(icon_path).size(px(cur_icon_sz)).text_color(cur_fg))
}

pub fn text_box_display(
    id: impl Into<ElementId>,
    value: &str,
    placeholder: &str,
    focused: bool,
    secret: bool,
    pal: &GpuiPalette,
) -> gpui::Stateful<gpui::Div> {
    let shown: SharedString = if value.is_empty() {
        placeholder.to_string().into()
    } else if secret {
        "•".repeat(value.chars().count().min(32)).into()
    } else {
        value.to_string().into()
    };
    let text_col = if value.is_empty() {
        pal.text_secondary
    } else {
        pal.text_primary
    };
    let border_col = if focused {
        rgba_u8(pal.accent_rgb[0], pal.accent_rgb[1], pal.accent_rgb[2], 190)
    } else {
        pal.border
    };
    div()
        .id(id)
        .h(px(36.0))
        .px(px(12.0))
        .rounded(px(pal.btn_rounding))
        .bg(pal.surface)
        .border_1()
        .border_color(border_col)
        .flex()
        .items_center()
        .overflow_hidden()
        .cursor_text()
        .text_sm()
        .text_color(text_col)
        .child(if focused {
            format!("{shown}|")
        } else {
            shown.to_string()
        })
}

pub fn action_pill(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    bg: Rgba,
    fg: Rgba,
    pal: &GpuiPalette,
) -> gpui::Stateful<gpui::Div> {
    let hover_bg = pal.surface_hover;
    div()
        .id(id)
        .px(px(13.0))
        .py(px(7.0))
        .rounded(px(999.0))
        .bg(bg)
        .border_1()
        .border_color(pal.border)
        .text_xs()
        .font_weight(FontWeight::MEDIUM)
        .text_color(fg)
        .cursor_pointer()
        .flex_shrink_0()
        .whitespace_nowrap()
        .hover(move |s| s.bg(hover_bg))
        .active(|s| s.opacity(0.72))
        .flex()
        .items_center()
        .justify_center()
        .gap(px(6.0))
        .child(label.into())
}

pub fn section_card(pal: &GpuiPalette) -> gpui::Div {
    div()
        .w_full()
        .p(px(18.0))
        .rounded(px(pal.card_rounding))
        .bg(pal.card)
        .border_1()
        .border_color(pal.glass_rim)
        .flex()
        .flex_col()
        .gap(px(12.0))
}

/// Returns a high-contrast readable accent color for active track titles and playing icons.
/// On monochrome dark covers, `pal.accent` can be dim mid-gray (#707070), which vanishes on dark
/// rows; lift luminance gently while preserving the hue on chromatic covers.
#[inline]
pub fn readable_accent(pal: &GpuiPalette) -> Rgba {
    let [r, g, b] = pal.accent_rgb;
    let max_c = r.max(g).max(b) as f32;
    let min_c = r.min(g).min(b) as f32;
    let lum = 0.299 * r as f32 + 0.587 * g as f32 + 0.114 * b as f32;
    if pal.is_light {
        if lum > 145.0 {
            let scale = 112.0 / lum.max(1.0);
            rgba_u8(
                (r as f32 * scale).round().clamp(0.0, 255.0) as u8,
                (g as f32 * scale).round().clamp(0.0, 255.0) as u8,
                (b as f32 * scale).round().clamp(0.0, 255.0) as u8,
                255,
            )
        } else {
            pal.accent
        }
    } else if (max_c - min_c) < 18.0 && lum < 190.0 {
        // Monochrome dark cover: use crisp bright primary ink instead of dim gray.
        pal.text_primary
    } else if lum < 142.0 {
        // Dark chromatic cover: blend toward crisp white so the hue stays recognizable & readable.
        let t = ((156.0 - lum) / 145.0).clamp(0.22, 0.62);
        rgba_u8(
            (r as f32 + (248.0 - r as f32) * t).round().clamp(0.0, 255.0) as u8,
            (g as f32 + (248.0 - g as f32) * t).round().clamp(0.0, 255.0) as u8,
            (b as f32 + (248.0 - b as f32) * t).round().clamp(0.0, 255.0) as u8,
            255,
        )
    } else {
        pal.accent
    }
}

/// Shrink-wrapped clickable artist name with smooth 140ms hover color interpolation and an
/// expanding hairline underline. Never stretches across empty row width — clicking to the right
/// of the text bubbles straight through to the parent track row.
#[allow(clippy::too_many_arguments)]
pub fn artist_name_link(
    id: impl Into<ElementId>,
    hkey: u64,
    name: impl Into<SharedString>,
    artist_id: u64,
    font_size_px: f32,
    weight: FontWeight,
    base_color: Rgba,
    hover_color: Rgba,
    pal: &GpuiPalette,
    anim_on: bool,
    cx: &mut Context<NimbusGpuiApp>,
) -> AnyElement {
    artist_name_link_with(
        id,
        hkey,
        name,
        artist_id > 0,
        font_size_px,
        weight,
        base_color,
        hover_color,
        pal,
        anim_on,
        cx,
        move |this, cx| {
            if artist_id > 0 {
                this.hub.open_artist(artist_id);
                cx.notify();
            }
        },
    )
}

/// Shrink-wrapped clickable artist name with a custom click action (e.g. closing an overlay
/// before opening the artist profile).
#[allow(clippy::too_many_arguments)]
pub fn artist_name_link_with<F>(
    id: impl Into<ElementId>,
    hkey: u64,
    name: impl Into<SharedString>,
    enabled: bool,
    font_size_px: f32,
    weight: FontWeight,
    base_color: Rgba,
    hover_color: Rgba,
    pal: &GpuiPalette,
    anim_on: bool,
    cx: &mut Context<NimbusGpuiApp>,
    on_click: F,
) -> AnyElement
where
    F: Fn(&mut NimbusGpuiApp, &mut Context<NimbusGpuiApp>) + 'static,
{
    let text = name.into();
    if !enabled {
        return div()
            .max_w_full()
            .min_w_0()
            .text_size(px(font_size_px))
            .font_weight(weight)
            .text_color(base_color)
            .whitespace_nowrap()
            .overflow_hidden()
            .truncate()
            .child(text)
            .into_any_element();
    }
    let ht = hover_progress(hkey, 145.0, anim_on);
    let fg = lerp_rgba(base_color, hover_color, ht);
    let accent_hi = readable_accent(pal);
    let line_col = lerp_rgba(hover_color, accent_hi, 0.25);
    let line_col = Rgba {
        r: line_col.r,
        g: line_col.g,
        b: line_col.b,
        a: ht * 0.85,
    };

    div()
        .id(id)
        .relative()
        .max_w_full()
        .min_w_0()
        .flex()
        .flex_col()
        .pb(px(1.0))
        .cursor_pointer()
        .on_hover(cx.listener(move |_, hovered: &bool, _, cx| {
            set_hover_state(hkey, *hovered);
            cx.notify();
        }))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(cx.listener(move |this, _, _, cx| {
            cx.stop_propagation();
            on_click(this, cx);
        }))
        .child(
            div()
                .max_w_full()
                .min_w_0()
                .text_size(px(font_size_px))
                .font_weight(weight)
                .text_color(fg)
                .whitespace_nowrap()
                .overflow_hidden()
                .truncate()
                .child(text),
        )
        .child(
            div()
                .absolute()
                .left_0()
                .bottom(px(0.0))
                .h(px(1.0))
                .w(gpui::relative(ht))
                .bg(line_col),
        )
        .into_any_element()
}

/// Smoothly animated pill button using `hover_progress` (135ms symmetric ease-out — zero snap!)
/// with tactile press feedback.
#[allow(clippy::too_many_arguments)]
pub fn action_pill_smooth(
    id: impl Into<ElementId>,
    hover_tag: &str,
    label: impl Into<SharedString>,
    bg: Rgba,
    hover_bg: Rgba,
    fg: Rgba,
    hover_fg: Rgba,
    pal: &GpuiPalette,
    animated: bool,
    cx: &mut Context<NimbusGpuiApp>,
) -> gpui::Stateful<gpui::Div> {
    let hkey = hover_key_str(hover_tag);
    let t = hover_progress(hkey, 135.0, animated);
    div()
        .id(id)
        .px(px(13.0))
        .py(px(7.0))
        .rounded(px(999.0))
        .bg(lerp_rgba(bg, hover_bg, t))
        .border_1()
        .border_color(lerp_rgba(pal.border, pal.glass_rim, t))
        .text_xs()
        .font_weight(FontWeight::MEDIUM)
        .text_color(lerp_rgba(fg, hover_fg, t))
        .cursor_pointer()
        .flex_shrink_0()
        .whitespace_nowrap()
        .flex()
        .items_center()
        .justify_center()
        .gap(px(6.0))
        .active(|s| s.opacity(0.72))
        .on_hover(cx.listener(move |_, hovered: &bool, _, cx| {
            set_hover_state(hkey, *hovered);
            cx.notify();
        }))
        .child(label.into())
}

/// Frosted Liquid Glass pill container with balanced ambient elevation shadow & crisp rim.
pub fn glass_capsule(pal: &GpuiPalette, radius: f32) -> gpui::Div {
    let sh_alpha = if pal.is_light { 16 } else { 52 };
    div()
        .rounded(px(radius))
        .bg(pal.glass)
        .border_1()
        .border_color(pal.glass_rim)
        .shadow(vec![
            gpui::BoxShadow {
                color: rgba_u8(0, 0, 0, sh_alpha).into(),
                offset: gpui::point(px(0.0), px(4.0)),
                blur_radius: px(16.0),
                spread_radius: px(0.0),
                inset: false,
            },
            gpui::BoxShadow {
                color: rgba_u8(255, 255, 255, if pal.is_light { 130 } else { 22 }).into(),
                offset: gpui::point(px(0.0), px(0.5)),
                blur_radius: px(0.5),
                spread_radius: px(0.0),
                inset: true,
            },
        ])
        .flex()
        .items_center()
}

/// Animated gliding Liquid Glass pill bar using critically-damped spring physics (`k=320, damp=35.8`).
#[allow(clippy::too_many_arguments)]
pub fn sliding_pill_bar<F>(
    app: &mut NimbusGpuiApp,
    key: &'static str,
    labels: &[SharedString],
    active_idx: Option<usize>,
    pad_x: f32,
    pad_y: f32,
    capsule_bg: Rgba,
    active_bg: Rgba,
    pal: &GpuiPalette,
    is_glass: bool,
    cx: &mut Context<NimbusGpuiApp>,
    on_select: F,
) -> AnyElement
where
    F: Fn(&mut NimbusGpuiApp, usize, &mut Context<NimbusGpuiApp>) + Clone + 'static,
{
    let transp = rgba_u8(0, 0, 0, 0);
    let anim_on = app.hub.prefs.animations_enabled && !app.hub.prefs.performance_profile.is_lite();
    let count = labels.len();

    let spring_pos = if let Some(idx) = active_idx {
        let entry = app
            .pill_springs
            .entry(key)
            .or_insert_with(|| PillSpring::snapped(idx));
        entry.set_target(idx, anim_on);
        Some(entry.pos.clamp(0.0, count.saturating_sub(1) as f32))
    } else {
        None
    };

    let measured = app.pill_layouts.borrow().get(key).cloned();
    let droplet = if let (Some(pos), Some(layout)) = (spring_pos, measured.as_ref())
        && layout.tabs.len() == count
        && count > 0
    {
        let i0 = (pos.floor() as usize).min(count - 1);
        let i1 = (pos.ceil() as usize).min(count - 1);
        let frac = pos - i0 as f32;
        let (x0, w0) = layout.tabs[i0];
        let (x1, w1) = layout.tabs[i1];
        let cur_x = (x0 + (x1 - x0) * frac) - layout.bar_x;
        let cur_w = w0 + (w1 - w0) * frac;
        if cur_w > 4.0 {
            Some((cur_x.max(2.0), cur_w))
        } else {
            None
        }
    } else {
        None
    };
    let has_droplet = droplet.is_some();

    let layouts_for_bar = Rc::clone(&app.pill_layouts);
    let bar_probe = div()
        .absolute()
        .inset_0()
        .child(
            gpui::canvas(
                move |_, _, _| (),
                move |bounds, (), _, _| {
                    let mut map = layouts_for_bar.borrow_mut();
                    let entry = map.entry(key).or_default();
                    entry.bar_x = f32::from(bounds.origin.x);
                    entry.bar_w = f32::from(bounds.size.width);
                    if entry.tabs.len() != count {
                        entry.tabs.resize(count, (0.0, 0.0));
                    }
                },
            )
            .size_full(),
        );

    let mut bar = if is_glass {
        glass_capsule(pal, 999.0)
    } else {
        div()
            .rounded(px(999.0))
            .bg(capsule_bg)
            .border_1()
            .border_color(pal.border)
            .flex()
            .items_center()
    };

    bar = bar
        .relative()
        .p(px(3.0))
        .gap(px(2.0))
        .child(bar_probe);

    if let Some((dx, dw)) = droplet {
        bar = bar.child(
            div()
                .absolute()
                .top(px(3.0))
                .bottom(px(3.0))
                .left(px(dx))
                .w(px(dw))
                .rounded(px(999.0))
                .bg(active_bg)
                .shadow(vec![gpui::BoxShadow {
                    color: rgba_u8(0, 0, 0, if pal.is_light { 16 } else { 42 }).into(),
                    offset: gpui::point(px(0.0), px(2.0)),
                    blur_radius: px(8.0),
                    spread_radius: px(0.0),
                    inset: false,
                }]),
        );
    }

    for (idx, lbl) in labels.iter().enumerate() {
        let is_act = active_idx == Some(idx);
        let hkey = hover_key(key, idx);
        let h_t = hover_progress(hkey, 125.0, anim_on);
        let hover_fill = if pal.is_light {
            rgba_u8(15, 23, 42, 18)
        } else {
            rgba_u8(255, 255, 255, 24)
        };
        let active_hover_fill = if pal.is_light {
            rgba_u8(15, 23, 42, 12)
        } else {
            rgba_u8(255, 255, 255, 18)
        };
        let fallback_bg = if is_act && !has_droplet {
            lerp_rgba(active_bg, active_hover_fill, h_t * 0.65)
        } else if is_act && h_t > 0.002 {
            lerp_rgba(transp, active_hover_fill, h_t)
        } else if !is_act && h_t > 0.002 {
            lerp_rgba(transp, hover_fill, h_t)
        } else {
            transp
        };
        let text_col = if is_act {
            lerp_rgba(
                pal.text_primary,
                if pal.is_light {
                    rgba_u8(10, 12, 18, 255)
                } else {
                    rgba_u8(255, 255, 255, 255)
                },
                h_t * 0.5,
            )
        } else {
            lerp_rgba(pal.text_secondary, pal.text_primary, h_t)
        };
        let layouts_tab = Rc::clone(&app.pill_layouts);
        let tab_probe = div()
            .absolute()
            .inset_0()
            .child(
                gpui::canvas(
                    move |_, _, _| (),
                    move |bounds, (), _, _| {
                        let mut map = layouts_tab.borrow_mut();
                        let entry = map.entry(key).or_default();
                        if entry.tabs.len() != count {
                            entry.tabs.resize(count, (0.0, 0.0));
                        }
                        entry.tabs[idx] = (f32::from(bounds.origin.x), f32::from(bounds.size.width));
                    },
                )
                .size_full(),
            );
        let cb = on_select.clone();
        bar = bar.child(
            div()
                .id((key, idx))
                .relative()
                .px(px(pad_x))
                .py(px(pad_y))
                .rounded(px(999.0))
                .bg(fallback_bg)
                .text_xs()
                .font_weight(if is_act { FontWeight::SEMIBOLD } else { FontWeight::MEDIUM })
                .text_color(text_col)
                .cursor_pointer()
                .active(|s| s.opacity(0.76))
                .on_hover(cx.listener(move |_, hovered: &bool, _, cx| {
                    set_hover_state(hkey, *hovered);
                    cx.notify();
                }))
                .on_click(cx.listener(move |this, _, _, cx| {
                    cb(this, idx, cx);
                }))
                .child(tab_probe)
                .child(lbl.clone()),
        );
    }

    bar.into_any_element()
}

pub fn text_box_display_with_state(
    id: impl Into<ElementId>,
    value: &str,
    placeholder: &str,
    focused: bool,
    secret: bool,
    state: Option<&crate::text_input::TextInputState>,
    pal: &GpuiPalette,
) -> gpui::Stateful<gpui::Div> {
    let border_col = if focused {
        rgba_u8(pal.accent_rgb[0], pal.accent_rgb[1], pal.accent_rgb[2], 190)
    } else {
        pal.border
    };
    let sel_bg = rgba_u8(pal.accent_rgb[0], pal.accent_rgb[1], pal.accent_rgb[2], 92);
    let mut box_el = div()
        .id(id)
        .h(px(36.0))
        .px(px(12.0))
        .rounded(px(pal.btn_rounding))
        .bg(pal.surface)
        .border_1()
        .border_color(border_col)
        .flex()
        .items_center()
        .overflow_hidden()
        .cursor_text()
        .text_sm();

    if value.is_empty() {
        box_el = box_el.text_color(pal.text_secondary);
        if focused {
            box_el = box_el
                .child(div().w(px(1.5)).h(px(16.0)).mr(px(1.0)).bg(pal.accent))
                .child(placeholder.to_string());
        } else {
            box_el = box_el.child(placeholder.to_string());
        }
        return box_el;
    }

    if secret {
        let masked = "•".repeat(value.chars().count().min(32));
        return box_el
            .text_color(pal.text_primary)
            .child(if focused { format!("{masked}|") } else { masked });
    }

    if !focused {
        return box_el.text_color(pal.text_primary).child(value.to_string());
    }

    let fallback_state = crate::text_input::TextInputState::at_end(value);
    let st = state.unwrap_or(&fallback_state);
    let parts = crate::text_input::render_parts(value, st);
    let mut row = div()
        .flex()
        .items_center()
        .whitespace_nowrap()
        .text_color(pal.text_primary);
    if !parts.before_sel.is_empty() {
        row = row.child(parts.before_sel.to_string());
    }
    if !parts.selected.is_empty() {
        row = row.child(
            div()
                .bg(sel_bg)
                .rounded(px(3.0))
                .text_color(pal.text_primary)
                .child(parts.selected.to_string()),
        );
    } else {
        row = row.child(div().w(px(1.5)).h(px(16.0)).bg(pal.accent));
    }
    if !parts.after_sel.is_empty() {
        row = row.child(parts.after_sel.to_string());
    }
    box_el.child(row)
}

/// Borderless track tile with hover play overlay, active indicator, quick-like heart & Mood Lens trigger.
#[allow(clippy::too_many_arguments)]
pub fn borderless_track_tile(
    app: &mut NimbusGpuiApp,
    id_prefix: &'static str,
    idx: usize,
    track: &Track,
    queue: Arc<Vec<Track>>,
    tile_w: f32,
    is_playing_track: bool,
    unavailable: bool,
    pal: &GpuiPalette,
    cx: &mut Context<NimbusGpuiApp>,
) -> AnyElement {
    let art_url = track
        .small_artwork_url()
        .or_else(|| track.best_artwork_url())
        .unwrap_or_default();
    let art = app.images.get_or_load(&art_url);
    let track_id = track.id;
    let liked = app.hub.liked_ids.contains(&track_id);
    let q_hov = Arc::clone(&queue);
    let q_ctx = Arc::clone(&queue);
    let q_like = Arc::clone(&queue);
    let q_next = Arc::clone(&queue);
    let q_end = Arc::clone(&queue);
    let q_hide = Arc::clone(&queue);
    let artist_id = track.user.id;
    let transp = rgba_u8(0, 0, 0, 0);
    let play_fg = if pal.is_light {
        rgba_u8(255, 255, 255, 255)
    } else {
        rgba_u8(18, 18, 18, 255)
    };
    let hover_slot = tile_hover_slot(id_prefix, idx);
    let h_t = app.anims.value(hover_slot, 0.0).clamp(0.0, 1.0);
    let pad_in = 8.0;
    let cover_sz = (tile_w - pad_in * 2.0).max(64.0);
    let card_r = pal.card_rounding.min(20.0);
    let rounding = (card_r - 6.0).max(10.0);
    let acc = pal.accent_rgb;
    let card_bg = if pal.is_legacy {
        lerp_rgba(pal.card, pal.card_hover, h_t)
    } else {
        lerp_rgba(pal.glass, pal.glass_elevated, h_t * 0.42)
    };
    let glass_wash = linear_gradient(
        135.0,
        linear_color_stop(
            rgba_u8(
                acc[0],
                acc[1],
                acc[2],
                (if pal.is_light { 24.0 } else { 32.0 } + h_t * if pal.is_light { 16.0 } else { 22.0 })
                    .round() as u8,
            ),
            0.0,
        ),
        linear_color_stop(rgba_u8(acc[0], acc[1], acc[2], 0), 0.78),
    );
    let rim_rgb = if pal.is_light {
        rc_ui_core::theme::adaptive_tint_rgb(24, acc, 0.14, None)
    } else {
        rc_ui_core::theme::adaptive_tint_rgb(244, acc, 0.12, None)
    };
    let rim_alpha = (if pal.is_light { 42.0 } else { 46.0 }
        + h_t * if pal.is_light { 34.0 } else { 48.0 })
        .round() as u8;
    let rim_col = rgba_u8(rim_rgb[0], rim_rgb[1], rim_rgb[2], rim_alpha);

    let mut tile = div()
        .id((id_prefix, idx * 4))
        .relative()
        .w(px(tile_w))
        .p(px(pad_in))
        .flex_shrink_0()
        .rounded(px(card_r))
        .overflow_hidden()
        .bg(card_bg)
        // 1px rim enables the D3D11 Snell refraction + frosted glass blur shader on tiles.
        .border_1()
        .border_color(rim_col)
        .shadow(vec![gpui::BoxShadow {
            color: rgba_u8(0, 0, 0, if pal.is_light { 14 } else { 36 }).into(),
            offset: point(px(0.0), px(4.0 + h_t * 2.0)),
            blur_radius: px(14.0 + h_t * 6.0),
            spread_radius: px(-3.0),
            inset: false,
        }])
        .cursor_pointer()
        .active(|s| s.opacity(0.84))
        .flex()
        .flex_col()
        .gap(px(8.0))
        .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
            this.anims.animate(
                hover_slot,
                if *hovered { 1.0 } else { 0.0 },
                AnimKind::PageSwitch,
            );
            if *hovered {
                let tr = q_hov
                    .get(idx)
                    .filter(|t| t.id == track_id)
                    .or_else(|| q_hov.iter().find(|t| t.id == track_id));
                if let Some(u) = tr.and_then(|t| t.small_artwork_url().or_else(|| t.best_artwork_url())) {
                    this.set_hovered_cover_url(&u);
                }
            } else {
                this.clear_hovered_cover();
            }
            cx.notify();
        }))
        .on_click(cx.listener(move |this, _, _, cx| {
            if is_playing_track {
                this.player_toggle_play_pause();
            } else {
                let play_idx = queue
                    .get(idx)
                    .filter(|t| t.id == track_id)
                    .map(|_| idx)
                    .or_else(|| queue.iter().position(|t| t.id == track_id))
                    .unwrap_or(0);
                this.player_play_queue((*queue).clone(), play_idx);
            }
            cx.notify();
        }))
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                if let Some(tr) = q_ctx
                    .get(idx)
                    .filter(|t| t.id == track_id)
                    .or_else(|| q_ctx.iter().find(|t| t.id == track_id))
                {
                    this.open_track_context_menu(tr.clone(), ev.position);
                }
                cx.stop_propagation();
                cx.notify();
            }),
        );
    if !pal.is_legacy {
        tile = tile.child(
            div()
                .absolute()
                .inset_0()
                .rounded(px(card_r))
                .bg(glass_wash),
        );
    }

    if unavailable {
        tile = tile.opacity(0.48);
    }

    tile.child(
        div()
            .relative()
            .w(px(cover_sz))
            .h(px(cover_sz))
            .rounded(px(rounding))
            .overflow_hidden()
            .child(artwork_box(art, cover_sz, rounding, pal))
            .children(if is_playing_track {
                Some(
                    div()
                        .absolute()
                        .bottom(px(8.0))
                        .right(px(8.0))
                        .w(px(32.0))
                        .h(px(32.0))
                        .rounded(px(16.0))
                        .bg(pal.accent)
                        .shadow(vec![gpui::BoxShadow {
                            color: rgba_u8(0, 0, 0, 72).into(),
                            offset: gpui::point(px(0.0), px(2.0)),
                            blur_radius: px(8.0),
                            spread_radius: px(0.0),
                            inset: false,
                        }])
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(icon_svg("icons/wave.svg").size(px(15.0)).text_color(play_fg))
                        .into_any_element(),
                )
            } else if h_t > 0.005 {
                Some(
                    div()
                        .absolute()
                        .inset_0()
                        .rounded(px(rounding))
                        .bg(linear_gradient(
                            180.0,
                            linear_color_stop(rgba_u8(255, 255, 255, (h_t * 26.0) as u8), 0.0),
                            linear_color_stop(rgba_u8(0, 0, 0, (h_t * 42.0) as u8), 1.0),
                        ))
                        .opacity(h_t)
                        .child(
                            div()
                                .absolute()
                                .right(px(8.0))
                                .bottom(px((5.0 + h_t * 3.0).round()))
                                .w(px(34.0))
                                .h(px(34.0))
                                .rounded(px(17.0))
                                .bg(pal.text_primary)
                                .shadow(vec![gpui::BoxShadow {
                                    color: rgba_u8(0, 0, 0, 76).into(),
                                    offset: gpui::point(px(0.0), px(2.0)),
                                    blur_radius: px(8.0),
                                    spread_radius: px(0.0),
                                    inset: false,
                                }])
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(icon_svg("icons/play.svg").size(px(14.0)).text_color(play_fg)),
                        )
                        .child(
                            div()
                                .absolute()
                                .top(px(6.0))
                                .right(px(6.0))
                                .px(px(3.0))
                                .py(px(3.0))
                                .rounded(px(999.0))
                                .bg(rgba_u8(12, 12, 16, 178))
                                .border_1()
                                .border_color(rgba_u8(255, 255, 255, 38))
                                .flex()
                                .items_center()
                                .gap(px(2.0))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .child(
                                    icon_btn(
                                        (id_prefix, idx * 4 + 1),
                                        "icons/next.svg",
                                        22.0,
                                        11.0,
                                        rgba_u8(245, 245, 245, 255),
                                        transp,
                                        rgba_u8(255, 255, 255, 38),
                                    )
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        if let Some(tr) = q_next
                                            .get(idx)
                                            .filter(|t| t.id == track_id)
                                            .or_else(|| q_next.iter().find(|t| t.id == track_id))
                                        {
                                            this.player_enqueue_next(tr.clone());
                                        }
                                        cx.notify();
                                    })),
                                )
                                .child(
                                    icon_btn(
                                        (id_prefix, idx * 4 + 100_000),
                                        "icons/queue.svg",
                                        22.0,
                                        11.0,
                                        rgba_u8(245, 245, 245, 255),
                                        transp,
                                        rgba_u8(255, 255, 255, 38),
                                    )
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        if let Some(tr) = q_end
                                            .get(idx)
                                            .filter(|t| t.id == track_id)
                                            .or_else(|| q_end.iter().find(|t| t.id == track_id))
                                        {
                                            this.player_enqueue_end(tr.clone());
                                        }
                                        cx.notify();
                                    })),
                                )
                                .children((artist_id != 0).then(|| {
                                    icon_btn(
                                        (id_prefix, idx * 4 + 200_000),
                                        "icons/close.svg",
                                        22.0,
                                        10.5,
                                        rgba_u8(248, 130, 140, 255),
                                        transp,
                                        rgba_u8(248, 92, 108, 60),
                                    )
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        if let Some(tr) = q_hide
                                            .get(idx)
                                            .filter(|t| t.id == track_id)
                                            .or_else(|| q_hide.iter().find(|t| t.id == track_id))
                                        {
                                            let uname = tr.user.display_name().to_string();
                                            this.hub.hide_channel(artist_id, &uname);
                                            this.hub.push_toast_with_kind(
                                                rc_ui_core::hub::ToastKind::Info,
                                                format!(
                                                    "{}: {uname}",
                                                    loc("Channel hidden", "Канал скрыт")
                                                ),
                                            );
                                        }
                                        cx.notify();
                                    }))
                                })),
                        )
                        .into_any_element(),
                )
            } else {
                None
            }),
    )
    .child(
        div()
            .w_full()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(4.0))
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
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(if is_playing_track { pal.accent } else { pal.text_primary })
                                    .whitespace_nowrap()
                                    .overflow_hidden()
                                    .truncate()
                                    .child(track.title.clone()),
                            )
                            .children(if unavailable {
                                Some(unavailable_badge(pal))
                            } else {
                                None
                            }),
                    )
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .child(artist_name_link(
                                (id_prefix, idx * 4 + 2),
                                hover_key(id_prefix, idx * 4 + 2),
                                track.user.display_name().to_string(),
                                artist_id,
                                12.0,
                                FontWeight::NORMAL,
                                pal.text_secondary,
                                pal.text_primary,
                                pal,
                                app.hub.prefs.animations_enabled
                                    && !app.hub.prefs.performance_profile.is_lite(),
                                cx,
                            )),
                    ),
            )
            .child(
                icon_btn(
                    (id_prefix, idx * 4 + 3),
                    if liked { "icons/heart_filled.svg" } else { "icons/heart.svg" },
                    26.0,
                    14.0,
                    if liked { pal.heart_red } else { pal.text_muted },
                    transp,
                    pal.surface_hover,
                )
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    if let Some(tr) = q_like
                        .get(idx)
                        .filter(|t| t.id == track_id)
                        .or_else(|| q_like.iter().find(|t| t.id == track_id))
                    {
                        this.trigger_like(tr);
                    }
                    cx.notify();
                })),
            ),
    )
    .into_any_element()
}

/// Borderless playlist / mix tile with hover Mood Lens & crisp typography.
#[allow(clippy::too_many_arguments)]
pub fn borderless_playlist_tile(
    app: &mut NimbusGpuiApp,
    id_prefix: &'static str,
    idx: usize,
    pl: &Playlist,
    subtitle: String,
    tile_w: f32,
    pal: &GpuiPalette,
    cx: &mut Context<NimbusGpuiApp>,
) -> AnyElement {
    borderless_playlist_tile_arc(
        app,
        id_prefix,
        idx,
        Arc::new(pl.clone()),
        subtitle,
        tile_w,
        pal,
        cx,
    )
}

/// Zero-extra-clone variant when the caller already owns an `Arc<Playlist>`.
#[allow(clippy::too_many_arguments)]
pub fn borderless_playlist_tile_arc(
    app: &mut NimbusGpuiApp,
    id_prefix: &'static str,
    idx: usize,
    pl: Arc<Playlist>,
    subtitle: String,
    tile_w: f32,
    pal: &GpuiPalette,
    cx: &mut Context<NimbusGpuiApp>,
) -> AnyElement {
    let art_url = pl
        .small_artwork_url()
        .or_else(|| pl.best_artwork_url())
        .unwrap_or_default();
    let art = app.images.get_or_load(&art_url);
    let hover_url = art_url.clone();
    let pl_click = Arc::clone(&pl);
    let pl_ctx = Arc::clone(&pl);
    let is_album = pl.is_album_or_release();
    let kind_badge = if is_album {
        Some(loc(pl.release_kind_en(), pl.release_kind_ru()))
    } else {
        None
    };
    let play_fg = if pal.is_light {
        rgba_u8(255, 255, 255, 255)
    } else {
        rgba_u8(18, 18, 18, 255)
    };
    let hover_slot = tile_hover_slot(id_prefix, idx);
    let h_t = app.anims.value(hover_slot, 0.0).clamp(0.0, 1.0);
    let pad_in = 8.0;
    let cover_sz = (tile_w - pad_in * 2.0).max(64.0);
    let card_r = pal.card_rounding.min(20.0);
    let rounding = (card_r - 6.0).max(10.0);
    let acc = pal.accent_rgb;
    let glass_wash = linear_gradient(
        135.0,
        linear_color_stop(
            rgba_u8(
                acc[0],
                acc[1],
                acc[2],
                (if pal.is_light { 26.0 } else { 34.0 } + h_t * if pal.is_light { 16.0 } else { 22.0 })
                    .round() as u8,
            ),
            0.0,
        ),
        linear_color_stop(rgba_u8(acc[0], acc[1], acc[2], 0), 0.78),
    );
    let rim_rgb = if pal.is_light {
        rc_ui_core::theme::adaptive_tint_rgb(24, acc, 0.14, None)
    } else {
        rc_ui_core::theme::adaptive_tint_rgb(244, acc, 0.12, None)
    };
    let rim_alpha = (if pal.is_light { 44.0 } else { 48.0 }
        + h_t * if pal.is_light { 34.0 } else { 48.0 })
        .round() as u8;
    let rim_col = rgba_u8(rim_rgb[0], rim_rgb[1], rim_rgb[2], rim_alpha);

    let mut tile = div()
        .id((id_prefix, idx))
        .relative()
        .w(px(tile_w))
        .p(px(pad_in))
        .flex_shrink_0()
        .rounded(px(card_r))
        .overflow_hidden()
        .bg(if pal.is_legacy {
            lerp_rgba(pal.card, pal.card_hover, h_t)
        } else {
            lerp_rgba(pal.glass, pal.glass_elevated, h_t * 0.42)
        })
        // 1px rim enables the D3D11 Snell refraction + frosted glass blur shader on playlist tiles.
        .border_1()
        .border_color(rim_col)
        .shadow(vec![gpui::BoxShadow {
            color: rgba_u8(0, 0, 0, if pal.is_light { 14 } else { 36 }).into(),
            offset: point(px(0.0), px(4.0 + h_t * 2.0)),
            blur_radius: px(14.0 + h_t * 6.0),
            spread_radius: px(-3.0),
            inset: false,
        }])
        .cursor_pointer()
        .active(|s| s.opacity(0.84))
        .flex()
        .flex_col()
        .gap(px(8.0))
        .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
            this.anims.animate(
                hover_slot,
                if *hovered { 1.0 } else { 0.0 },
                AnimKind::PageSwitch,
            );
            if *hovered {
                this.set_hovered_cover_url(&hover_url);
            } else {
                this.clear_hovered_cover();
            }
            cx.notify();
        }))
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                cx.stop_propagation();
                this.open_playlist_context_menu((*pl_ctx).clone(), ev.position);
                cx.notify();
            }),
        )
        .on_click(cx.listener(move |this, _, _, cx| {
            this.hub.open_playlist_ref(&pl_click);
            cx.notify();
        }));
    if !pal.is_legacy {
        tile = tile.child(
            div()
                .absolute()
                .inset_0()
                .rounded(px(card_r))
                .bg(glass_wash),
        );
    }

    tile.child(
            div()
                .relative()
                .w(px(cover_sz))
                .h(px(cover_sz))
                .rounded(px(rounding))
                .overflow_hidden()
                .child(artwork_box(art, cover_sz, rounding, pal))
                .children(kind_badge.map(|lbl| {
                    div()
                        .absolute()
                        .top(px(7.0))
                        .left(px(7.0))
                        .px(px(7.0))
                        .py(px(2.0))
                        .rounded(px(999.0))
                        .bg(rgba_u8(14, 16, 22, 198))
                        .border_1()
                        .border_color(rgba_u8(255, 255, 255, 42))
                        .text_size(px(9.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgba_u8(248, 250, 255, 245))
                        .child(lbl)
                }))
                .children((h_t > 0.005).then(|| {
                    div()
                        .absolute()
                        .inset_0()
                        .rounded(px(rounding))
                        .bg(linear_gradient(
                            180.0,
                            linear_color_stop(rgba_u8(255, 255, 255, (h_t * 26.0) as u8), 0.0),
                            linear_color_stop(rgba_u8(0, 0, 0, (h_t * 42.0) as u8), 1.0),
                        ))
                        .opacity(h_t)
                        .child(
                            div()
                                .absolute()
                                .right(px(8.0))
                                .bottom(px((5.0 + h_t * 3.0).round()))
                                .w(px(34.0))
                                .h(px(34.0))
                                .rounded(px(17.0))
                                .bg(pal.text_primary)
                                .shadow(vec![gpui::BoxShadow {
                                    color: rgba_u8(0, 0, 0, 76).into(),
                                    offset: gpui::point(px(0.0), px(2.0)),
                                    blur_radius: px(8.0),
                                    spread_radius: px(0.0),
                                    inset: false,
                                }])
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(icon_svg("icons/play.svg").size(px(14.0)).text_color(play_fg)),
                        )
                })),
        )
        .child(
            div()
                .w_full()
                .px(px(2.0))
                .flex()
                .flex_col()
                .gap(px(1.5))
                .child(
                    div()
                        .w_full()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(pal.text_primary)
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .truncate()
                        .child(clean_playlist_title(&pl.title).to_string()),
                )
                .child(
                    div()
                        .w_full()
                        .text_size(px(11.0))
                        .text_color(pal.text_secondary)
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .truncate()
                        .child(subtitle),
                ),
        )
        .into_any_element()
}

/// Single-canvas SoundCloud waveform with mirrored reflection & click-to-seek (zero per-bar DOM overhead).
#[allow(clippy::too_many_arguments)]
pub fn interactive_waveform<F>(
    id: (&'static str, usize),
    track_id: u64,
    peaks: Option<&[f32]>,
    progress: f32,
    is_playing: bool,
    style: WaveStyle,
    spectrum: Option<&[f32]>,
    height_px: f32,
    segs: usize,
    pal: &GpuiPalette,
    cx: &mut Context<NimbusGpuiApp>,
    on_seek: F,
) -> AnyElement
where
    F: Fn(&mut NimbusGpuiApp, f32, &mut Context<NimbusGpuiApp>) + 'static,
{
    let segs = segs.max(8);
    let upper_max = (height_px * 0.66).max(12.0);
    let lower_max = (height_px * 0.26).max(4.0);
    let mirrored = !matches!(style, WaveStyle::ClassicBars);
    let use_fft = matches!(style, WaveStyle::LiveFftSpectrum) && is_playing;

    let mut amps = Vec::with_capacity(segs);
    for b in 0..segs {
        let amp = if use_fft
            && let Some(sp) = spectrum
            && !sp.is_empty()
        {
            let bin = (b * sp.len()) / segs;
            (0.24 + sp[bin.min(sp.len() - 1)] * 0.95).clamp(0.18, 1.0)
        } else {
            peaks
                .filter(|p| !p.is_empty())
                .and_then(|p| p.get((b * p.len()) / segs).copied())
                .unwrap_or_else(|| {
                    let ph = (track_id as f32 * 0.37 + b as f32 * 0.52).sin().abs();
                    0.28 + ph * 0.56
                })
                .clamp(0.16, 1.0)
        };
        amps.push(amp);
    }

    let col_played_top = pal.accent;
    let col_active_top = rgba_u8(pal.accent_rgb[0], pal.accent_rgb[1], pal.accent_rgb[2], 95);
    let col_idle_top = pal.surface_hover;
    let col_played_bot = rgba_u8(pal.accent_rgb[0], pal.accent_rgb[1], pal.accent_rgb[2], 120);
    let col_idle_bot = pal.surface;

    let bounds_cell = Rc::new(Cell::new((0.0_f32, 1.0_f32)));
    let bounds_paint = Rc::clone(&bounds_cell);
    let bounds_click = Rc::clone(&bounds_cell);

    let wave_canvas = gpui::canvas(
        move |_, _, _| (),
        move |bounds, (), window, _| {
            let ox = f32::from(bounds.origin.x);
            let oy = f32::from(bounds.origin.y);
            let w = f32::from(bounds.size.width).max(1.0);
            let h = f32::from(bounds.size.height).max(1.0);
            bounds_paint.set((ox, w));

            let gap = 1.5_f32;
            let bar_w = ((w - gap * (segs.saturating_sub(1)) as f32) / segs as f32).max(1.0);
            let mid_y = if mirrored {
                oy + (h - (upper_max + lower_max + 1.0)) * 0.5 + upper_max
            } else {
                oy + h - 2.0
            };
            let radii = Corners::all(px(1.5));

            for (b, &amp) in amps.iter().enumerate() {
                let x = ox + b as f32 * (bar_w + gap);
                let frac = (b as f32 + 0.5) / segs as f32;
                let played = is_playing && frac <= progress;
                let top_h = (amp * upper_max).max(4.0);
                let top_col = if played {
                    col_played_top
                } else if is_playing {
                    col_active_top
                } else {
                    col_idle_top
                };
                let mut top_q = fill(
                    Bounds::new(point(px(x), px(mid_y - top_h)), size(px(bar_w), px(top_h))),
                    top_col,
                );
                top_q.corner_radii = radii;
                window.paint_quad(top_q);

                if mirrored {
                    let bot_h = (amp * lower_max).max(2.0);
                    let bot_col = if played { col_played_bot } else { col_idle_bot };
                    let mut bot_q = fill(
                        Bounds::new(point(px(x), px(mid_y + 1.0)), size(px(bar_w), px(bot_h))),
                        bot_col,
                    );
                    bot_q.corner_radii = radii;
                    window.paint_quad(bot_q);
                }
            }
        },
    )
    .size_full();

    div()
        .id(id)
        .w_full()
        .h(px(height_px))
        .cursor_pointer()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                let (ox, w) = bounds_click.get();
                let frac = ((f32::from(ev.position.x) - ox) / w.max(1.0)).clamp(0.0, 1.0);
                on_seek(this, frac, cx);
            }),
        )
        .child(wave_canvas)
        .into_any_element()
}
