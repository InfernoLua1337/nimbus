use crate::app::NimbusGpuiApp;
use crate::season::SeasonMode;
use crate::text_input::ActiveTextField;
use crate::theme::{GpuiPalette, backdrop_appearance, rgba_u8};
use crate::views::{action_pill, section_card, sliding_pill_bar, text_box_display};
use gpui::{
    AnyElement, Bounds, ClipboardItem, Context, Corners, FontWeight, MouseButton, MouseDownEvent,
    MouseMoveEvent, SharedString, div, fill, linear_color_stop, linear_gradient, point, prelude::*,
    px, size,
};
use rc_audio::{AudioDeviceHealth, DiscordRpcConfig, DspConfig, DspPreset, EQ_LABELS, PlaybackSnapshot};
use rc_core::JamConnectionStatus;
use rc_net::{DesyncStrategy, NetMode};
use rc_ui_core::i18n::{LanguageSetting, init_language, is_russian, loc, tr};
use rc_ui_core::prefs::{
    CloseBehavior, DiscordStatusDisplayPref, GameMode, NowPlayingSide,
};
use rc_ui_core::theme::{ClassicVariant, DwmBackdrop, UiMode, WaveStyle};
use std::cell::Cell;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

static GAME_MODE_ACTIVE: AtomicBool = AtomicBool::new(false);
static GAME_MODE_REPORTED: AtomicBool = AtomicBool::new(false);

/// Updates the live Game Mode activity state reported by `app.rs`.
pub fn set_game_mode_active(active: bool) {
    GAME_MODE_ACTIVE.store(active, Ordering::Relaxed);
    GAME_MODE_REPORTED.store(true, Ordering::Relaxed);
}

/// Returns the cached Game Mode state updated by the background monitor (zero Win32 syscalls on UI thread).
#[inline]
pub fn is_game_mode_active() -> bool {
    GAME_MODE_ACTIVE.load(Ordering::Relaxed)
}

fn game_mode_status(mode: GameMode) -> (bool, bool, &'static str) {
    match mode {
        GameMode::Off => (false, false, loc("Off", "Выключен")),
        GameMode::AlwaysOn => (true, true, loc("Active", "Активен")),
        GameMode::AutoFullscreen => {
            let active = if GAME_MODE_REPORTED.load(Ordering::Relaxed) {
                GAME_MODE_ACTIVE.load(Ordering::Relaxed)
            } else {
                static CACHE: OnceLock<Mutex<Option<(Instant, bool)>>> = OnceLock::new();
                let lock = CACHE.get_or_init(|| Mutex::new(None));
                let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
                let now = Instant::now();
                match *guard {
                    Some((ts, val)) if now.duration_since(ts) < Duration::from_secs(1) => val,
                    _ => {
                        let val = rc_ui_core::win_sys::is_fullscreen_game_active();
                        *guard = Some((now, val));
                        val
                    }
                }
            };
            if active {
                (true, true, loc("Active", "Активен"))
            } else {
                (false, true, loc("Standby", "Ожидание"))
            }
        }
    }
}

fn sample_spectrum_smooth(spectrum: &[f32; 48], u: f32) -> f32 {
    let max_idx = (spectrum.len() - 1) as f32;
    let pos = (u.clamp(0.0, 1.0) * max_idx).clamp(0.0, max_idx);
    let i0 = pos.floor() as usize;
    let i1 = (i0 + 1).min(spectrum.len() - 1);
    let frac = pos - i0 as f32;
    let v_lin = spectrum[i0] * (1.0 - frac) + spectrum[i1] * frac;
    // Gentle 3-tap neighborhood blend for silky Pro-Q 4 analyzer silhouette
    let im = i0.saturating_sub(1);
    let ip = (i1 + 1).min(spectrum.len() - 1);
    (spectrum[im] * 0.16 + v_lin * 0.68 + spectrum[ip] * 0.16).clamp(0.0, 1.0)
}

fn hz_to_x_norm(hz: f32) -> f32 {
    ((hz.clamp(20.0, 20000.0) / 20.0).ln() / (20000.0_f32 / 20.0).ln()).clamp(0.0, 1.0)
}

fn x_norm_to_hz(x: f32) -> f32 {
    20.0 * (20000.0_f32 / 20.0).powf(x.clamp(0.0, 1.0))
}

fn db_to_y_norm(db: f32) -> f32 {
    (0.5 - (db.clamp(-12.0, 12.0) / 24.0)).clamp(0.0, 1.0)
}

fn y_norm_to_db(y: f32) -> f32 {
    ((0.5 - y.clamp(0.0, 1.0)) * 24.0).clamp(-12.0, 12.0)
}

/// Interactive Equalizer card in Settings supporting two modes:
/// 0 = Pro-Q 4 visual frequency-response curve with live FFT & draggable nodes
/// 1 = Classic 10-band vertical sliders
fn render_equalizer_section(
    app: &mut NimbusGpuiApp,
    snap: &PlaybackSnapshot,
    pal: &GpuiPalette,
    cx: &mut Context<NimbusGpuiApp>,
) -> AnyElement {
    let cfg = app.audio.dsp_config();
    let act_bg = pal.pill_active_bg;
    let act_fg = pal.pill_active_fg;
    let mode_idx = (app.eq_view_mode as usize).min(1);
    let sel_band = app.eq_selected_band.min(9);

    let mode_labels = [
        SharedString::from(loc("Curve (Pro-Q 4)", "Кривая (Pro-Q 4)")),
        SharedString::from(loc("Sliders", "Ползунки")),
    ];
    let mode_switcher = sliding_pill_bar(
        app,
        "set_eq_mode",
        &mode_labels,
        Some(mode_idx),
        12.0,
        5.0,
        pal.surface,
        pal.glass_elevated,
        pal,
        false,
        cx,
        |this, idx, cx| {
            this.eq_view_mode = idx as u8;
            cx.notify();
        },
    );

    // Preset row
    let presets = [
        DspPreset::Flat,
        DspPreset::BassBoost,
        DspPreset::UltraBass,
        DspPreset::PhonkHard,
        DspPreset::Electronic,
        DspPreset::VocalClarity,
        DspPreset::SlowedReverb,
        DspPreset::Nightcore,
        DspPreset::LoFiWarm,
        DspPreset::ClubHall,
        DspPreset::NightDrive,
    ];
    let mut preset_row = div().flex().flex_wrap().gap(px(6.0));
    for (i, p) in presets.into_iter().enumerate() {
        let sel = cfg.preset == p;
        preset_row = preset_row.child(
            action_pill(
                ("eq_pre", i),
                p.title(),
                if sel { act_bg } else { pal.surface },
                if sel { act_fg } else { pal.text_primary },
                pal,
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                let mut next = DspConfig::from_preset(p);
                let prev = this.audio.dsp_config();
                next.normalize_loudness = prev.normalize_loudness;
                next.target_lufs = prev.target_lufs;
                next.crossfade_secs = prev.crossfade_secs;
                next.skip_silence = prev.skip_silence;
                next.sweet_fades = prev.sweet_fades;
                next.auto_headroom = prev.auto_headroom;
                this.audio.update_dsp(next.clone());
                this.save_dsp_config(next);
                cx.notify();
            })),
        );
    }

    // Main EQ body: Pro-Q 4 visual curve OR Classic vertical faders
    let eq_body: AnyElement = if mode_idx == 0 {
        let acc = pal.accent_rgb;
        let spectrum = app.animated_spectrum;
        let has_spectrum = snap.state.is_active() || spectrum.iter().any(|&v| v > 0.004);
        let cfg_draw = cfg.clone();
        let canvas_bounds = Rc::new(Cell::new((0.0_f32, 0.0_f32, 600.0_f32, 224.0_f32)));
        let cb_paint = Rc::clone(&canvas_bounds);
        let cb_down = Rc::clone(&canvas_bounds);
        let cb_move = Rc::clone(&canvas_bounds);

        const PAD_L: f32 = 34.0;
        const PAD_R: f32 = 16.0;
        const PAD_T: f32 = 16.0;
        const PAD_B: f32 = 24.0;

        let curve_canvas = gpui::canvas(
            move |_, _, _| (),
            move |bounds, (), window, _| {
                let ox = f32::from(bounds.origin.x);
                let oy = f32::from(bounds.origin.y);
                let w = f32::from(bounds.size.width).max(120.0);
                let h = f32::from(bounds.size.height).max(120.0);
                cb_paint.set((ox, oy, w, h));

                let plot_x = ox + PAD_L;
                let plot_y = oy + PAD_T;
                let plot_w = (w - PAD_L - PAD_R).max(40.0);
                let plot_h = (h - PAD_T - PAD_B).max(40.0);
                let bottom_y = plot_y + plot_h;
                let zero_y = plot_y + plot_h * 0.5;

                // Subtle horizontal dB grid (+12, +6, 0, -6, -12)
                for &db in &[12.0_f32, 6.0, 0.0, -6.0, -12.0] {
                    let y = plot_y + db_to_y_norm(db) * plot_h;
                    let col = if db.abs() < 0.1 {
                        rgba_u8(255, 255, 255, 58)
                    } else {
                        rgba_u8(255, 255, 255, 16)
                    };
                    window.paint_quad(fill(
                        Bounds::new(point(px(plot_x), px(y)), size(px(plot_w), px(1.0))),
                        col,
                    ));
                }

                // Vertical log-Hz grid lines
                for &hz in &cfg_draw.eq_centers {
                    let x = plot_x + hz_to_x_norm(hz) * plot_w;
                    window.paint_quad(fill(
                        Bounds::new(point(px(x), px(plot_y)), size(px(1.0), px(plot_h))),
                        rgba_u8(255, 255, 255, 15),
                    ));
                }

                // Delicate anti-aliased FFT spectrum analyzer silhouette behind the EQ curve
                if has_spectrum {
                    let spec_steps = 128usize;
                    let mut spec_pts = Vec::with_capacity(spec_steps + 1);
                    for i in 0..=spec_steps {
                        let u = i as f32 / spec_steps as f32;
                        let amp = sample_spectrum_smooth(&spectrum, u).powf(0.86);
                        let x = plot_x + u * plot_w;
                        let y = (bottom_y - amp * plot_h * 0.84)
                            .clamp(plot_y + 2.0, bottom_y.max(plot_y + 2.0));
                        spec_pts.push(point(px(x), px(y)));
                    }

                    // Soft translucent spectrum fill fading smoothly to floor
                    let mut spec_fill = gpui::PathBuilder::fill();
                    spec_fill.move_to(point(px(plot_x), px(bottom_y)));
                    for p in &spec_pts {
                        spec_fill.line_to(*p);
                    }
                    spec_fill.line_to(point(px(plot_x + plot_w), px(bottom_y)));
                    spec_fill.close();
                    if let Ok(path) = spec_fill.build() {
                        let sr = acc[0].saturating_add(40);
                        let sg = acc[1].saturating_add(40);
                        let sb = acc[2].saturating_add(50);
                        window.paint_path(
                            path,
                            linear_gradient(
                                180.0,
                                linear_color_stop(rgba_u8(sr, sg, sb, 34), 0.0),
                                linear_color_stop(rgba_u8(sr, sg, sb, 3), 1.0),
                            ),
                        );
                    }

                    // Thin crisp analyzer trace line
                    let mut spec_stroke = gpui::PathBuilder::stroke(px(1.0));
                    spec_stroke.move_to(spec_pts[0]);
                    for p in &spec_pts[1..] {
                        spec_stroke.line_to(*p);
                    }
                    if let Ok(path) = spec_stroke.build() {
                        window.paint_path(path, rgba_u8(215, 224, 245, 76));
                    }
                }

                // True composite cascaded biquad frequency-response curve (smooth vector path)
                let eq_on = cfg_draw.eq_enabled;
                let curve_steps = 256usize;
                let mut curve_pts: Vec<(f32, f32)> = Vec::with_capacity(curve_steps + 1);
                for c in 0..=curve_steps {
                    let u = c as f32 / curve_steps as f32;
                    let hz = x_norm_to_hz(u);
                    let db = if eq_on {
                        cfg_draw.frequency_response_db(48_000.0, hz).clamp(-12.0, 12.0)
                    } else {
                        0.0
                    };
                    let x = plot_x + u * plot_w;
                    let y = plot_y + db_to_y_norm(db) * plot_h;
                    curve_pts.push((x, y));
                }

                let stroke_col = if eq_on {
                    rgba_u8(
                        acc[0].saturating_add(52),
                        acc[1].saturating_add(52),
                        acc[2].saturating_add(52),
                        255,
                    )
                } else {
                    rgba_u8(152, 162, 188, 155)
                };

                // Translucent dual-direction gradient fills split cleanly at 0 dB crossings
                // (prevents self-intersecting polygons and delivers Pro-Q 4 top/bottom fade)
                if eq_on {
                    let mut seg_pts: Vec<(f32, f32)> = Vec::with_capacity(64);
                    let mut seg_above = curve_pts[0].1 <= zero_y;
                    seg_pts.push(curve_pts[0]);

                    let flush_seg = |window: &mut gpui::Window, pts: &[(f32, f32)], above: bool| {
                        if pts.len() < 2 {
                            return;
                        }
                        let mut fb = gpui::PathBuilder::fill();
                        fb.move_to(point(px(pts[0].0), px(zero_y)));
                        for &(px_x, px_y) in pts {
                            fb.line_to(point(px(px_x), px(px_y)));
                        }
                        fb.line_to(point(px(pts[pts.len() - 1].0), px(zero_y)));
                        fb.close();
                        if let Ok(path) = fb.build() {
                            let paint = if above {
                                linear_gradient(
                                    180.0,
                                    linear_color_stop(rgba_u8(acc[0], acc[1], acc[2], 78), 0.0),
                                    linear_color_stop(rgba_u8(acc[0], acc[1], acc[2], 8), 1.0),
                                )
                            } else {
                                linear_gradient(
                                    180.0,
                                    linear_color_stop(rgba_u8(acc[0], acc[1], acc[2], 8), 0.0),
                                    linear_color_stop(rgba_u8(acc[0], acc[1], acc[2], 66), 1.0),
                                )
                            };
                            window.paint_path(path, paint);
                        }
                    };

                    for w_pair in curve_pts.windows(2) {
                        let (x0, y0) = w_pair[0];
                        let (x1, y1) = w_pair[1];
                        let next_above = y1 <= zero_y;
                        if next_above != seg_above && (y1 - y0).abs() > 1e-4 {
                            let t = ((zero_y - y0) / (y1 - y0)).clamp(0.0, 1.0);
                            let xz = x0 + (x1 - x0) * t;
                            seg_pts.push((xz, zero_y));
                            flush_seg(window, &seg_pts, seg_above);
                            seg_pts.clear();
                            seg_pts.push((xz, zero_y));
                            seg_above = next_above;
                        }
                        seg_pts.push((x1, y1));
                    }
                    flush_seg(window, &seg_pts, seg_above);
                }

                // Multi-pass smooth anti-aliased vector curve (soft ambient glow + crisp core)
                let paint_curve_stroke = |window: &mut gpui::Window, width: f32, col: gpui::Rgba| {
                    let mut sb = gpui::PathBuilder::stroke(px(width));
                    sb.move_to(point(px(curve_pts[0].0), px(curve_pts[0].1)));
                    for &(x, y) in &curve_pts[1..] {
                        sb.line_to(point(px(x), px(y)));
                    }
                    if let Ok(path) = sb.build() {
                        window.paint_path(path, col);
                    }
                };
                if eq_on {
                    paint_curve_stroke(window, 6.0, rgba_u8(acc[0], acc[1], acc[2], 32));
                    paint_curve_stroke(window, 3.0, rgba_u8(acc[0], acc[1], acc[2], 78));
                }
                paint_curve_stroke(window, 1.85, stroke_col);

                // Subtle vertical focus hairline for selected band
                let sel_bx = plot_x + hz_to_x_norm(cfg_draw.eq_centers[sel_band]) * plot_w;
                let sel_gain = if eq_on { cfg_draw.eq_gains_db[sel_band] } else { 0.0 };
                let sel_by = plot_y + db_to_y_norm(sel_gain) * plot_h;
                let (gy, gh) = if sel_by < zero_y {
                    (sel_by, (zero_y - sel_by).max(1.0))
                } else {
                    (zero_y, (sel_by - zero_y).max(1.0))
                };
                if gh > 2.0 {
                    window.paint_quad(fill(
                        Bounds::new(point(px(sel_bx - 0.5), px(gy)), size(px(1.0), px(gh))),
                        rgba_u8(acc[0], acc[1], acc[2], 92),
                    ));
                }

                // 10 Draggable Pro-Q 4 Band Nodes
                for i in 0..10 {
                    let bx = plot_x + hz_to_x_norm(cfg_draw.eq_centers[i]) * plot_w;
                    let gain = if eq_on { cfg_draw.eq_gains_db[i] } else { 0.0 };
                    let by = plot_y + db_to_y_norm(gain) * plot_h;
                    let is_sel = i == sel_band;
                    if is_sel {
                        let mut ring = fill(
                            Bounds::new(point(px(bx - 12.0), px(by - 12.0)), size(px(24.0), px(24.0))),
                            rgba_u8(acc[0], acc[1], acc[2], 72),
                        );
                        ring.corner_radii = Corners::all(px(12.0));
                        window.paint_quad(ring);
                    }
                    // Dark glass cutout collar so dots sit crisply over the luminous curve
                    let cr = if is_sel { 8.5 } else { 6.5 };
                    let mut collar = fill(
                        Bounds::new(point(px(bx - cr), px(by - cr)), size(px(cr * 2.0), px(cr * 2.0))),
                        rgba_u8(11, 13, 20, 235),
                    );
                    collar.corner_radii = Corners::all(px(cr));
                    window.paint_quad(collar);

                    let r = if is_sel { 6.8 } else { 4.8 };
                    let mut dot = fill(
                        Bounds::new(point(px(bx - r), px(by - r)), size(px(r * 2.0), px(r * 2.0))),
                        if is_sel {
                            rgba_u8(255, 255, 255, 255)
                        } else {
                            stroke_col
                        },
                    );
                    dot.corner_radii = Corners::all(px(r));
                    window.paint_quad(dot);

                    if is_sel {
                        let ir = 3.0;
                        let mut core = fill(
                            Bounds::new(point(px(bx - ir), px(by - ir)), size(px(ir * 2.0), px(ir * 2.0))),
                            rgba_u8(acc[0], acc[1], acc[2], 255),
                        );
                        core.corner_radii = Corners::all(px(ir));
                        window.paint_quad(core);
                    }
                }
            },
        )
        .size_full();

        let sel_hz = cfg.eq_centers[sel_band];
        let sel_gain = cfg.eq_gains_db[sel_band];
        let sel_q = cfg.eq_q[sel_band];
        let hz_txt = if sel_hz >= 1000.0 {
            format!("{:.1} kHz", sel_hz / 1000.0)
        } else {
            format!("{:.0} Hz", sel_hz)
        };

        div()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .child(
                div()
                    .id("eq_proq_canvas")
                    .relative()
                    .w_full()
                    .h(px(228.0))
                    .rounded(px(14.0))
                    .bg(rgba_u8(11, 13, 20, 238))
                    .border_1()
                    .border_color(rgba_u8(255, 255, 255, 24))
                    .overflow_hidden()
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                            let (ox, oy, w, h) = cb_down.get();
                            let plot_x = ox + PAD_L;
                            let plot_y = oy + PAD_T;
                            let plot_w = (w - PAD_L - PAD_R).max(40.0);
                            let plot_h = (h - PAD_T - PAD_B).max(40.0);
                            let mx = f32::from(ev.position.x);
                            let my = f32::from(ev.position.y);
                            let mut cur_cfg = this.audio.dsp_config();

                            // Find nearest band handle horizontally
                            let mut best_i = 0usize;
                            let mut best_d = f32::MAX;
                            for (i, center) in cur_cfg.eq_centers.iter().enumerate().take(10) {
                                let bx = plot_x + hz_to_x_norm(*center) * plot_w;
                                let d = (mx - bx).abs();
                                if d < best_d {
                                    best_d = d;
                                    best_i = i;
                                }
                            }
                            this.eq_selected_band = best_i;
                            if ev.click_count >= 2 {
                                cur_cfg.eq_gains_db[best_i] = 0.0;
                                cur_cfg.preset = DspPreset::Custom;
                                this.audio.update_dsp(cur_cfg.clone());
                                this.save_dsp_config(cur_cfg);
                                this.eq_drag_band = None;
                            } else {
                                let y_norm = ((my - plot_y) / plot_h).clamp(0.0, 1.0);
                                let gain = (y_norm_to_db(y_norm) * 2.0).round() * 0.5;
                                cur_cfg.eq_gains_db[best_i] = gain;
                                cur_cfg.eq_enabled = true;
                                cur_cfg.preset = DspPreset::Custom;
                                this.audio.update_dsp(cur_cfg);
                                this.eq_drag_band = Some(best_i);
                            }
                            cx.notify();
                        }),
                    )
                    .on_mouse_move(cx.listener(move |this, ev: &MouseMoveEvent, _, cx| {
                        if let Some(b) = this.eq_drag_band {
                            if ev.pressed_button != Some(MouseButton::Left) {
                                this.eq_drag_band = None;
                                let cur_cfg = this.audio.dsp_config();
                                this.save_dsp_config(cur_cfg);
                                cx.notify();
                                return;
                            }
                            let (_, oy, _, h) = cb_move.get();
                            let plot_y = oy + PAD_T;
                            let plot_h = (h - PAD_T - PAD_B).max(40.0);
                            let y_norm = ((f32::from(ev.position.y) - plot_y) / plot_h).clamp(0.0, 1.0);
                            let gain = (y_norm_to_db(y_norm) * 2.0).round() * 0.5;
                            let mut cur_cfg = this.audio.dsp_config();
                            if (cur_cfg.eq_gains_db[b] - gain).abs() > 0.05 {
                                cur_cfg.eq_gains_db[b] = gain;
                                cur_cfg.eq_enabled = true;
                                cur_cfg.preset = DspPreset::Custom;
                                this.audio.update_dsp(cur_cfg);
                                cx.notify();
                            }
                        }
                    }))
                    .child(curve_canvas)
                    // dB labels along left edge
                    .child(
                        div()
                            .absolute()
                            .left(px(6.0))
                            .top(px(10.0))
                            .bottom(px(20.0))
                            .flex()
                            .flex_col()
                            .justify_between()
                            .text_size(px(9.5))
                            .text_color(rgba_u8(165, 175, 198, 170))
                            .child("+12")
                            .child("+6")
                            .child("0 dB")
                            .child("-6")
                            .child("-12"),
                    )
                    // Frequency labels along bottom edge
                    .child(
                        div()
                            .absolute()
                            .left(px(PAD_L))
                            .right(px(PAD_R))
                            .bottom(px(4.0))
                            .flex()
                            .justify_between()
                            .text_size(px(10.0))
                            .text_color(rgba_u8(165, 175, 198, 170))
                            .children(EQ_LABELS.iter().map(|lbl| div().child(*lbl))),
                    ),
            )
            // Selected-band Pro-Q 4 inspector bar (Freq / Gain / Q + double-click hint)
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.text_primary)
                                    .child(format!("Band {} · {hz_txt} · {:+.1} dB · Q {:.2}", sel_band + 1, sel_gain, sel_q)),
                            )
                            .child(
                                action_pill("eq_q_down", "Q −", pal.surface, pal.text_primary, pal)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        let mut c = this.audio.dsp_config();
                                        c.eq_q[sel_band] = (c.eq_q[sel_band] - 0.3).clamp(0.4, 6.0);
                                        c.eq_enabled = true;
                                        c.preset = DspPreset::Custom;
                                        this.audio.update_dsp(c.clone());
                                        this.save_dsp_config(c);
                                        cx.notify();
                                    })),
                            )
                            .child(
                                action_pill("eq_q_up", "Q +", pal.surface, pal.text_primary, pal)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        let mut c = this.audio.dsp_config();
                                        c.eq_q[sel_band] = (c.eq_q[sel_band] + 0.3).clamp(0.4, 6.0);
                                        c.eq_enabled = true;
                                        c.preset = DspPreset::Custom;
                                        this.audio.update_dsp(c.clone());
                                        this.save_dsp_config(c);
                                        cx.notify();
                                    })),
                            ),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(pal.text_muted)
                            .child(loc(
                                "Drag any point · Double-click to reset band",
                                "Тяни любую точку · Двойной клик сбрасывает полосу",
                            )),
                    ),
            )
            .into_any_element()
    } else {
        // Mode 1: Classic 10-band vertical sliders
        let mut sliders_row = div()
            .w_full()
            .h(px(228.0))
            .px(px(14.0))
            .py(px(14.0))
            .rounded(px(14.0))
            .bg(pal.surface)
            .border_1()
            .border_color(pal.border)
            .flex()
            .items_center()
            .justify_between()
            .gap(px(6.0));

        for b in 0..10 {
            let gain = if cfg.eq_enabled { cfg.eq_gains_db[b] } else { 0.0 };
            let y_norm = db_to_y_norm(gain);
            let track_bounds = Rc::new(Cell::new((0.0_f32, 148.0_f32)));
            let tb_paint = Rc::clone(&track_bounds);
            let tb_down = Rc::clone(&track_bounds);
            let tb_move = Rc::clone(&track_bounds);
            let is_nonzero = gain.abs() > 0.1;

            let track = div()
                .id(("eq_sl_trk", b))
                .relative()
                .w(px(30.0))
                .h(px(148.0))
                .cursor_pointer()
                .flex()
                .items_center()
                .justify_center()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                        let (oy, th) = tb_down.get();
                        let mut c = this.audio.dsp_config();
                        this.eq_selected_band = b;
                        if ev.click_count >= 2 {
                            c.eq_gains_db[b] = 0.0;
                            c.preset = DspPreset::Custom;
                            this.audio.update_dsp(c.clone());
                            this.save_dsp_config(c);
                            this.eq_drag_band = None;
                        } else {
                            let yn = ((f32::from(ev.position.y) - oy) / th.max(1.0)).clamp(0.0, 1.0);
                            c.eq_gains_db[b] = (y_norm_to_db(yn) * 2.0).round() * 0.5;
                            c.eq_enabled = true;
                            c.preset = DspPreset::Custom;
                            this.audio.update_dsp(c);
                            this.eq_drag_band = Some(b);
                        }
                        cx.notify();
                    }),
                )
                .on_mouse_move(cx.listener(move |this, ev: &MouseMoveEvent, _, cx| {
                    if this.eq_drag_band == Some(b) {
                        if ev.pressed_button != Some(MouseButton::Left) {
                            this.eq_drag_band = None;
                            let cur_cfg = this.audio.dsp_config();
                            this.save_dsp_config(cur_cfg);
                            cx.notify();
                            return;
                        }
                        let (oy, th) = tb_move.get();
                        let yn = ((f32::from(ev.position.y) - oy) / th.max(1.0)).clamp(0.0, 1.0);
                        let g = (y_norm_to_db(yn) * 2.0).round() * 0.5;
                        let mut c = this.audio.dsp_config();
                        if (c.eq_gains_db[b] - g).abs() > 0.05 {
                            c.eq_gains_db[b] = g;
                            c.eq_enabled = true;
                            c.preset = DspPreset::Custom;
                            this.audio.update_dsp(c);
                            cx.notify();
                        }
                    }
                }))
                .child(
                    div().absolute().inset_0().child(
                        gpui::canvas(
                            move |_, _, _| (),
                            move |bounds, (), _, _| {
                                tb_paint.set((
                                    f32::from(bounds.origin.y),
                                    f32::from(bounds.size.height).max(1.0),
                                ));
                            },
                        )
                        .size_full(),
                    ),
                )
                // Groove background
                .child(
                    div()
                        .w(px(4.0))
                        .h_full()
                        .rounded(px(2.0))
                        .bg(pal.surface_hover),
                )
                // Center 0 dB tick
                .child(
                    div()
                        .absolute()
                        .top(px(74.0))
                        .w(px(12.0))
                        .h(px(1.0))
                        .bg(pal.border),
                )
                // Active fill from center 0 dB to knob
                .child({
                    let knob_y = (y_norm * 140.0 + 4.0).clamp(4.0, 144.0);
                    let (fy, fh) = if knob_y < 74.0 {
                        (knob_y, (74.0 - knob_y).max(1.0))
                    } else {
                        (74.0, (knob_y - 74.0).max(1.0))
                    };
                    div()
                        .absolute()
                        .top(px(fy))
                        .w(px(4.0))
                        .h(px(fh))
                        .rounded(px(2.0))
                        .bg(pal.accent)
                })
                // Knob thumb
                .child(
                    div()
                        .absolute()
                        .top(px((y_norm * 134.0).clamp(0.0, 134.0)))
                        .w(px(14.0))
                        .h(px(14.0))
                        .rounded(px(7.0))
                        .bg(if app.eq_drag_band == Some(b) {
                            pal.accent
                        } else {
                            pal.text_primary
                        })
                        .shadow(vec![gpui::BoxShadow {
                            color: rgba_u8(0, 0, 0, 90).into(),
                            offset: point(px(0.0), px(2.0)),
                            blur_radius: px(6.0),
                            spread_radius: px(0.0),
                            inset: false,
                        }]),
                );

            sliders_row = sliders_row.child(
                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(6.0))
                    .child(
                        div()
                            .text_size(px(10.5))
                            .font_weight(if is_nonzero {
                                FontWeight::SEMIBOLD
                            } else {
                                FontWeight::NORMAL
                            })
                            .text_color(if is_nonzero {
                                pal.accent
                            } else {
                                pal.text_muted
                            })
                            .child(format!("{:+.1}", gain)),
                    )
                    .child(track)
                    .child(
                        div()
                            .text_size(px(10.5))
                            .text_color(pal.text_secondary)
                            .child(EQ_LABELS[b]),
                    ),
            );
        }

        sliders_row.into_any_element()
    };

    // Spotify-style continuous Crossfade slider (0..12s) + Audio polish toggles
    let cf_secs = cfg.crossfade_secs.clamp(0.0, 12.0);
    let cf_frac = (cf_secs / 12.0).clamp(0.0, 1.0);
    let cf_bounds = Rc::new(Cell::new((0.0_f32, 240.0_f32)));
    let cfb_paint = Rc::clone(&cf_bounds);
    let cfb_down = Rc::clone(&cf_bounds);
    let cfb_move = Rc::clone(&cf_bounds);

    let crossfade_row = div()
        .w_full()
        .px(px(12.0))
        .py(px(10.0))
        .rounded(px(12.0))
        .bg(pal.surface)
        .border_1()
        .border_color(pal.border)
        .flex()
        .items_center()
        .gap(px(14.0))
        .child(
            div()
                .w(px(156.0))
                .flex()
                .flex_col()
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(pal.text_primary)
                        .child(loc("Crossfade songs", "Плавный переход треков")),
                )
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(pal.text_secondary)
                        .child(if cf_secs < 0.25 {
                            loc("Off", "Выключен").to_string()
                        } else {
                            format!("{:.1} {}", cf_secs, loc("sec", "сек"))
                        }),
                ),
        )
        .child(
            div()
                .id("eq_cf_slider")
                .relative()
                .flex_1()
                .h(px(22.0))
                .cursor_pointer()
                .flex()
                .items_center()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                        let (ox, w) = cfb_down.get();
                        let frac = ((f32::from(ev.position.x) - ox) / w.max(1.0)).clamp(0.0, 1.0);
                        let secs = (frac * 24.0).round() * 0.5; // 0.5s steps (0..12s)
                        let mut c = this.audio.dsp_config();
                        c.crossfade_secs = if secs < 0.5 { 0.0 } else { secs };
                        this.audio.update_dsp(c);
                        this.crossfade_dragging = true;
                        cx.notify();
                    }),
                )
                .on_mouse_move(cx.listener(move |this, ev: &MouseMoveEvent, _, cx| {
                    if this.crossfade_dragging {
                        if ev.pressed_button != Some(MouseButton::Left) {
                            this.crossfade_dragging = false;
                            let cur_cfg = this.audio.dsp_config();
                            this.save_dsp_config(cur_cfg);
                            cx.notify();
                            return;
                        }
                        let (ox, w) = cfb_move.get();
                        let frac = ((f32::from(ev.position.x) - ox) / w.max(1.0)).clamp(0.0, 1.0);
                        let secs = (frac * 24.0).round() * 0.5;
                        let mut c = this.audio.dsp_config();
                        let next_cf = if secs < 0.5 { 0.0 } else { secs };
                        if (c.crossfade_secs - next_cf).abs() > 0.05 {
                            c.crossfade_secs = next_cf;
                            this.audio.update_dsp(c);
                            cx.notify();
                        }
                    }
                }))
                .child(
                    div().absolute().inset_0().child(
                        gpui::canvas(
                            move |_, _, _| (),
                            move |bounds, (), _, _| {
                                cfb_paint.set((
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
                        .w_full()
                        .h(px(5.0))
                        .rounded(px(2.5))
                        .bg(pal.surface_hover)
                        .overflow_hidden()
                        .child(
                            div()
                                .h_full()
                                .w(gpui::relative(cf_frac))
                                .rounded(px(2.5))
                                .bg(pal.accent),
                        ),
                ),
        )
        .child(
            div()
                .w(px(36.0))
                .text_xs()
                .text_color(pal.text_muted)
                .child("12s"),
        );

    let fx_active = cfg.is_fx_active();
    let fx_sync_row = div()
        .w_full()
        .px(px(12.0))
        .py(px(10.0))
        .rounded(px(12.0))
        .bg(pal.surface)
        .border_1()
        .border_color(if fx_active { pal.accent } else { pal.border })
        .flex()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(px(8.0))
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(8.0))
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(if fx_active { pal.accent } else { pal.text_primary })
                        .child("FX"),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(pal.text_secondary)
                        .child(format!("{}: {:.2}x", loc("Speed", "Скорость"), cfg.speed)),
                )
                .child(
                    action_pill(
                        "eq_fx_pitch",
                        if cfg.preserve_pitch {
                            loc("Preserve pitch: On", "Сохранять тон: ВКЛ")
                        } else {
                            loc("Preserve pitch: Off", "Сохранять тон: ВЫКЛ")
                        },
                        if cfg.preserve_pitch {
                            pal.accent_soft
                        } else {
                            pal.glass_elevated
                        },
                        if cfg.preserve_pitch {
                            pal.accent
                        } else {
                            pal.text_primary
                        },
                        pal,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        let mut c = this.audio.dsp_config();
                        c.preserve_pitch = !c.preserve_pitch;
                        this.audio.update_dsp(c.clone());
                        this.save_dsp_config(c);
                        cx.notify();
                    })),
                )
                .child(
                    action_pill(
                        "eq_fx_reverb",
                        if cfg.reverb_enabled && cfg.reverb_wet > 0.005 {
                            format!(
                                "Reverb: {}% · R{}",
                                (cfg.reverb_wet * 100.0).round() as u32,
                                (cfg.reverb_room * 100.0).round() as u32
                            )
                        } else {
                            format!("Reverb: {}", loc("Off", "ВЫКЛ"))
                        },
                        if cfg.reverb_enabled && cfg.reverb_wet > 0.005 {
                            pal.accent_soft
                        } else {
                            pal.glass_elevated
                        },
                        if cfg.reverb_enabled && cfg.reverb_wet > 0.005 {
                            pal.accent
                        } else {
                            pal.text_secondary
                        },
                        pal,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        let mut c = this.audio.dsp_config();
                        c.reverb_enabled = !c.reverb_enabled;
                        if c.reverb_enabled && c.reverb_wet <= 0.005 {
                            c.reverb_wet = 0.28;
                        }
                        this.audio.update_dsp(c.clone());
                        this.save_dsp_config(c);
                        cx.notify();
                    })),
                )
                .children((cfg.muffled_amount > 0.005).then(|| {
                    div()
                        .text_xs()
                        .text_color(pal.accent)
                        .child(format!(
                            "{}: {}%",
                            loc("Muffled", "За стеной"),
                            (cfg.muffled_amount * 100.0).round() as u32
                        ))
                }))
                .children((cfg.vinyl_amount > 0.005).then(|| {
                    div()
                        .text_xs()
                        .text_color(pal.accent)
                        .child(format!(
                            "{}: {}%",
                            loc("Vinyl", "Винил"),
                            (cfg.vinyl_amount * 100.0).round() as u32
                        ))
                })),
        )
        .children(fx_active.then(|| {
            action_pill(
                "eq_fx_reset",
                loc("Reset FX", "Сброс FX"),
                pal.glass_elevated,
                pal.text_secondary,
                pal,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                let mut c = this.audio.dsp_config();
                c.speed = 1.0;
                c.preserve_pitch = false;
                c.reverb_enabled = false;
                c.reverb_wet = 0.0;
                c.muffled_amount = 0.0;
                c.vinyl_amount = 0.0;
                this.audio.update_dsp(c.clone());
                this.save_dsp_config(c);
                cx.notify();
            }))
        }));

    let eq_anim = app.hub.prefs.animations_enabled && !app.hub.prefs.performance_profile.is_lite();
    let polish_row = div()
        .flex()
        .flex_col()
        .gap(px(10.0))
        .child(fx_sync_row)
        .child(crossfade_row)
        .child(
            div()
                .w_full()
                .px(px(14.0))
                .py(px(4.0))
                .rounded(px(14.0))
                .bg(pal.surface)
                .border_1()
                .border_color(pal.border)
                .flex()
                .flex_col()
                .child(setting_row(
                    loc("Loudness normalization", "Выравнивание громкости"),
                    Some(loc("Keeps quiet and loud tracks at a balanced level", "Выравнивает тихие и громкие треки")),
                    toggle_switch("eq_norm", "eq_norm", cfg.normalize_loudness, pal, eq_anim, cx)
                        .on_click(cx.listener(|this, _, _, cx| {
                            let mut c = this.audio.dsp_config();
                            c.normalize_loudness = !c.normalize_loudness;
                            this.audio.update_dsp(c.clone());
                            this.save_dsp_config(c);
                            cx.notify();
                        }))
                        .into_any_element(),
                    pal,
                    false,
                ))
                .child(setting_row(
                    loc("Smart Mix", "Умный микс"),
                    Some(loc("Skips empty trailing silence/outros cleanly", "Пропускает пустые аутро между треками")),
                    toggle_switch("eq_smart_mix", "eq_smart_mix", app.hub.prefs.smart_mix, pal, eq_anim, cx)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.hub.prefs.smart_mix = !this.hub.prefs.smart_mix;
                            this.audio.set_smart_mix(this.hub.prefs.smart_mix);
                            this.hub.save_prefs();
                            cx.notify();
                        }))
                        .into_any_element(),
                    pal,
                    true,
                ))
                .child(setting_row(
                    loc("Skip silence", "Пропуск тишины"),
                    Some(loc("Shortens silent gaps inside tracks", "Сокращает паузы тишины внутри треков")),
                    toggle_switch("eq_skip_sil", "eq_skip_sil", cfg.skip_silence, pal, eq_anim, cx)
                        .on_click(cx.listener(|this, _, _, cx| {
                            let mut c = this.audio.dsp_config();
                            c.skip_silence = !c.skip_silence;
                            this.audio.update_dsp(c.clone());
                            this.save_dsp_config(c);
                            cx.notify();
                        }))
                        .into_any_element(),
                    pal,
                    true,
                ))
                .child(setting_row(
                    loc("Auto headroom", "Защита от клиппинга"),
                    Some(loc("Prevents distortion when boosting bass or EQ bands", "Убирает перегруз при подъёме баса и частот")),
                    toggle_switch("eq_headroom", "eq_headroom", cfg.auto_headroom, pal, eq_anim, cx)
                        .on_click(cx.listener(|this, _, _, cx| {
                            let mut c = this.audio.dsp_config();
                            c.auto_headroom = !c.auto_headroom;
                            this.audio.update_dsp(c.clone());
                            this.save_dsp_config(c);
                            cx.notify();
                        }))
                        .into_any_element(),
                    pal,
                    true,
                )),
        );

    settings_inner_card(pal)
        .child(
            div()
                .flex()
                .flex_wrap()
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
                                .text_base()
                                .font_weight(FontWeight::BOLD)
                                .text_color(pal.text_primary)
                                .child(loc("Equalizer", "Эквалайзер")),
                        )
                        .child(
                            action_pill(
                                "eq_power",
                                if cfg.eq_enabled {
                                    loc("On", "ВКЛ")
                                } else {
                                    loc("Off", "ВЫКЛ")
                                },
                                if cfg.eq_enabled { act_bg } else { pal.surface },
                                if cfg.eq_enabled { act_fg } else { pal.text_secondary },
                                pal,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                let mut c = this.audio.dsp_config();
                                c.eq_enabled = !c.eq_enabled;
                                this.audio.update_dsp(c.clone());
                                this.save_dsp_config(c);
                                cx.notify();
                            })),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(mode_switcher)
                        .child(
                            action_pill(
                                "eq_reset_all",
                                loc("Reset", "Сброс"),
                                pal.surface,
                                pal.text_secondary,
                                pal,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                let prev = this.audio.dsp_config();
                                let mut c = DspConfig::from_preset(DspPreset::Flat);
                                c.normalize_loudness = prev.normalize_loudness;
                                c.target_lufs = prev.target_lufs;
                                c.crossfade_secs = prev.crossfade_secs;
                                c.skip_silence = prev.skip_silence;
                                c.sweet_fades = prev.sweet_fades;
                                c.auto_headroom = prev.auto_headroom;
                                this.audio.update_dsp(c.clone());
                                this.save_dsp_config(c);
                                cx.notify();
                            })),
                        ),
                ),
        )
        .child(preset_row)
        .child(eq_body)
        .child(polish_row)
        .into_any_element()
}

/// Smooth sliding studio toggle switch (40×22px) with crisp animated thumb & hover halo.
fn toggle_switch(
    id: impl Into<gpui::ElementId>,
    hover_tag: &str,
    checked: bool,
    pal: &GpuiPalette,
    anim_on: bool,
    cx: &mut Context<NimbusGpuiApp>,
) -> gpui::Stateful<gpui::Div> {
    let sw_key = crate::views::hover_key_str(hover_tag);
    // Dedicated track key animates left↔right cleanly when toggled!
    let pos_key = crate::views::hover_key("sw_pos", sw_key as usize);
    crate::views::set_hover_state(pos_key, checked);
    let pos_t = crate::views::hover_progress(pos_key, 150.0, anim_on);
    let hov_t = crate::views::hover_progress(sw_key, 120.0, anim_on);

    let off_track = if pal.is_light {
        rgba_u8(15, 23, 42, 34)
    } else {
        rgba_u8(255, 255, 255, 34)
    };
    let on_track = pal.accent;
    let track_bg = crate::views::lerp_rgba(off_track, on_track, pos_t);
    let rim = crate::views::lerp_rgba(
        pal.border,
        rgba_u8(255, 255, 255, if pal.is_light { 120 } else { 86 }),
        hov_t * 0.7,
    );
    let thumb_x = 3.0 + pos_t * 18.0;
    let thumb_col = if pal.is_light {
        rgba_u8(255, 255, 255, 255)
    } else {
        crate::views::lerp_rgba(rgba_u8(218, 222, 232, 255), rgba_u8(255, 255, 255, 255), pos_t)
    };

    div()
        .id(id)
        .relative()
        .w(px(40.0))
        .h(px(22.0))
        .flex_shrink_0()
        .rounded(px(11.0))
        .bg(track_bg)
        .border_1()
        .border_color(rim)
        .cursor_pointer()
        .on_hover(cx.listener(move |_, hovered: &bool, _, cx| {
            crate::views::set_hover_state(sw_key, *hovered);
            cx.notify();
        }))
        .child(
            div()
                .absolute()
                .top(px(2.0))
                .left(px(thumb_x))
                .w(px(16.0))
                .h(px(16.0))
                .rounded(px(8.0))
                .bg(thumb_col)
                .shadow(vec![gpui::BoxShadow {
                    color: rgba_u8(0, 0, 0, if pal.is_light { 42 } else { 90 }).into(),
                    offset: point(px(0.0), px(1.0)),
                    blur_radius: px(4.0),
                    spread_radius: px(0.0),
                    inset: false,
                }]),
        )
}

/// Clean airy horizontal settings row (title + muted 1-line description left, control right).
fn setting_row(
    title: impl Into<SharedString>,
    desc: Option<impl Into<SharedString>>,
    control: AnyElement,
    pal: &GpuiPalette,
    divider_top: bool,
) -> gpui::Div {
    let mut left = div()
        .flex_1()
        .min_w_0()
        .pr(px(12.0))
        .flex()
        .flex_col()
        .gap(px(2.0))
        .child(
            div()
                .text_size(px(13.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(pal.text_primary)
                .child(title.into()),
        );
    if let Some(d) = desc {
        left = left.child(
            div()
                .text_size(px(11.0))
                .text_color(pal.text_muted)
                .child(d.into()),
        );
    }
    let mut row = div()
        .w_full()
        .py(px(10.0))
        .flex()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(px(12.0));
    if divider_top {
        row = row.border_t_1().border_color(if pal.is_light {
            rgba_u8(15, 23, 42, 16)
        } else {
            rgba_u8(255, 255, 255, 16)
        });
    }
    row.child(left).child(div().flex_shrink_0().child(control))
}

fn settings_divider_color(pal: &GpuiPalette) -> gpui::Rgba {
    if pal.is_light {
        rgba_u8(15, 23, 42, 18)
    } else {
        rgba_u8(255, 255, 255, 18)
    }
}

fn settings_inner_card_bg(pal: &GpuiPalette) -> gpui::Rgba {
    if pal.is_light {
        rgba_u8(15, 23, 42, 9)
    } else {
        rgba_u8(255, 255, 255, 10)
    }
}

fn settings_inner_card_hover_bg(pal: &GpuiPalette) -> gpui::Rgba {
    if pal.is_light {
        rgba_u8(15, 23, 42, 16)
    } else {
        rgba_u8(255, 255, 255, 18)
    }
}

/// Shared Liquid Glass outer panel matching «Сейчас играет» (`shell.rs`) in radius,
/// translucent fill, rim highlight, and ambient shadow so Settings panels sit parallel.
fn settings_glass_shell(pal: &GpuiPalette) -> gpui::Div {
    div()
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
        .overflow_hidden()
}

/// Subtle recessed card inside the Settings glass shell (matches inner cards in «Сейчас играет»
/// and avoids double-boxing heavy `pal.card` or clashing with `pal.surface` pill controls).
fn settings_inner_card(pal: &GpuiPalette) -> gpui::Div {
    div()
        .w_full()
        .p(px(16.0))
        .rounded(px(16.0))
        .bg(settings_inner_card_bg(pal))
        .border_1()
        .border_color(pal.border)
        .flex()
        .flex_col()
        .gap(px(10.0))
}

/// Clean compact grouped settings card with subtle hairline spacing.
fn studio_group_card(title: impl Into<SharedString>, subtitle: Option<impl Into<SharedString>>, pal: &GpuiPalette) -> gpui::Div {
    let mut hdr = div()
        .pb(px(4.0))
        .flex()
        .flex_col()
        .gap(px(2.0))
        .child(
            div()
                .text_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(pal.text_primary)
                .child(title.into()),
        );
    if let Some(sub) = subtitle {
        hdr = hdr.child(
            div()
                .text_size(px(11.0))
                .text_color(pal.text_muted)
                .child(sub.into()),
        );
    }
    settings_inner_card(pal).gap(px(2.0)).py(px(14.0)).px(px(18.0)).child(hdr)
}

/// Compact segmented control pill container with smooth hover lift on options.
fn studio_segmented<const N: usize>(
    id_prefix: &'static str,
    options: [(&'static str, bool); N],
    pal: &GpuiPalette,
    anim_on: bool,
    cx: &mut Context<NimbusGpuiApp>,
    on_pick: impl Fn(&mut NimbusGpuiApp, usize, &mut gpui::Window, &mut Context<NimbusGpuiApp>)
        + Clone
        + 'static,
) -> AnyElement {
    let clear = rgba_u8(0, 0, 0, 0);
    let mut box_el = div()
        .p(px(3.0))
        .rounded(px(999.0))
        .bg(pal.surface)
        .border_1()
        .border_color(pal.border)
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(2.0));
    for (idx, (lbl, selected)) in options.into_iter().enumerate() {
        let hkey = crate::views::hover_key(id_prefix, idx);
        let ht = crate::views::hover_progress(hkey, 120.0, anim_on);
        let bg = if selected {
            pal.pill_active_bg
        } else {
            crate::views::lerp_rgba(clear, pal.surface_hover, ht)
        };
        let fg = if selected {
            pal.pill_active_fg
        } else {
            crate::views::lerp_rgba(pal.text_secondary, pal.text_primary, ht)
        };
        let cb = on_pick.clone();
        box_el = box_el.child(
            div()
                .id((id_prefix, idx))
                .px(px(11.0))
                .py(px(4.5))
                .rounded(px(999.0))
                .bg(bg)
                .text_size(px(11.5))
                .font_weight(if selected { FontWeight::SEMIBOLD } else { FontWeight::MEDIUM })
                .text_color(fg)
                .cursor_pointer()
                .whitespace_nowrap()
                .on_hover(cx.listener(move |_, hovered: &bool, _, cx| {
                    crate::views::set_hover_state(hkey, *hovered);
                    cx.notify();
                }))
                .on_click(cx.listener(move |this, _, window, cx| {
                    cb(this, idx, window, cx);
                }))
                .child(lbl),
        );
    }
    box_el.into_any_element()
}

struct SettingsUiState {
    active_tab: usize,
    tab_anim: f32,
    adv_anim: f32,
    last_tick: std::time::Instant,
    cache_breakdown: Option<rc_core::CacheBreakdown>,
    cache_scan_in_flight: bool,
    cache_last_scan: Option<std::time::Instant>,
    cache_seen_gen: u64,
}

fn settings_ui_state() -> &'static parking_lot::Mutex<SettingsUiState> {
    static ST: std::sync::OnceLock<parking_lot::Mutex<SettingsUiState>> =
        std::sync::OnceLock::new();
    ST.get_or_init(|| {
        parking_lot::Mutex::new(SettingsUiState {
            active_tab: 0,
            tab_anim: 1.0,
            adv_anim: 0.0,
            last_tick: std::time::Instant::now(),
            cache_breakdown: None,
            cache_scan_in_flight: false,
            cache_last_scan: None,
            cache_seen_gen: 0,
        })
    })
}

fn format_bytes_short(bytes: u64) -> String {
    let mb = bytes as f64 / (1024.0 * 1024.0);
    if mb >= 1024.0 {
        format!("{:.2} GB", mb / 1024.0)
    } else if mb >= 10.0 {
        format!("{:.0} MB", mb)
    } else if mb >= 0.1 {
        format!("{:.1} MB", mb)
    } else {
        format!("{} KB", (bytes / 1024).max(if bytes > 0 { 1 } else { 0 }))
    }
}

fn refresh_cache_breakdown_async(app: &NimbusGpuiApp, force: bool) {
    let cur_gen = app.hub.cache_generation;
    {
        let mut st = settings_ui_state().lock();
        if st.cache_scan_in_flight {
            return;
        }
        let gen_changed = st.cache_seen_gen != cur_gen;
        if !force
            && !gen_changed
            && st
                .cache_last_scan
                .is_some_and(|t| t.elapsed() < Duration::from_secs(12))
        {
            return;
        }
        st.cache_scan_in_flight = true;
    }
    let storage = app.hub.api.storage();
    let wake = app.hub.island_wake_slot();
    app.hub.rt.spawn_blocking(move || {
        let breakdown = storage.cache_breakdown();
        {
            let mut st = settings_ui_state().lock();
            st.cache_breakdown = Some(breakdown);
            st.cache_scan_in_flight = false;
            st.cache_seen_gen = cur_gen;
            st.cache_last_scan = Some(std::time::Instant::now());
        }
        rc_ui_core::wake_ui(&wake);
    });
}

pub fn focus_advanced_tab() {
    let mut st = settings_ui_state().lock();
    st.active_tab = 3;
    st.tab_anim = 0.0;
    st.last_tick = std::time::Instant::now();
}

pub fn is_eq_tab_active() -> bool {
    settings_ui_state().lock().active_tab == 1
}

pub fn is_settings_animating() -> bool {
    let st = settings_ui_state().lock();
    st.tab_anim < 0.999
        || (st.adv_anim > 0.003 && st.adv_anim < 0.997)
}

pub fn render_settings(
    app: &mut NimbusGpuiApp,
    snap: &PlaybackSnapshot,
    pal: &GpuiPalette,
    cx: &mut Context<NimbusGpuiApp>,
) -> AnyElement {
    let scroll_h = app.smooth_scroll.handle("settings_scroll");
    let anim_on = app.hub.prefs.animations_enabled && !app.hub.prefs.performance_profile.is_lite();

    // Instant idempotent jump straight to the dedicated "Sound & EQ" tab when clicking dock EQ!
    let (active_tab, tab_eased, adv_eased) = {
        let mut st = settings_ui_state().lock();
        if app.settings_focus_eq {
            app.settings_focus_eq = false;
            if st.active_tab != 1 {
                st.active_tab = 1;
                st.tab_anim = if anim_on { 0.0 } else { 1.0 };
                st.last_tick = std::time::Instant::now();
            }
            app.smooth_scroll.reset_y("settings_scroll");
        }
        let now = std::time::Instant::now();
        let dt = now.duration_since(st.last_tick).as_secs_f32().clamp(0.0, 0.05);
        st.last_tick = now;
        if !anim_on {
            st.tab_anim = 1.0;
            st.adv_anim = if app.settings_show_advanced { 1.0 } else { 0.0 };
        } else {
            if st.tab_anim < 0.999 {
                let k = 1.0 - (-dt / 0.085).exp();
                st.tab_anim = (st.tab_anim + (1.0 - st.tab_anim) * k).clamp(0.0, 1.0);
                if st.tab_anim > 0.995 {
                    st.tab_anim = 1.0;
                }
            }
            let adv_tgt = if app.settings_show_advanced { 1.0 } else { 0.0 };
            if (st.adv_anim - adv_tgt).abs() > 0.003 {
                let k = 1.0 - (-dt / 0.075).exp();
                st.adv_anim = (st.adv_anim + (adv_tgt - st.adv_anim) * k).clamp(0.0, 1.0);
                if (st.adv_anim - adv_tgt).abs() <= 0.006 {
                    st.adv_anim = adv_tgt;
                }
            }
        }
        let inv = 1.0 - st.tab_anim;
        let a_inv = 1.0 - st.adv_anim;
        (st.active_tab, 1.0 - inv * inv * inv, 1.0 - a_inv * a_inv)
    };

    let act_bg = pal.pill_active_bg;
    let act_fg = pal.pill_active_fg;
    let clear_bg = rgba_u8(0, 0, 0, 0);
    let divider_col = settings_divider_color(pal);

    let mut inner = div()
        .w_full()
        .min_w_0()
        .flex_shrink_0()
        .pt(px(tab_eased.mul_add(-6.0, 6.0)))
        .opacity(0.28 + 0.72 * tab_eased)
        .flex()
        .flex_col()
        .gap(px(14.0));

    // Clean contextual section header locked in the top glass header band (parallel to left rail)
    let (tab_title, tab_sub) = match active_tab {
        0 => (
            loc("Appearance", "Оформление"),
            loc(
                "Theme, layout, seasonal atmosphere, and visual polish",
                "Тема, интерфейс, сезонная атмосфера и визуальные эффекты",
            ),
        ),
        1 => (
            loc("Sound & Equalizer", "Звук и эквалайзер"),
            loc(
                "Parametric Pro-Q 4 curve, 10-band faders, FX, and crossfade",
                "Кривая Pro-Q 4, 10-полосный эквалайзер, эффекты и плавный переход",
            ),
        ),
        2 => (
            loc("Wave & System", "Волна и система"),
            loc(
                "Audio output device, hotkeys, Island, and My Wave filters",
                "Устройство вывода, клавиши, Island и анти-мусор фильтры волны",
            ),
        ),
        _ => (
            loc("Import & Network", "Импорт и сеть"),
            loc(
                "Playlist import, Nimbus server, performance, and diagnostics",
                "Импорт плейлистов, сервер Nimbus, производительность и диагностика",
            ),
        ),
    };

    // 1. Appearance (clean everyday controls in plain language)
    let is_legacy = app.theme.mode == UiMode::SoundCloudClassic;
    let is_light = app.theme.classic_variant == ClassicVariant::Light;
    let transp = app.hub.prefs.transparent_window;
    let anim_on = app.hub.prefs.animations_enabled;
    let np_side = app.hub.prefs.now_playing_side;
    let island_on = app.island_enabled;
    let hide_fs = app.hub.prefs.hide_island_in_fullscreen;
    let island_lyrics = app.hub.prefs.island_show_lyrics;
    let ambient_canvas = app.hub.prefs.ambient_canvas;
    let mood_lens = app.hub.prefs.glass_mood_lens;
    let is_ru = is_russian();

    if active_tab == 0 {
        let cur_season_mode = app.season_mode;
        let active_season = app.active_season();
        let theme_idx = if is_legacy { 2 } else if is_light { 1 } else { 0 };
        let theme_seg = studio_segmented(
            "set_theme_seg",
            [
                (loc("Dark", "Тёмная"), theme_idx == 0),
                (loc("Light", "Светлая"), theme_idx == 1),
                (loc("Classic", "Классика"), theme_idx == 2),
            ],
            pal,
            anim_on,
            cx,
            |this, idx, window, cx| {
                match idx {
                    0 => {
                        this.theme.mode = UiMode::CustomGlassStudio;
                        this.theme.classic_variant = ClassicVariant::Dark;
                        this.theme.studio.is_light_base = false;
                        this.theme.studio.use_custom_colors = false;
                        this.theme.studio.preset_name = "Dark".to_string();
                        this.theme.studio.shared_key = None;
                    }
                    1 => {
                        this.theme.mode = UiMode::CustomGlassStudio;
                        this.theme.classic_variant = ClassicVariant::Light;
                        this.theme.studio.is_light_base = true;
                        this.theme.studio.use_custom_colors = false;
                        this.theme.studio.preset_name = "Light".to_string();
                        this.theme.studio.shared_key = None;
                    }
                    _ => {
                        this.theme.mode = UiMode::SoundCloudClassic;
                    }
                }
                this.save_theme();
                window.set_background_appearance(backdrop_appearance(
                    &this.theme,
                    this.hub.prefs.transparent_window,
                    this.safe_mode,
                ));
                cx.notify();
            },
        );
        let lang_seg = studio_segmented(
            "set_lang_seg",
            [("Русский", is_ru), ("English", !is_ru)],
            pal,
            anim_on,
            cx,
            |this, idx, _, cx| {
                let next = if idx == 0 {
                    LanguageSetting::Russian
                } else {
                    LanguageSetting::English
                };
                this.language = next.clone();
                init_language(next.clone(), None);
                let st = this.hub.api.storage();
                this.hub.rt.spawn_blocking(move || {
                    let _ = st.set_json("ui_language_v1", &next);
                    let _ = st.set_json("app_language_v1", &next);
                });
                cx.notify();
            },
        );
        let np_seg = studio_segmented(
            "set_np_seg",
            [
                (loc("Right", "Справа"), np_side == NowPlayingSide::Right),
                (loc("Left", "Слева"), np_side == NowPlayingSide::Left),
                (loc("Hidden", "Скрыта"), np_side == NowPlayingSide::Hidden),
            ],
            pal,
            anim_on,
            cx,
            |this, idx, _, cx| {
                this.hub.prefs.now_playing_side = match idx {
                    0 => NowPlayingSide::Right,
                    1 => NowPlayingSide::Left,
                    _ => NowPlayingSide::Hidden,
                };
                this.hub.save_prefs();
                cx.notify();
            },
        );
        let mut season_chips = div().flex().flex_wrap().items_center().gap(px(4.0));
        for (idx, &mode) in SeasonMode::ALL.iter().enumerate() {
            let selected = cur_season_mode == mode;
            let hkey = crate::views::hover_key("season_chip", idx);
            let ht = crate::views::hover_progress(hkey, 120.0, anim_on);
            season_chips = season_chips.child(
                div()
                    .id(("season_mode", idx))
                    .px(px(10.0))
                    .py(px(4.5))
                    .rounded(px(999.0))
                    .bg(if selected {
                        act_bg
                    } else {
                        crate::views::lerp_rgba(pal.surface, pal.surface_hover, ht)
                    })
                    .border_1()
                    .border_color(if selected { clear_bg } else { pal.border })
                    .text_size(px(11.5))
                    .font_weight(if selected { FontWeight::SEMIBOLD } else { FontWeight::MEDIUM })
                    .text_color(if selected {
                        act_fg
                    } else {
                        crate::views::lerp_rgba(pal.text_secondary, pal.text_primary, ht)
                    })
                    .cursor_pointer()
                    .on_hover(cx.listener(move |_, hovered: &bool, _, cx| {
                        crate::views::set_hover_state(hkey, *hovered);
                        cx.notify();
                    }))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.set_season_mode(mode);
                        cx.notify();
                    }))
                    .child(mode.label()),
            );
        }

        let main_group = studio_group_card(
            loc("Interface", "Интерфейс"),
            None::<&str>,
            pal,
        )
        .child(setting_row(
            loc("Theme", "Тема"),
            Some(loc("Glass studio dark, light, or classic layout", "Тёмное/светлое стекло или классика SoundCloud")),
            theme_seg,
            pal,
            false,
        ))
        .child(setting_row(
            loc("Language", "Язык интерфейса"),
            None::<&str>,
            lang_seg,
            pal,
            true,
        ))
        .child(setting_row(
            loc("Now Playing panel", "Панель «Сейчас играет»"),
            Some(loc("Side panel with lyrics, queue, and similar tracks", "Боковая панель с текстом, очередью и похожими")),
            np_seg,
            pal,
            true,
        ))
        .child(setting_row(
            loc("Seasonal atmosphere", "Сезонная атмосфера"),
            Some(active_season.status_caption(cur_season_mode)),
            season_chips.into_any_element(),
            pal,
            true,
        ));

        let mut effects_group = studio_group_card(
            loc("Visuals & Windows", "Эффекты и окна"),
            Some(loc("Fine-tune motion, glass glow, and Dynamic Island", "Анимации, подсветка обложки и мини-остров")),
            pal,
        )
        .child(setting_row(
            loc("Smooth animations", "Плавные анимации"),
            Some(loc("Springs, hover glides, and transitions", "Пружины, плавные наводки и переходы")),
            toggle_switch("set_anim_toggle", "set_anim_toggle", anim_on, pal, anim_on, cx)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.hub.prefs.animations_enabled = !this.hub.prefs.animations_enabled;
                    this.hub.save_prefs();
                    cx.notify();
                }))
                .into_any_element(),
            pal,
            false,
        ))
        .child(setting_row(
            loc("Window transparency", "Прозрачность окна"),
            Some(loc("Uses native Windows acrylic/mica backdrop", "Нативное размытие Windows под интерфейсом")),
            toggle_switch("set_transp", "set_transp", transp, pal, anim_on, cx)
                .on_click(cx.listener(|this, _, window, cx| {
                    this.hub.prefs.transparent_window = !this.hub.prefs.transparent_window;
                    this.hub.save_prefs();
                    window.set_background_appearance(backdrop_appearance(
                        &this.theme,
                        this.hub.prefs.transparent_window,
                        this.safe_mode,
                    ));
                    cx.notify();
                }))
                .into_any_element(),
            pal,
            true,
        ))
        .child(setting_row(
            loc("Cover color glow", "Подсветка в цвет обложки"),
            Some(loc("Adapts glass tint and accents to the playing track", "Подстраивает цвет стекла под текущий трек")),
            toggle_switch("set_mood_lens", "set_mood_lens", mood_lens, pal, anim_on, cx)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.hub.prefs.glass_mood_lens = !this.hub.prefs.glass_mood_lens;
                    this.hub.save_prefs();
                    cx.notify();
                }))
                .into_any_element(),
            pal,
            true,
        ))
        .child(setting_row(
            loc("Ambient Canvas", "Ambient Canvas в «Сейчас играет»"),
            Some(loc("Subtle animated artwork breathing behind the title", "Живое мягкое дыхание обложки сбоку")),
            toggle_switch("set_ambient_canvas", "set_ambient_canvas", ambient_canvas, pal, anim_on, cx)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.hub.prefs.ambient_canvas = !this.hub.prefs.ambient_canvas;
                    this.hub.save_prefs();
                    cx.notify();
                }))
                .into_any_element(),
            pal,
            true,
        ))
        .child(setting_row(
            loc("Dynamic Island", "Мини-остров поверх окон"),
            Some(loc("Floating mini player pinned above other apps", "Компактный плеер поверх остальных окон")),
            toggle_switch("set_island", "set_island", island_on, pal, anim_on, cx)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.toggle_dynamic_island(cx);
                    cx.notify();
                }))
                .into_any_element(),
            pal,
            true,
        ));

        if island_on {
            effects_group = effects_group
                .child(setting_row(
                    loc("Hide island in fullscreen", "Скрывать в полноэкранных окнах"),
                    Some(loc("Automatically stays out of games and movies", "Не мешает в играх и при просмотре видео")),
                    toggle_switch("set_island_fs", "set_island_fs", hide_fs, pal, anim_on, cx)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.hub.prefs.hide_island_in_fullscreen = !this.hub.prefs.hide_island_in_fullscreen;
                            this.hub.save_prefs();
                            cx.notify();
                        }))
                        .into_any_element(),
                    pal,
                    true,
                ))
                .child(setting_row(
                    loc("Lyrics in Dynamic Island", "Показывать текст в Dynamic Island"),
                    Some(loc("Displays the current synced lyric line", "Показывает текущую строку песни")),
                    toggle_switch("set_island_lyrics", "set_island_lyrics", island_lyrics, pal, anim_on, cx)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.hub.prefs.island_show_lyrics = !this.hub.prefs.island_show_lyrics;
                            this.hub.save_prefs();
                            cx.notify();
                        }))
                        .into_any_element(),
                    pal,
                    true,
                ));
        }

        let customization_group = render_customization_section(app, pal, anim_on, cx);
        inner = inner
            .child(main_group)
            .child(customization_group)
            .child(effects_group);
    }

    // 2. Full Equalizer (Pro-Q 4 Visual Curve + Classic Sliders)
    if active_tab == 1 {
        inner = inner.child(render_equalizer_section(app, snap, pal, cx));
    }

    // 3. Audio & System behavior
    let (actual_txt, actual_col) = match (
        snap.actual_output_device.as_deref(),
        snap.output_is_fallback,
        &snap.device_health,
    ) {
        (Some(d), true, _) => (
            format!("{}: {d}", loc("Fallback output", "Запасное устройство")),
            pal.warn_amber,
        ),
        (Some(d), false, _) => (
            format!("{}: {d}", loc("Active output", "Активный вывод")),
            pal.ok_green,
        ),
        (None, _, AudioDeviceHealth::NoOutputDevice) => (
            loc("No audio device found", "Аудиоустройство Windows не найдено").into(),
            pal.err_red,
        ),
        (None, _, AudioDeviceHealth::StreamError(e)) => (
            format!("{}: {e}", loc("Audio error", "Ошибка звука")),
            pal.err_red,
        ),
        _ => (
            loc("Initializing audio…", "Инициализация звука…").into(),
            pal.text_secondary,
        ),
    };
    let devices = app.cached_output_devices.clone();
    let cur_desired = snap.output_device.clone();
    let mut dev_row = div().flex().flex_wrap().gap(px(6.0)).child(
        action_pill(
            "aud_dev_def",
            loc("System default", "По умолчанию"),
            if cur_desired.is_none() { act_bg } else { pal.surface },
            if cur_desired.is_none() { act_fg } else { pal.text_primary },
            pal,
        )
        .on_click(cx.listener(|this, _, _, cx| {
            this.audio.set_output_device(None);
            this.hub
                .push_toast(loc("Output: system default", "Вывод звука: системное устройство"));
            cx.notify();
        })),
    );
    for (idx, d) in devices.into_iter().enumerate() {
        let sel = cur_desired.as_deref() == Some(d.as_str());
        let short: String = d.chars().take(28).collect();
        let d_set = d.clone();
        dev_row = dev_row.child(
            action_pill(
                ("aud_dev", idx),
                short,
                if sel { act_bg } else { pal.surface },
                if sel { act_fg } else { pal.text_primary },
                pal,
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                this.audio.set_output_device(Some(d_set.clone()));
                cx.notify();
            })),
        );
    }

    let pause_disc = app.hub.prefs.pause_on_device_disconnect;
    let auto_skip = app.hub.prefs.auto_skip_errors;
    let autostart = app.hub.prefs.autostart_windows;
    let close_to_tray = app.hub.prefs.close_behavior == CloseBehavior::MinimizeToTray;
    let disc_on = app.discord_enabled;
    let game_mode = app.hub.prefs.game_mode;
    let (gm_active, gm_armed, gm_status_txt) = game_mode_status(game_mode);
    let gm_dot_col = if gm_active {
        pal.ok_green
    } else if gm_armed {
        pal.warn_amber
    } else {
        pal.text_muted
    };
    let gm_badge_bg = if gm_active {
        rgba_u8(52, 211, 153, 28)
    } else if gm_armed {
        rgba_u8(245, 180, 65, 22)
    } else {
        pal.surface
    };
    let gm_badge_border = if gm_active {
        rgba_u8(52, 211, 153, 92)
    } else if gm_armed {
        rgba_u8(245, 180, 65, 76)
    } else {
        pal.border
    };
    let hotkey_like = app.hub.prefs.hotkey_like_enabled;
    let _game_mode_row = div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(8.0))
        .pt(px(4.0))
        .child(
            div()
                .w(px(148.0))
                .text_xs()
                .text_color(pal.text_secondary)
                .child(loc("Game Mode", "Игровой режим")),
        )
        .child(
            action_pill(
                "gm_off",
                loc("Off", "Выкл"),
                if game_mode == GameMode::Off { act_bg } else { pal.surface },
                if game_mode == GameMode::Off { act_fg } else { pal.text_primary },
                pal,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.hub.prefs.game_mode = GameMode::Off;
                this.hub.save_prefs();
                cx.notify();
            })),
        )
        .child(
            action_pill(
                "gm_auto",
                loc("Auto in fullscreen games", "Авто при полноэкранных играх"),
                if game_mode == GameMode::AutoFullscreen { act_bg } else { pal.surface },
                if game_mode == GameMode::AutoFullscreen { act_fg } else { pal.text_primary },
                pal,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.hub.prefs.game_mode = GameMode::AutoFullscreen;
                this.hub.save_prefs();
                cx.notify();
            })),
        )
        .child(
            action_pill(
                "gm_on",
                loc("Always on", "Всегда вкл"),
                if game_mode == GameMode::AlwaysOn { act_bg } else { pal.surface },
                if game_mode == GameMode::AlwaysOn { act_fg } else { pal.text_primary },
                pal,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.hub.prefs.game_mode = GameMode::AlwaysOn;
                this.hub.save_prefs();
                cx.notify();
            })),
        )
        .child(
            div()
                .px(px(10.0))
                .py(px(4.0))
                .rounded(px(999.0))
                .bg(gm_badge_bg)
                .border_1()
                .border_color(gm_badge_border)
                .flex()
                .items_center()
                .gap(px(6.0))
                .child(
                    div()
                        .w(px(6.0))
                        .h(px(6.0))
                        .rounded(px(3.0))
                        .bg(gm_dot_col),
                )
                .child(
                    div()
                        .text_size(px(11.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(if gm_active {
                            pal.ok_green
                        } else if gm_armed {
                            pal.warn_amber
                        } else {
                            pal.text_muted
                        })
                        .child(gm_status_txt),
                ),
        );
    if active_tab == 2 {
        let gm_seg = studio_segmented(
            "set_gm_seg",
            [
                (loc("Off", "Выкл"), game_mode == GameMode::Off),
                (loc("Auto", "Авто"), game_mode == GameMode::AutoFullscreen),
                (loc("Always", "Всегда"), game_mode == GameMode::AlwaysOn),
            ],
            pal,
            anim_on,
            cx,
            |this, idx, _, cx| {
                this.hub.prefs.game_mode = match idx {
                    0 => GameMode::Off,
                    1 => GameMode::AutoFullscreen,
                    _ => GameMode::AlwaysOn,
                };
                this.hub.save_prefs();
                cx.notify();
            },
        );
        let gm_status_pill = div()
            .px(px(9.0))
            .py(px(3.5))
            .rounded(px(999.0))
            .bg(gm_badge_bg)
            .border_1()
            .border_color(gm_badge_border)
            .flex()
            .items_center()
            .gap(px(5.5))
            .child(div().w(px(6.0)).h(px(6.0)).rounded(px(3.0)).bg(gm_dot_col))
            .child(
                div()
                    .text_size(px(10.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(if gm_active {
                        pal.ok_green
                    } else if gm_armed {
                        pal.warn_amber
                    } else {
                        pal.text_muted
                    })
                    .child(gm_status_txt),
            );

        let sound_group = studio_group_card(
            loc("Output & Performance", "Вывод звука и производительность"),
            None::<&str>,
            pal,
        )
        .child(
            div()
                .pb(px(6.0))
                .flex()
                .flex_col()
                .gap(px(8.0))
                .child(div().text_xs().font_weight(FontWeight::MEDIUM).text_color(actual_col).child(actual_txt))
                .child(dev_row),
        )
        .child(setting_row(
            loc("Game Mode", "Игровой режим"),
            Some(loc("Reduces GPU usage while fullscreen games run", "Снижает нагрузку на видеокарту в играх")),
            div()
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(gm_status_pill)
                .child(gm_seg)
                .into_any_element(),
            pal,
            true,
        ));

        let cache_hkey = crate::views::hover_key_str("set_clear_cache_h");
        let cache_ht = crate::views::hover_progress(cache_hkey, 125.0, anim_on);
        let clear_cache_btn = div()
            .id("set_clear_cache")
            .px(px(13.0))
            .py(px(6.0))
            .rounded(px(999.0))
            .bg(crate::views::lerp_rgba(
                pal.surface,
                rgba_u8(239, 68, 68, if pal.is_light { 24 } else { 32 }),
                cache_ht,
            ))
            .border_1()
            .border_color(crate::views::lerp_rgba(
                pal.border,
                rgba_u8(239, 68, 68, 100),
                cache_ht,
            ))
            .text_xs()
            .font_weight(FontWeight::MEDIUM)
            .text_color(pal.err_red)
            .cursor_pointer()
            .on_hover(cx.listener(move |_, hovered: &bool, _, cx| {
                crate::views::set_hover_state(cache_hkey, *hovered);
                cx.notify();
            }))
            .on_click(cx.listener(|this, _, _, cx| {
                this.images.clear_cache();
                this.hub.clear_media_cache_bg();
                cx.notify();
            }))
            .child(loc("Clear cache", "Очистить кэш"));

        refresh_cache_breakdown_async(app, false);
        let cache_bd = settings_ui_state().lock().cache_breakdown;
        let cache_desc: SharedString = if let Some(bd) = cache_bd {
            if is_russian() {
                format!(
                    "Обложки: {} · Волноформы: {} · Обои: {} · Оффлайн: {} · БД: {}",
                    format_bytes_short(bd.artwork_bytes),
                    format_bytes_short(bd.waveform_bytes),
                    format_bytes_short(bd.wallpapers_bytes),
                    format_bytes_short(bd.offline_bytes),
                    format_bytes_short(bd.db_bytes),
                )
                .into()
            } else {
                format!(
                    "Artwork: {} · Waveforms: {} · Wallpapers: {} · Offline: {} · DB: {}",
                    format_bytes_short(bd.artwork_bytes),
                    format_bytes_short(bd.waveform_bytes),
                    format_bytes_short(bd.wallpapers_bytes),
                    format_bytes_short(bd.offline_bytes),
                    format_bytes_short(bd.db_bytes),
                )
                .into()
            }
        } else {
            loc(
                "Frees disk space without removing your likes or settings",
                "Освобождает место, не удаляя лайки и настройки",
            )
            .into()
        };
        let clean_wp_btn = action_pill(
            "set_clean_wp",
            loc("Clean wallpapers", "Очистить обои"),
            pal.surface,
            pal.text_secondary,
            pal,
        )
        .on_click(cx.listener(|this, _, _, cx| {
            this.hub.clear_unused_wallpapers_bg();
            cx.notify();
        }));
        let cache_controls = div()
            .flex()
            .items_center()
            .gap(px(6.0))
            .flex_shrink_0()
            .when(cache_bd.is_some_and(|b| b.wallpapers_bytes > 0), |d| {
                d.child(clean_wp_btn)
            })
            .child(clear_cache_btn);

        let sys_group = studio_group_card(
            loc("Playback & System", "Воспроизведение и система"),
            None::<&str>,
            pal,
        )
        .child(setting_row(
            loc("Global like hotkey", "Глобальный хоткей лайка"),
            Some(loc("Press Ctrl+Alt+L anywhere to like the playing track", "Нажмите Ctrl+Alt+L в любом окне")),
            toggle_switch("set_hotkey_like", "set_hotkey_like", hotkey_like, pal, anim_on, cx)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.hub.prefs.hotkey_like_enabled = !this.hub.prefs.hotkey_like_enabled;
                    this.hub.save_prefs();
                    cx.notify();
                }))
                .into_any_element(),
            pal,
            false,
        ))
        .child(setting_row(
            loc("Pause on headphone disconnect", "Пауза при отключении наушников"),
            Some(loc("Stops audio if your headphones unplug", "Ставит на паузу, если гарнитура отключилась")),
            toggle_switch("aud_pause_disc", "aud_pause_disc", pause_disc, pal, anim_on, cx)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.hub.prefs.pause_on_device_disconnect = !this.hub.prefs.pause_on_device_disconnect;
                    this.audio
                        .set_pause_on_device_disconnect(this.hub.prefs.pause_on_device_disconnect);
                    this.hub.save_prefs();
                    cx.notify();
                }))
                .into_any_element(),
            pal,
            true,
        ))
        .child(setting_row(
            loc("Skip broken tracks", "Пропускать треки с ошибкой"),
            Some(loc("Moves to the next track when a stream fails", "Автоматически переходит к следующему треку")),
            toggle_switch("aud_auto_skip", "aud_auto_skip", auto_skip, pal, anim_on, cx)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.hub.prefs.auto_skip_errors = !this.hub.prefs.auto_skip_errors;
                    this.audio.set_auto_skip_errors(this.hub.prefs.auto_skip_errors);
                    this.hub.save_prefs();
                    cx.notify();
                }))
                .into_any_element(),
            pal,
            true,
        ))
        .child(setting_row(
            loc("Launch with Windows", "Запуск вместе с Windows"),
            Some(loc("Starts Nimbus automatically after sign-in", "Автозапуск при входе в систему")),
            toggle_switch("win_autostart", "win_autostart", autostart, pal, anim_on, cx)
                .on_click(cx.listener(|this, _, _, cx| {
                    let next = !this.hub.prefs.autostart_windows;
                    if rc_ui_core::win_sys::set_windows_autostart(
                        next,
                        this.hub.prefs.autostart_minimized,
                    ) {
                        this.hub.prefs.autostart_windows = next;
                        this.hub.save_prefs();
                    }
                    cx.notify();
                }))
                .into_any_element(),
            pal,
            true,
        ))
        .child(setting_row(
            loc("Minimize to tray on close", "Сворачивать в трей при закрытии"),
            Some(if close_to_tray {
                loc("× and Alt+F4 keep music playing in the background", "Кнопка × и Alt+F4 оставляют музыку в фоне")
            } else {
                loc("× and Alt+F4 exit Nimbus completely", "Кнопка × и Alt+F4 полностью закрывают приложение")
            }),
            toggle_switch("win_close_beh", "win_close_beh", close_to_tray, pal, anim_on, cx)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.hub.prefs.close_behavior =
                        if this.hub.prefs.close_behavior == CloseBehavior::MinimizeToTray {
                            CloseBehavior::QuitApp
                        } else {
                            CloseBehavior::MinimizeToTray
                        };
                    this.hub.save_prefs();
                    cx.notify();
                }))
                .into_any_element(),
            pal,
            true,
        ))
        .child(setting_row(
            loc("Media & cover cache", "Кэш обложек и аудио"),
            Some(cache_desc),
            cache_controls.into_any_element(),
            pal,
            true,
        ));

        let mut social_group = studio_group_card(
            loc("Discord & Friends", "Discord и друзья"),
            None::<&str>,
            pal,
        )
        .child(setting_row(
            loc("Discord Rich Presence", "Показывать трек в Discord"),
            Some(loc("Shows current track, artist, and artwork in Discord", "Отображает текущий трек и обложку в профиле")),
            toggle_switch("set_discord", "set_discord", disc_on, pal, anim_on, cx)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.discord_enabled = !this.discord_enabled;
                    this.audio.set_discord_enabled(this.discord_enabled);
                    let st = this.hub.api.storage();
                    let val = this.discord_enabled;
                    this.hub.rt.spawn_blocking(move || {
                        let _ = st.set_json("discord_rpc_enabled", &val);
                        let _ = st.set_json("discord_rpc", &val);
                    });
                    cx.notify();
                }))
                .into_any_element(),
            pal,
            false,
        ));

        if disc_on {
            let hide_pause = app.hub.prefs.discord_hide_on_pause;
            let cur_disp = app.hub.prefs.discord_status_display;
            let disc_seg = studio_segmented(
                "set_disc_disp_seg",
                [
                    (DiscordStatusDisplayPref::App.title(), cur_disp == DiscordStatusDisplayPref::App),
                    (DiscordStatusDisplayPref::Artist.title(), cur_disp == DiscordStatusDisplayPref::Artist),
                    (DiscordStatusDisplayPref::Track.title(), cur_disp == DiscordStatusDisplayPref::Track),
                ],
                pal,
                anim_on,
                cx,
                |this, idx, _, cx| {
                    let opt = match idx {
                        0 => DiscordStatusDisplayPref::App,
                        1 => DiscordStatusDisplayPref::Artist,
                        _ => DiscordStatusDisplayPref::Track,
                    };
                    this.hub.prefs.discord_status_display = opt;
                    this.audio.set_discord_config(DiscordRpcConfig {
                        hide_on_pause: this.hub.prefs.discord_hide_on_pause,
                        status_display_type: opt.to_audio(),
                    });
                    this.hub.save_prefs();
                    cx.notify();
                },
            );
            social_group = social_group
                .child(setting_row(
                    loc("Hide RPC while paused", "Скрывать RPC на паузе"),
                    Some(loc("When off, Discord shows «Paused» and your current tab", "Если выключено, Discord покажет «На паузе» и текущую вкладку")),
                    toggle_switch("set_discord_hide_pause", "set_discord_hide_pause", hide_pause, pal, anim_on, cx)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.hub.prefs.discord_hide_on_pause = !this.hub.prefs.discord_hide_on_pause;
                            this.audio.set_discord_config(DiscordRpcConfig {
                                hide_on_pause: this.hub.prefs.discord_hide_on_pause,
                                status_display_type: this.hub.prefs.discord_status_display.to_audio(),
                            });
                            this.hub.save_prefs();
                            cx.notify();
                        }))
                        .into_any_element(),
                    pal,
                    true,
                ))
                .child(setting_row(
                    loc("Status text in Discord", "Статус в списке Discord"),
                    None::<&str>,
                    disc_seg,
                    pal,
                    true,
                ));
        }

        let share_friends = app.hub.prefs.share_listening_with_friends;
        social_group = social_group.child(setting_row(
            loc("Share online & last seen", "Показывать онлайн и когда я был в сети"),
            Some(loc("Shows your live track in Friends and last-seen time in your Nimbus profile", "Друзья видят текущий трек, а в профиле видно время последней активности")),
            toggle_switch("set_share_friends", "set_share_friends", share_friends, pal, anim_on, cx)
                .on_click(cx.listener(|this, _, _, cx| {
                    let next = !this.hub.prefs.share_listening_with_friends;
                    this.hub.jam_set_share_listening(next);
                    cx.notify();
                }))
                .into_any_element(),
            pal,
            false,
        ));

        let show_in_top = app.hub.prefs.show_in_leaderboard;
        social_group = social_group.child(setting_row(
            loc("Show in leaderboard", "Показывать меня в топе слушателей"),
            Some(loc("Include your account in the Nimbus Top Listeners ranking", "Участвовать в общем рейтинге слушателей Nimbus")),
            toggle_switch("set_show_in_lb", "set_show_in_lb", show_in_top, pal, anim_on, cx)
                .on_click(cx.listener(|this, _, _, cx| {
                    let next = !this.hub.prefs.show_in_leaderboard;
                    this.hub.set_show_in_leaderboard(next);
                    cx.notify();
                }))
                .into_any_element(),
            pal,
            true,
        ));

        let obs_cfg = app.audio.streamer_overlay_config();
        let obs_on = obs_cfg.enabled;
        let obs_port = obs_cfg.port.max(1024);
        let obs_widget_url = format!("http://127.0.0.1:{obs_port}/?view=overlay&dpr=2");
        let obs_tiktok_url = format!(
            "http://127.0.0.1:{obs_port}/?view=overlay&ratio=9:16&layout=tiktok&peek=smart&pos=tc&dpr=2"
        );
        let obs_studio_url = format!("http://127.0.0.1:{obs_port}/");

        let mut obs_group = studio_group_card(
            loc("OBS & TikTok LIVE", "OBS и TikTok LIVE"),
            Some(loc(
                "Built-in «Now Playing» overlay with smart auto-collapse for 16:9 and 9:16 streams",
                "Встроенный оверлей «Сейчас играет» с умным сворачиванием для 16:9 и 9:16",
            )),
            pal,
        )
        .child(setting_row(
            loc("Stream overlay server", "Оверлей для OBS / TikTok"),
            Some(loc(
                "Runs locally on 127.0.0.1 only when enabled",
                "Локальный HTTP-сервер на 127.0.0.1 — работает только когда включён",
            )),
            toggle_switch("set_obs_overlay", "set_obs_overlay", obs_on, pal, anim_on, cx)
                .on_click(cx.listener(|this, _, _, cx| {
                    let mut cfg = this.audio.streamer_overlay_config();
                    cfg.enabled = !cfg.enabled;
                    let enabled = cfg.enabled;
                    let port = cfg.port.max(1024);
                    this.audio.set_streamer_overlay_config(cfg);
                    if enabled {
                        this.hub.push_toast_with_kind(
                            rc_ui_core::hub::ToastKind::Success,
                            format!(
                                "{}: http://127.0.0.1:{port}/?view=overlay",
                                loc("OBS overlay enabled", "OBS-оверлей включён")
                            ),
                        );
                    } else {
                        this.hub.push_toast(loc("OBS overlay disabled", "OBS-оверлей выключен"));
                    }
                    cx.notify();
                }))
                .into_any_element(),
            pal,
            false,
        ));

        if obs_on {
            let copy_widget = obs_widget_url.clone();
            let copy_tiktok = obs_tiktok_url.clone();
            obs_group = obs_group.child(
                div()
                    .pt(px(10.0))
                    .mt(px(4.0))
                    .border_t_1()
                    .border_color(pal.border)
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap(px(8.0))
                            .child(
                                action_pill(
                                    "set_obs_copy_widget",
                                    loc("Copy widget link", "Скопировать ссылку виджета"),
                                    act_bg,
                                    act_fg,
                                    pal,
                                )
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        copy_widget.clone(),
                                    ));
                                    this.hub.push_toast_with_kind(
                                        rc_ui_core::hub::ToastKind::Success,
                                        loc(
                                            "Widget link copied (OBS / TikTok)",
                                            "Ссылка виджета скопирована в буфер",
                                        ),
                                    );
                                    cx.notify();
                                })),
                            )
                            .child(
                                action_pill(
                                    "set_obs_copy_tiktok",
                                    loc("Copy 9:16 TikTok link", "Ссылка 9:16 TikTok"),
                                    pal.surface,
                                    pal.text_primary,
                                    pal,
                                )
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        copy_tiktok.clone(),
                                    ));
                                    this.hub.push_toast_with_kind(
                                        rc_ui_core::hub::ToastKind::Success,
                                        loc(
                                            "TikTok 9:16 link copied",
                                            "Ссылка 9:16 для TikTok скопирована",
                                        ),
                                    );
                                    cx.notify();
                                })),
                            )
                            .child(
                                action_pill(
                                    "set_obs_open_studio",
                                    loc("Open studio", "Открыть конструктор"),
                                    pal.surface,
                                    pal.text_primary,
                                    pal,
                                )
                                .on_click(cx.listener(move |_, _, _, _| {
                                    open_local_overlay_url(obs_port);
                                })),
                            ),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(pal.text_muted)
                            .child(format!(
                                "{obs_widget_url}  •  {}: {obs_studio_url}  •  OBS ({}): 920×300 (16:9) / 792×312 (9:16)",
                                loc("Studio", "Конструктор"),
                                loc("2× crisp", "2× чётко"),
                            )),
                    ),
            );
        }

        let shortcuts: [(&str, &'static str); 9] = [
            ("Space", loc("Play / Pause", "Пауза / воспроизведение")),
            ("Ctrl+K / /", loc("Command palette", "Командная палитра")),
            ("Ctrl+F", loc("Search", "Поиск")),
            ("F11", loc("Fullscreen", "Полный экран")),
            ("Q / L", loc("Queue / Lyrics panel", "Очередь / текст трека")),
            ("Alt+← / Alt+→", loc("Back / Forward", "Назад / вперёд")),
            ("J / K (↓ / ↑)", loc("Reels prev / next", "Рилсы: пред. / след.")),
            ("Ctrl+Alt+L", loc("Global like hotkey", "Глобальный лайк")),
            ("Esc", loc("Close overlay / Back", "Закрыть окно / назад")),
        ];
        let mut hotkeys_grid = div().flex().flex_wrap().gap(px(8.0)).pt(px(2.0));
        for (keys, desc) in shortcuts {
            hotkeys_grid = hotkeys_grid.child(
                div()
                    .w(px(250.0))
                    .px(px(10.0))
                    .py(px(7.0))
                    .rounded(px(10.0))
                    .bg(pal.surface)
                    .border_1()
                    .border_color(pal.border)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .text_xs()
                            .text_color(pal.text_secondary)
                            .truncate()
                            .child(desc),
                    )
                    .child(
                        div()
                            .px(px(7.0))
                            .py(px(2.5))
                            .rounded(px(6.0))
                            .bg(pal.glass)
                            .border_1()
                            .border_color(pal.border)
                            .text_size(px(10.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(pal.text_primary)
                            .whitespace_nowrap()
                            .child(keys),
                    ),
            );
        }
        let hotkeys_group = studio_group_card(
            loc("Keyboard Shortcuts", "Горячие клавиши"),
            Some(loc(
                "Quick navigation and playback controls",
                "Быстрое управление воспроизведением и навигацией",
            )),
            pal,
        )
        .child(hotkeys_grid);

        inner = inner
            .child(sound_group)
            .child(sys_group)
            .child(hotkeys_group)
            .child(social_group)
            .child(obs_group);
    }

    // 3b. Anti-Garbage filters (hidden channels & blocked tags for My Wave, Feed, Similar)
    if active_tab == 2 {
        let antigarbage_card = settings_inner_card(pal).child(
            crate::views::overlays::render_antigarbage_controls(app, pal, "set_ag", cx),
        );
        inner = inner.child(antigarbage_card);
    }

    // 4. Playlist Import
    let import_btn_label: SharedString = if app.hub.import_running {
        if let Some((done, total, _)) = app.hub.import_progress {
            if is_russian() {
                format!("Импорт {done}/{total}…").into()
            } else {
                format!("Importing {done}/{total}…").into()
            }
        } else {
            loc("Importing…", "Импорт…").into()
        }
    } else {
        loc("Import", "Импортировать").into()
    };
    let mut import_row = div()
        .flex()
        .gap(px(8.0))
        .child(
            text_box_display(
                "set_import_url",
                &app.hub.import_playlist_url,
                "https://music.yandex.ru/playlists/…",
                app.active_field == ActiveTextField::ImportUrl,
                false,
                pal,
            )
            .flex_1()
            .on_click(cx.listener(|this, _, _, cx| {
                this.focus_text_field(ActiveTextField::ImportUrl);
                cx.notify();
            })),
        )
        .child(
            action_pill("set_import_go", import_btn_label, act_bg, act_fg, pal).on_click(
                cx.listener(|this, _, _, cx| {
                    this.hub.start_external_playlist_import();
                    cx.notify();
                }),
            ),
        );
    if app.hub.import_running {
        import_row = import_row.child(
            action_pill(
                "set_import_cancel",
                loc("Cancel", "Отмена"),
                pal.surface,
                pal.text_secondary,
                pal,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.hub.cancel_external_playlist_import();
                cx.notify();
            })),
        );
    }
    let mut import_card = settings_inner_card(pal)
        .child(
            div()
                .text_base()
                .font_weight(FontWeight::BOLD)
                .text_color(pal.text_primary)
                .child(loc("Import playlist", "Импорт плейлиста")),
        )
        .child(
            div()
                .text_xs()
                .text_color(pal.text_secondary)
                .child(loc(
                    "Paste a public link from Yandex Music, Spotify, VK, Deezer, or YouTube",
                    "Вставь публичную ссылку из Яндекс Музыки, Spotify, VK, Deezer или YouTube",
                )),
        )
        .child(import_row);
    if app.hub.import_running
        && let Some((done, total, matched)) = app.hub.import_progress
        && total > 0
    {
        let frac = (done as f32 / total as f32).clamp(0.0, 1.0);
        import_card = import_card.child(
            div()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .child(
                    div()
                        .w_full()
                        .h(px(4.0))
                        .rounded(px(999.0))
                        .bg(pal.surface)
                        .overflow_hidden()
                        .child(
                            div()
                                .h_full()
                                .w(gpui::relative(frac))
                                .rounded(px(999.0))
                                .bg(act_bg),
                        ),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(pal.text_secondary)
                        .child(if is_russian() {
                            format!("Обработано {done} из {total} · найдено на SoundCloud: {matched}")
                        } else {
                            format!("Processed {done} of {total} · matched on SoundCloud: {matched}")
                        }),
                ),
        );
    }
    if let Some(ref err) = app.hub.import_error {
        import_card = import_card.child(
            div()
                .text_xs()
                .text_color(pal.err_red)
                .child(err.clone()),
        );
    }
    if active_tab == 3 {
        inner = inner.child(import_card);
    }

    // 5. Advanced / Power-user disclosure (shown on Tab 3 "Import & Network")
    let _adv_open = app.settings_show_advanced;
    let telem = app.hub.api.net().telemetry_snapshot();
    if active_tab == 3 {
    let adv_hkey = crate::views::hover_key_str("set_adv_toggle");
    let adv_ht = crate::views::hover_progress(adv_hkey, 130.0, anim_on);
    inner = inner.child(
        div()
            .id("set_adv_toggle")
            .bg(crate::views::lerp_rgba(
                settings_inner_card_bg(pal),
                settings_inner_card_hover_bg(pal),
                adv_ht,
            ))
            .on_hover(cx.listener(move |_, hovered: &bool, _, cx| {
                crate::views::set_hover_state(adv_hkey, *hovered);
                cx.notify();
            }))
            .w_full()
            .px(px(18.0))
            .py(px(14.0))
            .rounded(px(16.0))
            .border_1()
            .border_color(pal.border)
            .cursor_pointer()
            .flex()
            .items_center()
            .justify_between()
            .on_click(cx.listener(|this, _, _, cx| {
                this.settings_show_advanced = !this.settings_show_advanced;
                cx.notify();
            }))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(pal.text_primary)
                            .child(loc("Advanced settings", "Расширенные настройки")),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(pal.text_secondary)
                            .child(loc(
                                "Network, proxy, FPS cap, window material, waveform style & diagnostics",
                                "Сеть и прокси, лимит FPS, материал окна, стиль волны и диагностика",
                            )),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .child(
                        div()
                            .text_xs()
                            .text_color(if telem.connected_ok { pal.ok_green } else { pal.warn_amber })
                            .child(if telem.connected_ok {
                                loc("Connected", "Сеть в норме")
                            } else {
                                loc("Check network", "Проверь сеть")
                            }),
                    )
                    .child({
                        let ch_col = pal.text_secondary;
                        let rot = adv_eased * std::f32::consts::FRAC_PI_2;
                        div()
                            .w(px(14.0))
                            .h(px(14.0))
                            .flex_shrink_0()
                            .child(
                                gpui::canvas(
                                    move |_, _, _| (),
                                    move |bounds, (), window, _| {
                                        let cx_p = f32::from(bounds.origin.x) + f32::from(bounds.size.width) * 0.5;
                                        let cy_p = f32::from(bounds.origin.y) + f32::from(bounds.size.height) * 0.5;
                                        let (sr, cr) = rot.sin_cos();
                                        let rot_pt = |dx: f32, dy: f32| {
                                            point(px(cx_p + dx * cr - dy * sr), px(cy_p + dx * sr + dy * cr))
                                        };
                                        let mut pb = gpui::PathBuilder::stroke(px(1.6));
                                        pb.move_to(rot_pt(-2.0, -4.0));
                                        pb.line_to(rot_pt(2.4, 0.0));
                                        pb.line_to(rot_pt(-2.0, 4.0));
                                        if let Ok(path) = pb.build() {
                                            window.paint_path(path, ch_col);
                                        }
                                    },
                                )
                                .size_full(),
                            )
                    }),
            ),
    );

    if adv_eased > 0.01 {
        let mut adv_col = div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(16.0))
            .pt(px((1.0 - adv_eased) * -10.0))
            .opacity(adv_eased);
        let cur_fps = app.hub.prefs.fps_limit;
        let time_atm = app.hub.prefs.time_atmosphere;

        let mut perf_card = settings_inner_card(pal).child(
            div()
                .text_sm()
                .font_weight(FontWeight::BOLD)
                .text_color(pal.text_primary)
                .child(loc("Display & Effects", "Отображение и эффекты")),
        );

        let mut fps_row = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(6.0))
            .child(
                div()
                    .w(px(148.0))
                    .text_xs()
                    .text_color(pal.text_secondary)
                    .child(loc("FPS limit", "Лимит FPS")),
            );
        let auto_fps_lbl = format!(
            "{} ({} {})",
            loc("Auto", "Авто"),
            app.detected_monitor_hz(),
            loc("Hz", "Гц")
        );
        for (opt, lbl) in [
            (None, auto_fps_lbl.as_str()),
            (Some(60), "60"),
            (Some(120), "120"),
            (Some(144), "144"),
            (Some(165), "165"),
            (Some(240), "240"),
        ] {
            let sel = cur_fps == opt;
            fps_row = fps_row.child(
                action_pill(
                    ("set_fps", opt.unwrap_or(999) as usize),
                    lbl.to_string(),
                    if sel { act_bg } else { pal.surface },
                    if sel { act_fg } else { pal.text_primary },
                    pal,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.hub.prefs.fps_limit = opt;
                    this.hub.save_prefs();
                    cx.notify();
                })),
            );
        }
        perf_card = perf_card.child(fps_row);

        if !is_legacy {
            if transp {
                let mut bd_row = div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(6.0))
                    .child(
                        div()
                            .w(px(148.0))
                            .text_xs()
                            .text_color(pal.text_secondary)
                            .child(loc("Window blur material", "Материал окна")),
                    );
                for bd in [
                    DwmBackdrop::Acrylic,
                    DwmBackdrop::Mica,
                    DwmBackdrop::Transparent,
                    DwmBackdrop::Solid,
                ] {
                    let sel = app.theme.studio.dwm_backdrop == bd;
                    bd_row = bd_row.child(
                        action_pill(
                            ("gs_bd", bd as usize),
                            bd.title(),
                            if sel { act_bg } else { pal.surface },
                            if sel { act_fg } else { pal.text_primary },
                            pal,
                        )
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.theme.studio.dwm_backdrop = bd;
                            this.save_theme();
                            window.set_background_appearance(backdrop_appearance(
                                &this.theme,
                                this.hub.prefs.transparent_window,
                                this.safe_mode,
                            ));
                            cx.notify();
                        })),
                    );
                }
                perf_card = perf_card.child(bd_row);
            }

            let mut style_row = div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(6.0))
                .child(
                    div()
                        .w(px(148.0))
                        .text_xs()
                        .text_color(pal.text_secondary)
                        .child(loc("Waveform style", "Стиль волны")),
                );
            for (ws, lbl) in [
                (WaveStyle::ClassicBars, loc("Classic", "Классика")),
                (WaveStyle::MirroredBars, loc("Mirrored", "Зеркальная")),
                (WaveStyle::LiveFftSpectrum, loc("Live spectrum", "Спектр")),
            ] {
                let sel = app.theme.studio.wave_style == ws;
                style_row = style_row.child(
                    action_pill(
                        ("gs_ws", ws as usize),
                        lbl,
                        if sel { act_bg } else { pal.surface },
                        if sel { act_fg } else { pal.text_primary },
                        pal,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.theme.studio.wave_style = ws;
                        this.save_theme();
                        cx.notify();
                    })),
                );
            }
            perf_card = perf_card.child(style_row);
        }

        perf_card = perf_card.child(
            div().flex().flex_wrap().gap(px(8.0)).child(
                action_pill(
                    "set_time_atm",
                    if time_atm {
                        loc("Time-of-day tint: On", "Оттенок по времени суток: ВКЛ")
                    } else {
                        loc("Time-of-day tint: Off", "Оттенок по времени суток: ВЫКЛ")
                    },
                    if time_atm { pal.accent_soft } else { pal.surface },
                    pal.text_primary,
                    pal,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.hub.prefs.time_atmosphere = !this.hub.prefs.time_atmosphere;
                    this.hub.save_prefs();
                    cx.notify();
                })),
            ),
        );
        adv_col = adv_col.child(perf_card);

        // Nimbus Server (Jam & Friends Live Presence)
        let jam_status_lbl = match app.hub.jam_status {
            JamConnectionStatus::Connected => {
                if let Some(ms) = app.hub.jam_ping_ms {
                    format!("{} · {ms} {}", loc("Connected", "Подключено"), loc("ms", "мс"))
                } else {
                    loc("Connected", "Подключено").to_string()
                }
            }
            JamConnectionStatus::Connecting => loc("Connecting…", "Подключение…").to_string(),
            JamConnectionStatus::Disconnected => loc("Offline", "Отключено").to_string(),
        };
        let jam_status_col = match app.hub.jam_status {
            JamConnectionStatus::Connected => pal.ok_green,
            JamConnectionStatus::Connecting => pal.warn_amber,
            JamConnectionStatus::Disconnected => pal.text_muted,
        };
        let jam_server_card = settings_inner_card(pal)
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::BOLD)
                            .text_color(pal.text_primary)
                            .child(loc(
                                "Nimbus Server (Jam & Live Friends)",
                                "Nimbus Server (Jam и лента друзей)",
                            )),
                    )
                    .child(div().text_xs().text_color(jam_status_col).child(jam_status_lbl)),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(pal.text_secondary)
                    .child(loc(
                        "WebSocket endpoint (supports ws:// and wss://)",
                        "Адрес WebSocket-сервера (поддерживаются ws:// и wss://)",
                    )),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        text_box_display(
                            "set_jam_url_box",
                            &app.hub.jam_server_url_draft,
                            rc_core::DEFAULT_JAM_WS_URL,
                            app.active_field == ActiveTextField::JamServerUrl,
                            false,
                            pal,
                        )
                        .flex_1()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.focus_text_field(ActiveTextField::JamServerUrl);
                            cx.notify();
                        })),
                    )
                    .child(
                        action_pill(
                            "set_jam_url_apply",
                            loc("Connect", "Подключить"),
                            act_bg,
                            act_fg,
                            pal,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.hub.jam_apply_server_url();
                            if this.active_field == ActiveTextField::JamServerUrl {
                                this.active_field = ActiveTextField::None;
                            }
                            cx.notify();
                        })),
                    ),
            );
        adv_col = adv_col.child(jam_server_card);

        // Version & Updates card
        let upd_avail = app.hub.available_update.clone();
        let upd_busy = app.hub.update_check_in_flight;
        let upd_status_lbl = if upd_busy {
            loc("Checking…", "Проверка…").to_string()
        } else if let Some(ref rel) = upd_avail {
            format!("{} v{}", loc("Available", "Доступна"), rel.version)
        } else if app.hub.update_check_error.is_some() {
            loc("Offline", "Нет связи").to_string()
        } else if app.hub.update_checked_once {
            loc("Up to date", "Актуальная").to_string()
        } else {
            format!("v{}", rc_core::CURRENT_VERSION)
        };
        let upd_status_col = if upd_avail.is_some() {
            pal.accent
        } else if app.hub.update_check_error.is_some() {
            pal.warn_amber
        } else if app.hub.update_checked_once {
            pal.ok_green
        } else {
            pal.text_muted
        };
        let has_current_notes = app.hub.current_release_notes.is_some();
        let upd_card = settings_inner_card(pal)
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::BOLD)
                            .text_color(pal.text_primary)
                            .child(loc("Updates & Version", "Обновления и версия")),
                    )
                    .child(
                        div()
                            .text_xs()
                            .font_weight(if upd_avail.is_some() {
                                FontWeight::SEMIBOLD
                            } else {
                                FontWeight::MEDIUM
                            })
                            .text_color(upd_status_col)
                            .child(upd_status_lbl),
                    ),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(pal.text_secondary)
                    .child(format!(
                        "{}: Nimbus v{} · {}",
                        loc("Installed", "Установлена"),
                        rc_core::CURRENT_VERSION,
                        if rc_core::updater::updates_configured() {
                            loc("Ed25519 manifest verified", "Ed25519-подпись вкл")
                        } else {
                            loc("local build (unsigned manifest)", "локальная сборка")
                        }
                    )),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(8.0))
                    .child(
                        action_pill(
                            "set_upd_check",
                            if upd_busy {
                                loc("Checking…", "Проверка…")
                            } else {
                                loc("Check for updates", "Проверить обновления")
                            },
                            pal.surface,
                            pal.text_primary,
                            pal,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.hub.check_for_server_updates(true);
                            cx.notify();
                        })),
                    )
                    .children(upd_avail.clone().map(|rel| {
                        action_pill(
                            "set_upd_open",
                            format!("{} v{}", loc("What's new in", "Что нового в"), rel.version),
                            act_bg,
                            act_fg,
                            pal,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.hub.open_update_modal();
                            cx.notify();
                        }))
                    }))
                    .children(has_current_notes.then(|| {
                        action_pill(
                            "set_upd_changelog",
                            loc("Changelog", "Чейнджлог"),
                            pal.surface,
                            pal.text_secondary,
                            pal,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.hub.open_current_changelog_modal();
                            cx.notify();
                        }))
                    })),
            );
        adv_col = adv_col.child(upd_card);

        // Network & Anti-Block
        let saved_cfg = app.hub.api.net().config();
        app.hub.net_draft.ensure_initialized(&saved_cfg);
        let mode_cur = app.hub.net_draft.mode;
        let can_apply = app
            .hub
            .net_draft
            .can_apply(&saved_cfg, app.hub.net_config_saving);
        let mut net_card = settings_inner_card(pal).child(
            div()
                .flex()
                .justify_between()
                .items_center()
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::BOLD)
                        .text_color(pal.text_primary)
                        .child(tr("net.title")),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(if telem.connected_ok { pal.ok_green } else { pal.warn_amber })
                        .child(format!(
                            "{} · {} · OK {}",
                            telem.status_label, telem.active_strategy, telem.requests_ok
                        )),
                ),
        );

        let force_relay = app.hub.net_draft.force_chunked_relay;
        let mut mode_row = div().flex().flex_wrap().gap(px(6.0));
        for (m, lbl) in [
            (NetMode::AutoAntiBlock, loc("Auto bypass", "Авто обход")),
            (NetMode::UpstreamProxy, loc("Proxy", "Прокси")),
            (NetMode::Direct, loc("Direct", "Прямое")),
        ] {
            let sel = mode_cur == m && !(m == NetMode::AutoAntiBlock && force_relay);
            mode_row = mode_row.child(
                action_pill(
                    ("set_net_m", m as usize),
                    lbl,
                    if sel { act_bg } else { pal.surface },
                    if sel { act_fg } else { pal.text_primary },
                    pal,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    let saved = this.hub.api.net().config();
                    let was_force = this.hub.net_draft.force_chunked_relay;
                    this.hub.net_draft.force_chunked_relay = false;
                    let changed = this.hub.net_draft.set_mode(m, &saved)
                        || (was_force && m == NetMode::AutoAntiBlock);
                    if changed {
                        this.hub.net_draft.mark_dirty();
                        this.hub.apply_net_draft(None, false);
                    }
                    cx.notify();
                })),
            );
        }
        if app.hub.relay_enabled {
            let sel = mode_cur == NetMode::AutoAntiBlock && force_relay;
            mode_row = mode_row.child(
                action_pill(
                    "set_net_force_relay",
                    loc("Relay only", "Только релей"),
                    if sel { act_bg } else { pal.surface },
                    if sel { act_fg } else { pal.text_primary },
                    pal,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    let saved = this.hub.api.net().config();
                    this.hub.net_draft.force_chunked_relay = true;
                    let _ = this.hub.net_draft.set_mode(NetMode::AutoAntiBlock, &saved);
                    this.hub.net_draft.mark_dirty();
                    this.hub.apply_net_draft(None, false);
                    cx.notify();
                })),
            );
        }
        mode_row = mode_row.child(
            action_pill(
                "set_run_diag",
                if app.hub.diag_running {
                    loc("Testing…", "Проверка…")
                } else {
                    loc("Check connection", "Проверить сеть")
                },
                pal.surface,
                pal.text_primary,
                pal,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.hub.run_diagnostics();
                cx.notify();
            })),
        );
        net_card = net_card.child(mode_row);

        if mode_cur == NetMode::AutoAntiBlock && !force_relay {
            let cur_desync = app.hub.net_draft.desync;
            let mut drow = div().flex().flex_wrap().gap(px(6.0));
            for (idx, (ds, lbl)) in [
                (DesyncStrategy::Auto, "Auto"),
                (DesyncStrategy::TlsSniMultiRecord, "SNI Multi"),
                (DesyncStrategy::TlsRecordSplit, "TLS Split"),
                (DesyncStrategy::SplitSni, "TCP SNI"),
                (DesyncStrategy::Disabled, "Off"),
            ]
            .into_iter()
            .enumerate()
            {
                drow = drow.child(
                    action_pill(
                        ("set_ds", idx),
                        lbl,
                        if cur_desync == ds { act_bg } else { pal.surface },
                        if cur_desync == ds { act_fg } else { pal.text_primary },
                        pal,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.hub.net_draft.desync = ds;
                        this.hub.net_draft.mark_dirty();
                        this.hub.apply_net_draft(None, false);
                        cx.notify();
                    })),
                );
            }
            net_card = net_card.child(drow);
        }

        if mode_cur == NetMode::UpstreamProxy
            || !app.hub.net_draft.upstream_proxy.is_empty()
            || !app.hub.net_draft.api_relay_base.is_empty()
        {
            net_card = net_card
                .child(
                    div()
                        .flex()
                        .gap(px(8.0))
                        .child(
                            text_box_display(
                                "set_proxy_box",
                                &app.hub.net_draft.upstream_proxy,
                                "socks5://127.0.0.1:1080 | https://proxy:8443",
                                app.active_field == ActiveTextField::ProxyUrl,
                                false,
                                pal,
                            )
                            .flex_1()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.active_field = ActiveTextField::ProxyUrl;
                                cx.notify();
                            })),
                        )
                        .child(
                            text_box_display(
                                "set_relay_box",
                                &app.hub.net_draft.api_relay_base,
                                "https://worker.workers.dev (API relay)",
                                app.active_field == ActiveTextField::RelayUrl,
                                false,
                                pal,
                            )
                            .flex_1()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.active_field = ActiveTextField::RelayUrl;
                                cx.notify();
                            })),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .gap(px(8.0))
                        .child(
                            action_pill(
                                "set_net_apply",
                                loc("Save proxy", "Применить прокси"),
                                if can_apply { act_bg } else { pal.surface },
                                if can_apply { act_fg } else { pal.text_secondary },
                                pal,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.hub
                                    .apply_net_draft(Some(loc("Network settings saved", "Настройки сети сохранены")), false);
                                cx.notify();
                            })),
                        )
                        .child(
                            action_pill(
                                "set_net_test",
                                if app.hub.net_draft.probe_testing {
                                    loc("Testing…", "Проверка…")
                                } else {
                                    loc("Test proxy", "Тест прокси")
                                },
                                pal.surface,
                                pal.text_primary,
                                pal,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.hub.test_net_draft_connectivity();
                                cx.notify();
                            })),
                        ),
                );
        }

        if let Some(ref res) = app.hub.net_draft.probe_result {
            let (t, c) = match res {
                Ok(m) => (m.clone(), pal.ok_green),
                Err(e) => (e.clone(), pal.warn_amber),
            };
            net_card = net_card.child(div().text_xs().text_color(c).child(t));
        }
        if let Some(err) = app
            .hub
            .net_draft
            .last_validation_error
            .as_deref()
            .or(app.hub.net_config_error.as_deref())
        {
            net_card = net_card.child(div().text_xs().text_color(pal.err_red).child(err.to_string()));
        }
        if let Some(ref rep) = app.hub.diag_report {
            let proxy_label = app
                .hub
                .api
                .net()
                .config()
                .upstream_proxy
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|u| {
                    let after_scheme = u.split_once("://").map(|(_, rest)| rest).unwrap_or(u);
                    let authority = after_scheme.split('/').next().unwrap_or(after_scheme);
                    let host_port = authority.rsplit_once('@').map(|(_, h)| h).unwrap_or(authority);
                    if host_port.is_empty() {
                        loc("On", "Вкл").to_string()
                    } else {
                        host_port.to_string()
                    }
                })
                .unwrap_or_else(|| loc("Off", "Выкл").to_string());
            let badge = |label: String, ok: bool| {
                div()
                    .px(px(8.0))
                    .py(px(3.0))
                    .rounded(px(999.0))
                    .bg(if ok {
                        rgba_u8(34, 197, 94, if pal.is_light { 24 } else { 32 })
                    } else {
                        rgba_u8(245, 158, 11, if pal.is_light { 24 } else { 34 })
                    })
                    .border_1()
                    .border_color(if ok {
                        rgba_u8(34, 197, 94, 70)
                    } else {
                        rgba_u8(245, 158, 11, 80)
                    })
                    .text_size(px(10.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(if ok { pal.ok_green } else { pal.warn_amber })
                    .child(label)
            };
            let mut diag_box = div()
                .w_full()
                .p(px(10.0))
                .rounded(px(12.0))
                .bg(pal.surface)
                .border_1()
                .border_color(pal.border)
                .flex()
                .flex_col()
                .gap(px(8.0))
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap(px(6.0))
                        .child(badge(format!("DoH · {} {}", rep.doh_latency_ms, loc("ms", "мс")), rep.doh_ok))
                        .child(badge(format!("API · {} {}", rep.api_latency_ms, loc("ms", "мс")), rep.api_ok))
                        .child(badge(format!("CDN · {} {}", rep.cdn_latency_ms, loc("ms", "мс")), rep.audio_cdn_ok))
                        .child(
                            div()
                                .px(px(8.0))
                                .py(px(3.0))
                                .rounded(px(999.0))
                                .bg(pal.glass)
                                .border_1()
                                .border_color(pal.border)
                                .text_size(px(10.5))
                                .text_color(pal.text_secondary)
                                .child(format!("{}: {}", loc("Strategy", "Стратегия"), rep.active_strategy)),
                        )
                        .child(
                            div()
                                .px(px(8.0))
                                .py(px(3.0))
                                .rounded(px(999.0))
                                .bg(pal.glass)
                                .border_1()
                                .border_color(pal.border)
                                .text_size(px(10.5))
                                .text_color(pal.text_secondary)
                                .child(format!("{}: {proxy_label}", loc("Proxy", "Прокси"))),
                        ),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(if rep.overall_ok {
                            pal.ok_green
                        } else {
                            pal.warn_amber
                        })
                        .child(rep.recommendation.clone()),
                );
            if !rep.steps.is_empty() {
                let mut steps_col = div().flex().flex_col().gap(px(3.0));
                for st in rep.steps.iter().take(12) {
                    let st_col = if st.ok { pal.ok_green } else { pal.err_red };
                    let suffix = if let Some(ref cat) = st.error_category {
                        format!("{} {} · {cat}", st.latency_ms, loc("ms", "мс"))
                    } else {
                        format!("{} {}", st.latency_ms, loc("ms", "мс"))
                    };
                    steps_col = steps_col.child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.0))
                            .text_size(px(10.5))
                            .child(
                                div()
                                    .min_w_0()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.0))
                                    .child(div().w(px(5.0)).h(px(5.0)).rounded(px(999.0)).bg(st_col).flex_shrink_0())
                                    .child(div().text_color(pal.text_secondary).truncate().child(st.name.clone())),
                            )
                            .child(div().flex_shrink_0().text_color(pal.text_muted).child(suffix)),
                    );
                }
                diag_box = diag_box.child(steps_col);
            }
            net_card = net_card.child(diag_box);
        }
        adv_col = adv_col.child(net_card);

        // Diagnostics & Support Report
        adv_col = adv_col.child(render_diagnostics_section(app, snap, pal, cx));
        inner = inner.child(adv_col);
    }
    }

    // Left cover-reactive vertical Studio Control Center rail (parallel glass shell & header band!)
    let tabs: [(usize, &'static str, &'static str); 4] = [
        (0, "icons/sparkle.svg", loc("Appearance", "Оформление")),
        (1, "icons/eq.svg", loc("Sound & EQ", "Звук и EQ")),
        (2, "icons/wave.svg", loc("Wave & System", "Волна и система")),
        (3, "icons/settings.svg", loc("Import & Network", "Импорт и сеть")),
    ];
    let nav_hover_bg = if pal.is_light {
        rgba_u8(15, 23, 42, 16)
    } else {
        rgba_u8(255, 255, 255, 18)
    };
    let mut rail_nav = div().w_full().flex().flex_col().gap(px(4.0));
    for (idx, icon_path, label) in tabs {
        let is_sel = active_tab == idx;
        let hkey = crate::views::hover_key("set_tab", idx);
        let ht = crate::views::hover_progress(hkey, 130.0, anim_on);
        let acc = pal.accent_rgb;
        let sel_bg = rgba_u8(acc[0], acc[1], acc[2], if pal.is_light { 36 } else { 44 });
        let row_bg = if is_sel {
            sel_bg
        } else {
            crate::views::lerp_rgba(clear_bg, nav_hover_bg, ht)
        };
        let row_border = if is_sel {
            rgba_u8(acc[0], acc[1], acc[2], 78)
        } else {
            clear_bg
        };
        let icon_col = if is_sel {
            pal.accent
        } else {
            crate::views::lerp_rgba(pal.text_muted, pal.text_primary, ht)
        };
        let text_col = if is_sel {
            pal.text_primary
        } else {
            crate::views::lerp_rgba(pal.text_secondary, pal.text_primary, ht)
        };
        rail_nav = rail_nav.child(
            div()
                .id(("set_nav_tab", idx))
                .w_full()
                .h(px(40.0))
                .px(px(12.0))
                .rounded(px(12.0))
                .bg(row_bg)
                .border_1()
                .border_color(row_border)
                .cursor_pointer()
                .flex()
                .items_center()
                .gap(px(10.0))
                .on_hover(cx.listener(move |_, hovered: &bool, _, cx| {
                    crate::views::set_hover_state(hkey, *hovered);
                    cx.notify();
                }))
                .on_click(cx.listener(move |this, _, _, cx| {
                    let mut st = settings_ui_state().lock();
                    if st.active_tab != idx {
                        st.active_tab = idx;
                        st.tab_anim = if this.hub.prefs.animations_enabled { 0.0 } else { 1.0 };
                        st.last_tick = std::time::Instant::now();
                        this.smooth_scroll.reset_y("settings_scroll");
                    }
                    cx.notify();
                }))
                .child(
                    crate::assets::icon_svg(icon_path)
                        .size(px(16.0))
                        .flex_shrink_0()
                        .text_color(icon_col),
                )
                .child(
                    div()
                        .text_xs()
                        .font_weight(if is_sel {
                            FontWeight::SEMIBOLD
                        } else {
                            FontWeight::MEDIUM
                        })
                        .text_color(text_col)
                        .whitespace_nowrap()
                        .truncate()
                        .child(label),
                ),
        );
    }

    let logout_hkey = crate::views::hover_key_str("set_logout_btn");
    let logout_ht = crate::views::hover_progress(logout_hkey, 130.0, anim_on);
    let logout_btn = div()
        .id("set_logout")
        .w_full()
        .h(px(36.0))
        .px(px(12.0))
        .rounded(px(11.0))
        .bg(crate::views::lerp_rgba(
            clear_bg,
            rgba_u8(239, 68, 68, if pal.is_light { 22 } else { 30 }),
            logout_ht,
        ))
        .cursor_pointer()
        .flex()
        .items_center()
        .gap(px(9.0))
        .on_hover(cx.listener(move |_, hovered: &bool, _, cx| {
            crate::views::set_hover_state(logout_hkey, *hovered);
            cx.notify();
        }))
        .on_click(cx.listener(|this, _, _, cx| {
            this.images.clear_cache();
            this.hub.logout();
            cx.notify();
        }))
        .child(
            crate::assets::icon_svg("icons/close.svg")
                .size(px(13.5))
                .text_color(pal.err_red),
        )
        .child(
            div()
                .text_xs()
                .font_weight(FontWeight::MEDIUM)
                .text_color(pal.err_red)
                .child(loc("Sign out", "Выйти из аккаунта")),
        );

    let stage_w = (app.viewport_size[0] - app.stage_insets[0] - app.stage_insets[1]).max(320.0);
    let compact_set = stage_w < 820.0;

    let right_header = div()
        .w_full()
        .h(px(64.0))
        .px(px(22.0))
        .flex_shrink_0()
        .border_b_1()
        .border_color(divider_col)
        .flex()
        .flex_col()
        .justify_center()
        .gap(px(2.0))
        .child(
            div()
                .opacity(0.35 + 0.65 * tab_eased)
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(
                    div()
                        .text_size(px(18.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(pal.text_primary)
                        .child(tab_title),
                )
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(pal.text_secondary)
                        .truncate()
                        .child(tab_sub),
                ),
        );

    if compact_set {
        let compact_rail = settings_glass_shell(pal)
            .w_full()
            .child(
                div()
                    .w_full()
                    .h(px(52.0))
                    .px(px(18.0))
                    .flex_shrink_0()
                    .border_b_1()
                    .border_color(divider_col)
                    .flex()
                    .items_center()
                    .child(
                        div()
                            .text_size(px(16.0))
                            .font_weight(FontWeight::BOLD)
                            .text_color(pal.text_primary)
                            .child(tr("nav.settings")),
                    ),
            )
            .child(div().p(px(12.0)).child(rail_nav))
            .child(
                div()
                    .px(px(12.0))
                    .py(px(10.0))
                    .border_t_1()
                    .border_color(divider_col)
                    .child(logout_btn),
            );
        let compact_panel = settings_glass_shell(pal)
            .w_full()
            .child(right_header)
            .child(div().w_full().min_w_0().px(px(16.0)).py(px(16.0)).child(inner));
        let scroll_content = div()
            .w_full()
            .min_w_0()
            .min_h_full()
            .flex_shrink_0()
            .px(px(16.0))
            .pt(px(72.0))
            .pb(px(124.0))
            .flex()
            .flex_col()
            .gap(px(14.0))
            .on_scroll(cx.listener(|this, ev: &gpui::ScrollEvent, _, cx| {
                let dy = f32::from(ev.delta.pixel_delta(px(52.0)).y);
                this.smooth_scroll
                    .push_scroll_y("settings_scroll", dy, ev.delta.precise(), None);
                cx.stop_propagation();
                cx.notify();
            }))
            .child(compact_rail)
            .child(compact_panel);
        return div()
            .id("gpui_settings_scroll")
            .track_scroll(&scroll_h)
            .size_full()
            .min_w_0()
            .overflow_y_scroll()
            .overflow_x_hidden()
            .child(scroll_content)
            .into_any_element();
    }

    let left_rail = settings_glass_shell(pal)
        .w(px(224.0))
        .h_full()
        .flex_shrink_0()
        .child(
            div()
                .w_full()
                .h(px(64.0))
                .px(px(18.0))
                .flex_shrink_0()
                .border_b_1()
                .border_color(divider_col)
                .flex()
                .items_center()
                .child(
                    div()
                        .text_size(px(16.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(pal.text_primary)
                        .child(tr("nav.settings")),
                ),
        )
        .child(
            div()
                .flex_1()
                .min_h_0()
                .p(px(12.0))
                .flex()
                .flex_col()
                .child(rail_nav),
        )
        .child(
            div()
                .px(px(12.0))
                .py(px(12.0))
                .flex_shrink_0()
                .border_t_1()
                .border_color(divider_col)
                .flex()
                .flex_col()
                .gap(px(10.0))
                .child(logout_btn)
                .child(
                    div()
                        .px(px(4.0))
                        .flex()
                        .flex_col()
                        .gap(px(4.0))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(10.0))
                                .child(
                                    div()
                                        .id("settings_link_tg")
                                        .cursor_pointer()
                                        .text_size(px(11.0))
                                        .text_color(pal.text_muted)
                                        .hover(|s| s.text_color(pal.text_primary))
                                        .child("Telegram")
                                        .on_click(|_, _, _| {
                                            open_allowed_link("https://t.me/nimbusclient");
                                        }),
                                )
                                .child(
                                    div()
                                        .text_size(px(10.5))
                                        .text_color(pal.text_muted)
                                        .child("·"),
                                )
                                .child(
                                    div()
                                        .id("settings_link_gh")
                                        .cursor_pointer()
                                        .text_size(px(11.0))
                                        .text_color(pal.text_muted)
                                        .hover(|s| s.text_color(pal.text_primary))
                                        .child("GitHub")
                                        .on_click(|_, _, _| {
                                            open_allowed_link(
                                                "https://github.com/NimbusMusic/nimbus",
                                            );
                                        }),
                                ),
                        )
                        .child({
                            let ver_has_update = app.hub.available_update.is_some();
                            div()
                                .id("settings_version_btn")
                                .cursor_pointer()
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .text_size(px(10.5))
                                .text_color(pal.text_muted)
                                .hover(|s| s.text_color(pal.text_primary))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if this.hub.available_update.is_some() {
                                        this.hub.open_update_modal();
                                    } else {
                                        this.hub.open_current_changelog_modal();
                                    }
                                    cx.notify();
                                }))
                                .child(format!(
                                    "© 2026 Nimbus · GPL-3.0 · v{}",
                                    rc_core::CURRENT_VERSION
                                ))
                                .children(ver_has_update.then(|| {
                                    div()
                                        .w(px(6.0))
                                        .h(px(6.0))
                                        .flex_shrink_0()
                                        .rounded(px(999.0))
                                        .bg(pal.accent)
                                }))
                        }),
                ),
        );

    let scroll_content = div()
        .w_full()
        .min_w_0()
        .flex_shrink_0()
        .px(px(18.0))
        .pt(px(12.0))
        .pb(px(22.0))
        .flex()
        .flex_col()
        .on_scroll(cx.listener(|this, ev: &gpui::ScrollEvent, _, cx| {
            let dy = f32::from(ev.delta.pixel_delta(px(52.0)).y);
            this.smooth_scroll.push_wheel_y("settings_scroll", dy, None);
            cx.stop_propagation();
            cx.notify();
        }))
        .child(inner);

    let right_panel = settings_glass_shell(pal)
        .flex_1()
        .min_w_0()
        .h_full()
        .child(right_header)
        .child(
            div()
                .id("gpui_settings_scroll")
                .track_scroll(&scroll_h)
                .flex_1()
                .w_full()
                .min_w_0()
                .min_h_0()
                .overflow_y_scroll()
                .overflow_x_hidden()
                .child(scroll_content),
        );

    // Match `render_now_playing_panel` outer vertical rails (`pt(72)`, `pb(104)`) exactly so
    // Settings left rail, Settings content panel, and «Сейчас играет» sit perfectly parallel.
    let content_row = div()
        .size_full()
        .min_w_0()
        .max_w(px(1080.0))
        .mx_auto()
        .px(px(20.0))
        .pt(px(72.0))
        .pb(px(104.0))
        .flex()
        .items_stretch()
        .gap(px(14.0))
        .child(left_rail)
        .child(right_panel);

    div()
        .size_full()
        .min_w_0()
        .overflow_hidden()
        .child(content_row)
        .into_any_element()
}

pub fn render_diagnostics_section(
    app: &mut NimbusGpuiApp,
    snap: &PlaybackSnapshot,
    pal: &GpuiPalette,
    cx: &mut Context<NimbusGpuiApp>,
) -> AnyElement {
    let show_details = app.settings_show_diag_details;
    let snap_for_copy = snap.clone();
    let snap_for_save = snap.clone();
    let report = show_details.then(|| app.build_support_report_text(snap));

    let mut card = section_card(pal)
        .child(
            div()
                .flex()
                .justify_between()
                .items_center()
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::BOLD)
                        .text_color(pal.text_primary)
                        .child(loc("Support & Diagnostics", "Отчёт для поддержки")),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(pal.ok_green)
                        .child(loc("No tokens included", "Без токенов и паролей")),
                ),
        )
        .child(
            div()
                .flex()
                .flex_wrap()
                .gap(px(8.0))
                .child(
                    action_pill(
                        "gpui_diag_copy",
                        loc("Copy report", "Скопировать отчёт"),
                        pal.pill_active_bg,
                        pal.pill_active_fg,
                        pal,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let text = this.build_support_report_text(&snap_for_copy);
                        cx.write_to_clipboard(ClipboardItem::new_string(text));
                        this.hub.push_toast_with_kind(
                            rc_ui_core::hub::ToastKind::Success,
                            loc("Support report copied", "Отчёт поддержки скопирован"),
                        );
                        cx.notify();
                    })),
                )
                .child(
                    action_pill(
                        "gpui_diag_save",
                        loc("Save TXT…", "Сохранить TXT…"),
                        pal.surface,
                        pal.text_primary,
                        pal,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let text = this.build_support_report_text(&snap_for_save);
                        if let Some(path) = rfd::FileDialog::new()
                            .set_file_name("nimbus-diagnostics.txt")
                            .add_filter("Text Report", &["txt"])
                            .save_file()
                        {
                            match std::fs::write(&path, text) {
                                Ok(()) => this.hub.push_toast_with_kind(
                                    rc_ui_core::hub::ToastKind::Save,
                                    loc("Report saved", "Отчёт диагностики сохранён"),
                                ),
                                Err(e) => this.hub.push_error_toast(format!("{}: {e}", loc("Save error", "Ошибка сохранения"))),
                            }
                        }
                        cx.notify();
                    })),
                )
                .child(
                    action_pill(
                        "gpui_diag_details",
                        if show_details {
                            loc("Hide technical details", "Скрыть тех. детали")
                        } else {
                            loc("Technical details", "Технические детали")
                        },
                        pal.surface,
                        pal.text_secondary,
                        pal,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.settings_show_diag_details = !this.settings_show_diag_details;
                        cx.notify();
                    })),
                ),
        );

    if show_details
        && let Some(report) = report
    {
        let m = app.perf.metrics();
        let st = app.perf.startup_timings();
        card = card
            .child(
                div()
                    .text_xs()
                    .text_color(pal.text_secondary)
                    .child(format!(
                        "FPS {:.0} (p50 {:.1} / p95 {:.1} / p99 {:.1} / max {:.1} ms) · Hitches >50:{} >100:{} · RAM {} MiB",
                        m.fps,
                        m.p50_frame_ms,
                        m.p95_frame_ms,
                        m.p99_frame_ms,
                        m.max_frame_ms,
                        m.hitch_50_count,
                        m.hitch_100_count,
                        m.ram_mib.map(|v| format!("{v:.0}")).unwrap_or_else(|| "-".into())
                    )),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(pal.text_secondary)
                    .child(format!(
                        "Startup DB:{}ms 1stFrame:{}ms · Audio buf {:.1}s (ur:{} lock:{}) · Tex {} ({}h/{}ev)",
                        st.storage_open_ms.map(|v| format!("{v:.0}")).unwrap_or_else(|| "-".into()),
                        st.first_frame_ms.map(|v| format!("{v:.0}")).unwrap_or_else(|| "-".into()),
                        m.audio_buffered_secs,
                        m.pcm_underruns,
                        m.pcm_lock_misses,
                        m.cached_textures,
                        m.texture_cache_hits,
                        m.texture_cache_evictions
                    )),
            )
            .child(
                div()
                    .flex()
                    .gap(px(8.0))
                    .child(
                        action_pill(
                            "gpui_diag_hud",
                            if app.hub.prefs.perf_hud_open {
                                loc("Hide Perf HUD (Ctrl+Shift+P)", "Скрыть Perf HUD (Ctrl+Shift+P)")
                            } else {
                                "Perf HUD (Ctrl+Shift+P)"
                            },
                            if app.hub.prefs.perf_hud_open {
                                pal.pill_active_bg
                            } else {
                                pal.surface
                            },
                            if app.hub.prefs.perf_hud_open {
                                pal.pill_active_fg
                            } else {
                                pal.text_primary
                            },
                            pal,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.hub.prefs.perf_hud_open = !this.hub.prefs.perf_hud_open;
                            this.hub.save_prefs();
                            cx.notify();
                        })),
                    )
                    .child(
                        action_pill(
                            "gpui_diag_reset",
                            loc("Reset peaks", "Сбросить пики"),
                            pal.surface,
                            pal.text_primary,
                            pal,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.perf.reset_frame_peaks();
                            this.hub.push_toast_with_kind(
                                rc_ui_core::hub::ToastKind::Info,
                                loc("Peaks reset", "Пики кадров сброшены"),
                            );
                            cx.notify();
                        })),
                    ),
            )
            .child(
                div()
                    .id("gpui_diag_preview")
                    .w_full()
                    .min_w_0()
                    .max_h(px(160.0))
                    .overflow_y_scroll()
                    .overflow_x_hidden()
                    .p(px(10.0))
                    .rounded(px(8.0))
                    .bg(pal.bg)
                    .border_1()
                    .border_color(pal.border)
                    .text_xs()
                    .text_color(pal.text_secondary)
                    .child(report),
            );
    }

    card.into_any_element()
}

fn open_url_background(url: String) {
    let _ = std::thread::Builder::new()
        .name("nimbus-open-url".into())
        .spawn(move || {
            #[cfg(target_os = "windows")]
            {
                use std::ffi::c_void;

                #[link(name = "ole32")]
                unsafe extern "system" {
                    fn CoInitializeEx(pvreserved: *mut c_void, dwcoinit: u32) -> i32;
                    fn CoUninitialize();
                }
                #[link(name = "shell32")]
                unsafe extern "system" {
                    fn ShellExecuteW(
                        hwnd: *mut c_void,
                        lpoperation: *const u16,
                        lpfile: *const u16,
                        lpparameters: *const u16,
                        lpdirectory: *const u16,
                        nshowcmd: i32,
                    ) -> isize;
                }

                let hr = unsafe { CoInitializeEx(std::ptr::null_mut(), 0x2 | 0x4) };
                let need_uninit = hr == 0 || hr == 1;
                let op: Vec<u16> = "open\0".encode_utf16().collect();
                let file: Vec<u16> = url.encode_utf16().chain(std::iter::once(0)).collect();
                unsafe {
                    ShellExecuteW(
                        std::ptr::null_mut(),
                        op.as_ptr(),
                        file.as_ptr(),
                        std::ptr::null(),
                        std::ptr::null(),
                        5,
                    );
                }
                if need_uninit {
                    unsafe { CoUninitialize() };
                }
            }
            #[cfg(target_os = "linux")]
            {
                let _ = std::process::Command::new("xdg-open").arg(&url).spawn();
            }
        });
}

fn open_local_overlay_url(port: u16) {
    open_url_background(format!("http://127.0.0.1:{}/", port.max(1024)));
}

fn open_allowed_link(url: &str) {
    if !matches!(
        url,
        "https://t.me/nimbusclient" | "https://github.com/NimbusMusic/nimbus"
    ) {
        return;
    }
    open_url_background(url.to_string());
}

/// Customization & live wallpaper editor + server/offline theme key export/import.
fn render_customization_section(
    app: &mut NimbusGpuiApp,
    pal: &GpuiPalette,
    anim_on: bool,
    cx: &mut Context<NimbusGpuiApp>,
) -> AnyElement {
    use rc_ui_core::theme::{BackdropPreset, FontPreset, WallpaperKind};

    let act_bg = pal.pill_active_bg;
    let act_fg = pal.pill_active_fg;
    let custom_on = app.theme.studio.use_custom_colors;
    let wp_kind = app.theme.studio.wallpaper.kind;
    let wp_preset = app.theme.studio.wallpaper.shader_preset;
    let cur_scrim = app.theme.studio.wallpaper.scrim_opacity;
    let cur_opacity = app.theme.studio.panel_opacity;
    let cur_round = app.theme.studio.card_rounding;
    let cur_font = app.theme.studio.font_preset;
    let cur_accent = app.theme.studio.accent_color;
    let dyn_acc = app.theme.studio.dynamic_album_accent;
    let pause_unfoc = app.theme.studio.wallpaper.pause_unfocused;
    let wp_err = app.wallpaper_player.last_error().map(str::to_string);
    let busy = app.theme_busy.load(std::sync::atomic::Ordering::Acquire);
    let last_key = app.theme_last_exported_key.clone();

    let mut card = studio_group_card(
        loc("Customization & Live Wallpapers", "Кастомизация и живые обои"),
        Some(loc(
            "Colors, MP4/image backgrounds, glass tuning, and shareable THM keys",
            "Цвета, фон MP4/картинка, стекло и обмен по ключу THM-...",
        )),
        pal,
    );

    // 1. Enable custom theme mode toggle
    card = card.child(setting_row(
        loc("Custom theme", "Своя тема"),
        Some(loc(
            "Overrides default Dark/Light colors and wallpaper",
            "Переопределяет стандартные цвета Dark/Light и фон",
        )),
        toggle_switch("set_custom_theme_on", "set_custom_theme_on", custom_on, pal, anim_on, cx)
            .on_click(cx.listener(|this, _, _, cx| {
                let next = !this.theme.studio.use_custom_colors;
                this.theme.studio.use_custom_colors = next;
                if next {
                    this.theme.mode = UiMode::CustomGlassStudio;
                    this.theme.studio.is_light_base =
                        this.theme.classic_variant == ClassicVariant::Light;
                }
                this.save_theme();
                cx.notify();
            }))
            .into_any_element(),
        pal,
        false,
    ));

    // 2. Accent color swatches + dynamic album accent
    let swatches: &[(u8, u8, u8, &str)] = &[
        (245, 245, 245, "White"),
        (78, 152, 255, "Blue"),
        (52, 211, 153, "Emerald"),
        (255, 102, 74, "Coral"),
        (167, 139, 250, "Violet"),
        (251, 191, 36, "Amber"),
        (244, 114, 182, "Rose"),
        (34, 211, 238, "Cyan"),
    ];
    let mut swatch_row = div().flex().flex_wrap().items_center().gap(px(6.0));
    for (idx, &(r, g, b, _name)) in swatches.iter().enumerate() {
        let sel = custom_on
            && cur_accent[0] == r
            && cur_accent[1] == g
            && cur_accent[2] == b;
        swatch_row = swatch_row.child(
            div()
                .id(("cust_acc", idx))
                .w(px(22.0))
                .h(px(22.0))
                .rounded(px(999.0))
                .bg(rgba_u8(r, g, b, 255))
                .border_2()
                .border_color(if sel { pal.text_primary } else { pal.border })
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.theme.mode = UiMode::CustomGlassStudio;
                    this.theme.studio.use_custom_colors = true;
                    this.theme.studio.is_light_base =
                        this.theme.classic_variant == ClassicVariant::Light;
                    this.theme.studio.accent_color = [r, g, b, 255];
                    this.save_theme();
                    cx.notify();
                })),
        );
    }
    card = card.child(setting_row(
        loc("Accent color", "Акцентный цвет"),
        None::<&str>,
        swatch_row.into_any_element(),
        pal,
        true,
    ));

    card = card.child(setting_row(
        loc("Mix with cover color", "Смешивать с цветом обложки"),
        Some(loc("Blends accent smoothly with the active track cover", "Плавно подмешивает цвет обложки к вашему акценту")),
        toggle_switch("set_cust_dyn_acc", "set_cust_dyn_acc", dyn_acc, pal, anim_on, cx)
            .on_click(cx.listener(|this, _, _, cx| {
                this.theme.studio.dynamic_album_accent = !this.theme.studio.dynamic_album_accent;
                this.save_theme();
                cx.notify();
            }))
            .into_any_element(),
        pal,
        true,
    ));

    // 3. Background source: Default / Shader / File (MP4 or image)
    let mut wp_src_row = div().flex().flex_wrap().items_center().gap(px(6.0));
    for (idx, (lbl, active)) in [
        (loc("Default", "Обычный"), wp_kind == WallpaperKind::Default),
        (loc("Shader", "Шейдер"), wp_kind == WallpaperKind::ShaderPreset),
        (loc("File (MP4 / Image)", "Файл (MP4 / Фото)"), matches!(wp_kind, WallpaperKind::Image | WallpaperKind::VideoMp4)),
    ]
    .into_iter()
    .enumerate()
    {
        wp_src_row = wp_src_row.child(
            action_pill(
                ("cust_wp_src", idx),
                lbl,
                if active { act_bg } else { pal.surface },
                if active { act_fg } else { pal.text_primary },
                pal,
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                match idx {
                    0 => {
                        this.theme.studio.wallpaper.kind = WallpaperKind::Default;
                        this.wallpaper_player.clear();
                        this.save_theme();
                    }
                    1 => {
                        this.theme.mode = UiMode::CustomGlassStudio;
                        this.theme.studio.use_custom_colors = true;
                        this.theme.studio.is_light_base =
                            this.theme.classic_variant == ClassicVariant::Light;
                        this.theme.studio.wallpaper.kind = WallpaperKind::ShaderPreset;
                        this.save_theme();
                    }
                    _ => {
                        this.pick_local_wallpaper();
                    }
                }
                cx.notify();
            })),
        );
    }
    let wp_desc = match wp_kind {
        WallpaperKind::VideoMp4 => Some(loc(
            "MP4 live wallpaper cached locally (auto-pauses in tray & games)",
            "Живые MP4-обои сохранены локально (автопауза в трее и играх)",
        )),
        WallpaperKind::Image => Some(loc(
            "Image/GIF wallpaper cached locally",
            "Картинка/GIF сохранены локально",
        )),
        _ => None,
    };
    card = card.child(setting_row(
        loc("Background source", "Источник фона"),
        wp_desc,
        wp_src_row.into_any_element(),
        pal,
        true,
    ));

    if wp_kind == WallpaperKind::ShaderPreset {
        let mut preset_row = div().flex().flex_wrap().items_center().gap(px(6.0));
        for (idx, &p) in BackdropPreset::ALL.iter().enumerate() {
            let sel = wp_preset == p;
            preset_row = preset_row.child(
                action_pill(
                    ("cust_shader_p", idx),
                    p.title(),
                    if sel { act_bg } else { pal.surface },
                    if sel { act_fg } else { pal.text_primary },
                    pal,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.theme.studio.wallpaper.shader_preset = p;
                    this.theme.studio.wallpaper.kind = WallpaperKind::ShaderPreset;
                    this.theme.studio.use_custom_colors = true;
                    this.save_theme();
                    cx.notify();
                })),
            );
        }
        card = card.child(setting_row(
            loc("Shader preset", "Пресет фона"),
            None::<&str>,
            preset_row.into_any_element(),
            pal,
            true,
        ));
    }

    if let Some(err) = wp_err {
        card = card.child(
            div()
                .px(px(12.0))
                .py(px(6.0))
                .text_xs()
                .text_color(pal.err_red)
                .child(err),
        );
    }

    if matches!(wp_kind, WallpaperKind::Image | WallpaperKind::VideoMp4) {
        let mut scrim_row = div().flex().flex_wrap().gap(px(6.0));
        for (idx, (val, lbl)) in [(0.0, "0%"), (0.25, "25%"), (0.45, "45%"), (0.65, "65%"), (0.80, "80%")]
            .into_iter()
            .enumerate()
        {
            let sel = (cur_scrim - val).abs() < 0.08;
            scrim_row = scrim_row.child(
                action_pill(
                    ("cust_scrim", idx),
                    lbl,
                    if sel { act_bg } else { pal.surface },
                    if sel { act_fg } else { pal.text_primary },
                    pal,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.theme.studio.wallpaper.scrim_opacity = val;
                    this.save_theme();
                    cx.notify();
                })),
            );
        }
        card = card.child(setting_row(
            loc("Readability dim", "Затемнение обоев"),
            Some(loc("Keeps lyrics and track titles readable", "Чтобы текст оставался читаемым на ярких обоях")),
            scrim_row.into_any_element(),
            pal,
            true,
        ));
    }

    if wp_kind == WallpaperKind::VideoMp4 || wp_kind == WallpaperKind::ShaderPreset {
        card = card.child(setting_row(
            loc("Pause live wallpaper unfocused", "Пауза фона без фокуса"),
            Some(loc("Saves GPU/battery when Nimbus is in the background", "Экономит GPU и батарею, когда окно не активно")),
            toggle_switch("set_wp_pause_unfoc", "set_wp_pause_unfoc", pause_unfoc, pal, anim_on, cx)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.theme.studio.wallpaper.pause_unfocused =
                        !this.theme.studio.wallpaper.pause_unfocused;
                    this.save_theme();
                    cx.notify();
                }))
                .into_any_element(),
            pal,
            true,
        ));
    }

    // 4. Glass opacity, rounding, font
    let mut op_row = div().flex().flex_wrap().gap(px(6.0));
    for (idx, (val, lbl)) in [(0.42, "40%"), (0.60, "60%"), (0.75, "75%"), (0.92, "90%")]
        .into_iter()
        .enumerate()
    {
        let sel = (cur_opacity - val).abs() < 0.08;
        op_row = op_row.child(
            action_pill(
                ("cust_op", idx),
                lbl,
                if sel { act_bg } else { pal.surface },
                if sel { act_fg } else { pal.text_primary },
                pal,
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                this.theme.studio.use_custom_colors = true;
                this.theme.studio.panel_opacity = val;
                this.save_theme();
                cx.notify();
            })),
        );
    }
    card = card.child(setting_row(
        loc("Panel opacity", "Плотность стекла"),
        None::<&str>,
        op_row.into_any_element(),
        pal,
        true,
    ));

    let mut rad_row = div().flex().flex_wrap().gap(px(6.0));
    for (idx, (val, lbl)) in [(6.0, "6 px"), (12.0, "12 px"), (18.0, "18 px"), (24.0, "24 px")]
        .into_iter()
        .enumerate()
    {
        let sel = (cur_round - val).abs() < 2.0;
        rad_row = rad_row.child(
            action_pill(
                ("cust_rad", idx),
                lbl,
                if sel { act_bg } else { pal.surface },
                if sel { act_fg } else { pal.text_primary },
                pal,
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                this.theme.studio.card_rounding = val;
                this.theme.studio.button_rounding = (val - 2.0).max(4.0);
                this.save_theme();
                cx.notify();
            })),
        );
    }
    card = card.child(setting_row(
        loc("Corner radius", "Скругление карточек"),
        None::<&str>,
        rad_row.into_any_element(),
        pal,
        true,
    ));

    let mut font_row = div().flex().flex_wrap().gap(px(6.0));
    for (idx, fp) in [
        FontPreset::GolosText,
        FontPreset::Inter,
        FontPreset::Manrope,
        FontPreset::Onest,
        FontPreset::SegoeUi,
        FontPreset::Consolas,
    ]
    .into_iter()
    .enumerate()
    {
        let sel = cur_font == fp;
        font_row = font_row.child(
            action_pill(
                ("cust_font", idx),
                fp.title(),
                if sel { act_bg } else { pal.surface },
                if sel { act_fg } else { pal.text_primary },
                pal,
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                this.theme.studio.use_custom_colors = true;
                this.theme.studio.font_preset = fp;
                this.save_theme();
                cx.notify();
            })),
        );
    }
    card = card.child(setting_row(
        loc("Font", "Шрифт"),
        None::<&str>,
        font_row.into_any_element(),
        pal,
        true,
    ));

    // 5. Export / Import via THM-... server key or offline NMBT1:... code
    let input_active = app.active_field == ActiveTextField::ThemeKeyInput;
    let display_text = text_box_display(
        "cust_theme_key_box",
        &app.theme_key_input,
        loc("Paste THM-... or NMBT1:...", "Вставьте THM-... или NMBT1:..."),
        input_active,
        false,
        pal,
    )
    .flex_1()
    .min_w(px(190.0))
    .on_click(cx.listener(|this, _, _, cx| {
        this.focus_text_field(ActiveTextField::ThemeKeyInput);
        cx.notify();
    }));
    let import_row = div()
        .w_full()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(8.0))
        .child(display_text)
        .child(
            action_pill(
                "cust_theme_import_btn",
                if busy { loc("Loading…", "Загрузка…") } else { loc("Import", "Применить") },
                act_bg,
                act_fg,
                pal,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                let raw = this.theme_key_input.clone();
                this.import_theme_from_input(&raw);
                cx.notify();
            })),
        );

    let export_row = div()
        .w_full()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(6.0))
        .child(
            action_pill(
                "cust_theme_pub_srv",
                loc("Save to server (THM key)", "Сохранить на сервер (THM-ключ)"),
                pal.accent_soft,
                pal.text_primary,
                pal,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.publish_theme_to_server();
                cx.notify();
            })),
        )
        .child(
            action_pill(
                "cust_theme_exp_off",
                loc("Copy NMBT1 code", "Офлайн-код NMBT1"),
                pal.surface,
                pal.text_primary,
                pal,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.export_theme_offline_code(cx);
                cx.notify();
            })),
        )
        .child(
            action_pill(
                "cust_theme_reset",
                loc("Reset", "Сбросить"),
                pal.surface,
                pal.text_secondary,
                pal,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.reset_custom_theme();
                cx.notify();
            })),
        );

    let mut share_col = div().w_full().flex().flex_col().gap(px(8.0)).child(import_row).child(export_row);
    if let Some(k) = last_key {
        let preview = if k.len() > 48 {
            format!("{}…", &k[..48])
        } else {
            k.clone()
        };
        let k_copy = k.clone();
        let share_key = rc_ui_core::theme::normalize_theme_key(&k);
        share_col = share_col.child(
            div()
                .w_full()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(6.0))
                .child(
                    div()
                        .id("cust_last_key_pill")
                        .px(px(10.0))
                        .py(px(5.0))
                        .rounded(px(8.0))
                        .bg(pal.surface)
                        .border_1()
                        .border_color(pal.border)
                        .text_xs()
                        .text_color(pal.text_secondary)
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(k_copy.clone()));
                            this.hub
                                .push_toast(loc("Copied to clipboard", "Скопировано в буфер обмена"));
                            cx.notify();
                        }))
                        .child(format!(
                            "{} {preview}",
                            loc("Last key (click to copy):", "Последний ключ (клик — копировать):")
                        )),
                )
                .children(share_key.map(|code| {
                    action_pill(
                        "cust_last_key_share",
                        loc("Share link", "Поделиться ссылкой"),
                        pal.accent_soft,
                        pal.text_primary,
                        pal,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.copy_theme_share_link(&code, cx);
                        cx.notify();
                    }))
                })),
        );
    }

    card = card.child(setting_row(
        loc("Share & Import", "Экспорт и импорт"),
        Some(loc(
            "Themes download from server once and are cached locally",
            "Темы и MP4-обои скачиваются с сервера и кэшируются локально",
        )),
        share_col.into_any_element(),
        pal,
        true,
    ));

    // 6. My Themes — local saved presets & imported THM-... keys (1-click switch + Share link)
    let saved_presets = app.theme.saved_presets.clone();
    let active_name = app.theme.studio.preset_name.clone();
    let active_key = app.theme.studio.shared_key.clone();
    let mut my_themes_col = div().w_full().flex().flex_col().gap(px(8.0));
    let mut cards_wrap = div().w_full().flex().flex_wrap().gap(px(8.0));
    for (idx, preset) in saved_presets.into_iter().enumerate() {
        let is_builtin = matches!(
            preset.preset_name.as_str(),
            "Dark" | "Light" | "New Dark" | "New Light"
        );
        let display_name = match preset.preset_name.as_str() {
            "New Dark" | "Dark" => loc("Dark", "Тёмная").to_string(),
            "New Light" | "Light" => loc("Light", "Светлая").to_string(),
            other => other.to_string(),
        };
        let norm_name = match preset.preset_name.as_str() {
            "New Dark" => "Dark",
            "New Light" => "Light",
            other => other,
        };
        let is_active = if let Some(ref pk) = preset.shared_key {
            active_key.as_ref() == Some(pk)
        } else {
            let cur_norm = match active_name.as_str() {
                "New Dark" => "Dark",
                "New Light" => "Light",
                other => other,
            };
            cur_norm == norm_name && active_key.is_none()
        };
        let sw = preset.accent_color;
        let bg_sw = preset.bg_tint;
        let p_key = preset.shared_key.clone();
        let p_apply = preset.clone();
        cards_wrap = cards_wrap.child(
            div()
                .id(("my_theme_card", idx))
                .min_h(px(32.0))
                .px(px(11.0))
                .py(px(5.0))
                .rounded(px(999.0))
                .bg(if is_active { pal.accent_soft } else { pal.surface })
                .border_1()
                .border_color(if is_active { pal.accent } else { pal.border })
                .flex()
                .items_center()
                .gap(px(8.0))
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.apply_saved_theme(p_apply.clone());
                    window.set_background_appearance(backdrop_appearance(
                        &this.theme,
                        this.hub.prefs.transparent_window,
                        this.safe_mode,
                    ));
                    cx.notify();
                }))
                .child(
                    div()
                        .w(px(12.0))
                        .h(px(12.0))
                        .flex_shrink_0()
                        .rounded(px(999.0))
                        .bg(rgba_u8(bg_sw[0], bg_sw[1], bg_sw[2], 255))
                        .border_1()
                        .border_color(rgba_u8(sw[0], sw[1], sw[2], 210)),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .justify_center()
                        .child(
                            div()
                                .text_xs()
                                .font_weight(if is_active { FontWeight::SEMIBOLD } else { FontWeight::MEDIUM })
                                .text_color(pal.text_primary)
                                .child(display_name),
                        )
                        .children(p_key.clone().map(|k| {
                            div()
                                .text_size(px(9.5))
                                .text_color(pal.text_muted)
                                .child(k)
                        })),
                )
                .children(p_key.map(|code| {
                    div()
                        .id(("my_theme_share", idx))
                        .px(px(7.0))
                        .py(px(3.0))
                        .rounded(px(999.0))
                        .bg(pal.glass_elevated)
                        .border_1()
                        .border_color(pal.border)
                        .text_size(px(10.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(pal.text_primary)
                        .cursor_pointer()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.copy_theme_share_link(&code, cx);
                            cx.notify();
                        }))
                        .child(loc("Share", "Поделиться"))
                }))
                .children((!is_builtin).then(|| {
                    div()
                        .id(("my_theme_del", idx))
                        .w(px(18.0))
                        .h(px(18.0))
                        .flex_shrink_0()
                        .rounded(px(999.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_color(pal.text_muted)
                        .cursor_pointer()
                        .hover(|s| s.bg(pal.surface_hover).text_color(pal.err_red))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.delete_saved_theme(idx);
                            cx.notify();
                        }))
                        .child(
                            crate::assets::icon_svg("icons/close.svg")
                                .size(px(10.0))
                                .text_color(pal.text_muted),
                        )
                })),
        );
    }
    my_themes_col = my_themes_col.child(cards_wrap).child(
        div().flex().gap(px(6.0)).child(
            action_pill(
                "my_themes_save_cur",
                loc("Save current to My Themes", "Сохранить текущую в «Мои темы»"),
                pal.surface,
                pal.text_primary,
                pal,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                let mut cur = this.theme.studio.clone();
                cur.use_custom_colors = true;
                this.save_preset_to_my_themes(cur);
                this.hub.push_toast_with_kind(
                    rc_ui_core::hub::ToastKind::Success,
                    loc("Saved to My Themes", "Сохранено в «Мои темы»"),
                );
                cx.notify();
            })),
        ),
    );

    card = card.child(setting_row(
        loc("My Themes", "Мои темы"),
        Some(loc(
            "One-click switch between saved presets and imported THM keys",
            "Переключение в один клик между сохранёнными и импортированными темами",
        )),
        my_themes_col.into_any_element(),
        pal,
        true,
    ));

    card.into_any_element()
}
