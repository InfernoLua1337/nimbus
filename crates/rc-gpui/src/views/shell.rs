use crate::app::NimbusGpuiApp;
use crate::assets::icon_svg;
use crate::text_input::ActiveTextField;
use crate::theme::{GpuiPalette, rgba_u8};
use crate::views::{
    artwork_box, artwork_crossfade_box, format_time_secs, glass_capsule, hover_key_str,
    hover_progress, lerp_rgba, icon_btn_smooth, set_hover_state, sliding_pill_bar,
};
use gpui::{
    AnyElement, Bounds, ContentMask, Context, Corners, FontWeight, MouseButton, MouseDownEvent,
    MouseMoveEvent, SharedString, div, linear_color_stop, linear_gradient, point,
    prelude::*, px, quad,
};
use parking_lot::Mutex;
use rc_audio::{PlaybackSnapshot, RepeatMode};
use rc_ui_core::i18n::loc;
use rc_ui_core::prefs::{GameMode, NavPage, NowPlayingSide};
use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Arc, OnceLock};
use std::time::Instant;

struct AmbientCanvasState {
    hovered: bool,
    hover_alpha: f32,
    sheen_x: f32,
    sheen_y: f32,
    target_sheen_x: f32,
    target_sheen_y: f32,
    ken_phase: f32,
    breath_env: f32,
}

impl Default for AmbientCanvasState {
    fn default() -> Self {
        Self {
            hovered: false,
            hover_alpha: 0.0,
            sheen_x: 0.0,
            sheen_y: 0.0,
            target_sheen_x: 0.0,
            target_sheen_y: 0.0,
            ken_phase: 0.0,
            breath_env: 0.0,
        }
    }
}

/// Paints exact top-left and top-right rounded-corner spandrel masks (quarter-circle arc of `r`).
fn paint_top_corner_spandrels(
    window: &mut gpui::Window,
    bounds: Bounds<gpui::Pixels>,
    r: f32,
    fill_color: gpui::Rgba,
) {
    let r = r.max(1.0);
    let ox = f32::from(bounds.origin.x);
    let oy = f32::from(bounds.origin.y);
    let right = ox + f32::from(bounds.size.width);
    let segs = 14usize;

    // Top-left spandrel
    let mut tl = gpui::PathBuilder::fill();
    tl.move_to(point(px(ox - 0.5), px(oy - 0.5)));
    tl.line_to(point(px(ox + r), px(oy - 0.5)));
    for i in 0..=segs {
        let a = std::f32::consts::FRAC_PI_2 * (1.0 - i as f32 / segs as f32);
        let cx = ox + r - a.sin() * r;
        let cy = oy + r - a.cos() * r;
        tl.line_to(point(px(cx), px(cy)));
    }
    tl.close();
    if let Ok(path) = tl.build() {
        window.paint_path(path, fill_color);
    }

    // Top-right spandrel
    let mut tr = gpui::PathBuilder::fill();
    tr.move_to(point(px(right + 0.5), px(oy - 0.5)));
    tr.line_to(point(px(right - r), px(oy - 0.5)));
    for i in 0..=segs {
        let a = std::f32::consts::FRAC_PI_2 * (1.0 - i as f32 / segs as f32);
        let cx = right - r + a.sin() * r;
        let cy = oy + r - a.cos() * r;
        tr.line_to(point(px(cx), px(cy)));
    }
    tr.close();
    if let Ok(path) = tr.build() {
        window.paint_path(path, fill_color);
    }
}

fn ambient_store() -> &'static Mutex<AmbientCanvasState> {
    static STORE: OnceLock<Mutex<AmbientCanvasState>> = OnceLock::new();
    STORE.get_or_init(|| Mutex::new(AmbientCanvasState::default()))
}

fn is_game_mode_paused(mode: GameMode) -> bool {
    match mode {
        GameMode::AlwaysOn => true,
        GameMode::Off => false,
        GameMode::AutoFullscreen => crate::views::settings::is_game_mode_active(),
    }
}

fn karaoke_ambient_store() -> &'static Mutex<AmbientCanvasState> {
    static STORE: OnceLock<Mutex<AmbientCanvasState>> = OnceLock::new();
    STORE.get_or_init(|| Mutex::new(AmbientCanvasState::default()))
}

/// Immediately clears the ambient canvas hover/UV state (called on minimize, focus loss, Game Mode, or Lite mode).
pub fn pause_ambient_canvas() {
    let mut st = ambient_store().lock();
    st.hovered = false;
    st.target_sheen_x = 0.0;
    st.target_sheen_y = 0.0;
    let mut kst = karaoke_ambient_store().lock();
    kst.hovered = false;
    kst.target_sheen_x = 0.0;
    kst.target_sheen_y = 0.0;
    crate::shader_bridge::set_nimbus_cover_uv_state(Default::default());
}

/// Shared silky Ambient Canvas cover renderer for fullscreen Karaoke mode.
/// Uses its own isolated hover/parallax store and calm low-amplitude breathing so it never
/// fights the Now Playing sidebar or jitters on large cover sizes.
pub fn render_karaoke_ambient_cover(
    app: &NimbusGpuiApp,
    snap: &PlaybackSnapshot,
    size_px: f32,
    radius_px: f32,
    pal: &GpuiPalette,
    cx: &mut Context<NimbusGpuiApp>,
) -> AnyElement {
    let anim_on = app.hub.prefs.animations_enabled && !app.hub.prefs.performance_profile.is_lite();
    let is_lite = app.hub.prefs.performance_profile.is_lite();
    let game_paused = is_game_mode_paused(app.hub.prefs.game_mode);
    let ambient_on = app.hub.prefs.ambient_canvas;
    let ambient_animate = ambient_on && anim_on && !is_lite && !game_paused && app.was_active;
    let ambient_playing = ambient_animate && snap.state.is_active();

    let (sheen_x, sheen_y, hover_alpha, ken_phase, breath_env) = {
        let mut st = karaoke_ambient_store().lock();
        let dt = app.frame_dt_s.clamp(0.0, 0.04);
        if ambient_animate {
            let s_k = 1.0 - (-dt / 0.24).exp();
            st.sheen_x += (st.target_sheen_x - st.sheen_x) * s_k;
            st.sheen_y += (st.target_sheen_y - st.sheen_y) * s_k;
            let h_target = if st.hovered { 1.0 } else { 0.0 };
            let h_k = 1.0 - (-dt / 0.26).exp();
            st.hover_alpha += (h_target - st.hover_alpha) * h_k;
            st.ken_phase = app.ambient_anim_time_s;
            let tgt_env = if ambient_playing { 1.0 } else { 0.0 };
            let b_k = 1.0 - (-dt / 0.72).exp();
            st.breath_env += (tgt_env - st.breath_env) * b_k;
        } else {
            st.breath_env = 0.0;
            st.sheen_x = 0.0;
            st.sheen_y = 0.0;
            st.hover_alpha = 0.0;
        }
        (st.sheen_x, st.sheen_y, st.hover_alpha, st.ken_phase, st.breath_env)
    };

    let fade_t = app.cover_fade_t.clamp(0.0, 1.0);
    let eased_fade = fade_t * fade_t * (3.0 - 2.0 * fade_t);
    let prev_src = app.cover_prev_image.clone();
    let cur_src = app.cover_cur_image.clone();
    let has_cover = cur_src.is_some() || (eased_fade < 0.995 && prev_src.is_some());

    if !ambient_on || !has_cover {
        return artwork_crossfade_box(
            app.cover_prev_image.clone(),
            app.cover_cur_image.clone(),
            app.cover_fade_t,
            size_px,
            radius_px,
            pal,
        )
        .into_any_element();
    }

    // Gentle, fluid breathing (avoids abrupt sub-pixel shake on a large 300-360px hero square)
    let bass_breath = if ambient_animate {
        app.cover_bass.clamp(0.0, 1.0) * breath_env
    } else {
        0.0
    };
    let mid_breath = if ambient_animate {
        app.lava_mid.clamp(0.0, 1.0) * breath_env
    } else {
        0.0
    };
    let (uv_scale, uv_off_u, uv_off_v) = if ambient_animate {
        let base_scale = 1.045 + breath_env * 0.010;
        let breathe_amp = 0.005 + breath_env * 0.004;
        let scale = (base_scale
            + (ken_phase * 0.56).sin() * breathe_amp
            + bass_breath * 0.015
            + mid_breath * 0.004)
            .clamp(1.035, 1.095);
        let drift_amp = 0.004 + breath_env * 0.003;
        let drift_u = (ken_phase * 0.36).sin() * drift_amp;
        let drift_v = (ken_phase * 0.30 + 0.8).cos() * drift_amp;
        let parallax_amp = 0.010;
        let max_shift = (0.5 - 0.5 / scale - 0.004).max(0.0);
        let off_u = (drift_u - sheen_x * parallax_amp).clamp(-max_shift, max_shift);
        let off_v = (drift_v - sheen_y * parallax_amp).clamp(-max_shift, max_shift);
        (scale, off_u, off_v)
    } else {
        (1.0, 0.0, 0.0)
    };
    let corners = Corners::all(px(radius_px));
    let sheen_alpha = (hover_alpha * 14.0).clamp(0.0, 16.0) as u8;
    let sheen_angle = 132.0 + sheen_x * 16.0 + sheen_y * 10.0;
    let sheen_stop = (0.52 + sheen_x * 0.08 - sheen_y * 0.05).clamp(0.38, 0.70);
    let art_bounds = Rc::new(Cell::new((0.0_f32, 0.0_f32, size_px, size_px)));
    let ab_probe = Rc::clone(&art_bounds);
    let ab_move = Rc::clone(&art_bounds);

    let prev_for_paint = prev_src.clone();
    let cur_for_paint = cur_src.clone();
    let mut wrapper = div()
        .id("karaoke_ambient_cover")
        .relative()
        .w(px(size_px))
        .h(px(size_px))
        .flex_shrink_0()
        .rounded(px(radius_px))
        .overflow_hidden()
        .on_hover(cx.listener(|_, hovered: &bool, _, cx| {
            let mut st = karaoke_ambient_store().lock();
            st.hovered = *hovered;
            if !*hovered {
                st.target_sheen_x = 0.0;
                st.target_sheen_y = 0.0;
            }
            cx.notify();
        }))
        .on_mouse_move(cx.listener(move |_, ev: &MouseMoveEvent, _, cx| {
            let (ox, oy, w, h) = ab_move.get();
            if w > 8.0 && h > 8.0 {
                let nx = (((f32::from(ev.position.x) - ox) / w) * 2.0 - 1.0).clamp(-1.0, 1.0);
                let ny = (((f32::from(ev.position.y) - oy) / h) * 2.0 - 1.0).clamp(-1.0, 1.0);
                let mut st = karaoke_ambient_store().lock();
                if !st.hovered
                    || (nx - st.target_sheen_x).abs() > 0.02
                    || (ny - st.target_sheen_y).abs() > 0.02
                {
                    st.hovered = true;
                    st.target_sheen_x = nx;
                    st.target_sheen_y = ny;
                    cx.notify();
                }
            }
        }))
        .child(
            div().absolute().inset_0().child(
                gpui::canvas(
                    move |_, _, _| (),
                    move |bounds, (), window, cx| {
                        let ox = f32::from(bounds.origin.x);
                        let oy = f32::from(bounds.origin.y);
                        let bw = f32::from(bounds.size.width).max(1.0);
                        let bh = f32::from(bounds.size.height).max(1.0);
                        ab_probe.set((ox, oy, bw, bh));
                        let sf = window.scale_factor();
                        crate::shader_bridge::set_nimbus_cover_uv_state(
                            crate::shader_bridge::NimbusCoverUvState {
                                enabled: ambient_animate,
                                rect_px: [ox * sf, oy * sf, bw * sf, bh * sf],
                                scale: uv_scale,
                                offset_uv: [uv_off_u, uv_off_v],
                                clip_rect_px: [ox * sf, oy * sf, bw * sf, bh * sf],
                                clip_radius_px: radius_px * sf,
                            },
                        );
                        let old_render = if eased_fade < 0.995 {
                            prev_for_paint
                                .as_ref()
                                .and_then(|img| Arc::clone(img).use_render_image(window, cx))
                        } else {
                            None
                        };
                        let new_render = if eased_fade >= 0.995 {
                            cur_for_paint
                                .as_ref()
                                .and_then(|img| Arc::clone(img).use_render_image(window, cx))
                        } else {
                            None
                        };
                        window.with_content_mask(Some(ContentMask { bounds }), |window| {
                            if let Some(old_img) = old_render {
                                let _ = window.paint_image(
                                    bounds,
                                    bounds,
                                    corners,
                                    old_img,
                                    0,
                                    false,
                                );
                            }
                            if let Some(new_img) = new_render {
                                let _ = window.paint_image(
                                    bounds,
                                    bounds,
                                    corners,
                                    new_img,
                                    0,
                                    false,
                                );
                            }
                        });
                    },
                )
                .size_full(),
            ),
        );
    if eased_fade < 0.995
        && let Some(ref new_img) = cur_src
    {
        let new_for_fade = Arc::clone(new_img);
        wrapper = wrapper.child(
            div().absolute().inset_0().opacity(eased_fade).child(
                gpui::canvas(
                    move |_, _, _| (),
                    move |bounds, (), window, cx| {
                        if let Some(render_img) =
                            Arc::clone(&new_for_fade).use_render_image(window, cx)
                        {
                            let _ = window.paint_image(
                                bounds,
                                bounds,
                                corners,
                                render_img,
                                0,
                                false,
                            );
                        }
                    },
                )
                .size_full(),
            ),
        );
    }
    if sheen_alpha > 0 {
        wrapper = wrapper.child(
            div().absolute().inset_0().child(
                gpui::canvas(
                    move |_, _, _| (),
                    move |bounds, (), window, _| {
                        window.paint_quad(quad(
                            bounds,
                            corners,
                            linear_gradient(
                                sheen_angle,
                                linear_color_stop(rgba_u8(255, 255, 255, sheen_alpha), 0.0),
                                linear_color_stop(rgba_u8(255, 255, 255, 0), sheen_stop),
                            ),
                            0.0,
                            rgba_u8(0, 0, 0, 0),
                            Default::default(),
                        ));
                    },
                )
                .size_full(),
            ),
        );
    }
    wrapper
        .child(
            div()
                .absolute()
                .inset_0()
                .rounded(px(radius_px))
                .border_1()
                .border_color(rgba_u8(255, 255, 255, if pal.is_light { 72 } else { 36 })),
        )
        .into_any_element()
}

fn mix_rgb_u8(a: [u8; 3], b: [u8; 3], t: f32) -> [u8; 3] {
    let t = t.clamp(0.0, 1.0);
    [
        (a[0] as f32 + (b[0] as f32 - a[0] as f32) * t).round().clamp(0.0, 255.0) as u8,
        (a[1] as f32 + (b[1] as f32 - a[1] as f32) * t).round().clamp(0.0, 255.0) as u8,
        (a[2] as f32 + (b[2] as f32 - a[2] as f32) * t).round().clamp(0.0, 255.0) as u8,
    ]
}

fn rgba_to_rgb_u8(c: gpui::Rgba) -> [u8; 3] {
    [
        (c.r * 255.0).round().clamp(0.0, 255.0) as u8,
        (c.g * 255.0).round().clamp(0.0, 255.0) as u8,
        (c.b * 255.0).round().clamp(0.0, 255.0) as u8,
    ]
}

/// Same seamless multi-stop vertical fade, plus exact quarter-circle top-corner clipping against
/// `clip_bounds` (`panel_inner_bounds`) so scrolled gradient strips never poke out of rounded corners.
fn multi_stop_vertical_fade_rounded(
    rgb: [u8; 3],
    start_y: f32,
    end_y: f32,
    stops: &[(f32, f32)],
    clip_bounds: Rc<Cell<(f32, f32, f32, f32)>>,
    top_radius: f32,
) -> AnyElement {
    let total_h = (end_y - start_y).max(1.0);
    let owned_stops: Vec<(f32, f32)> = stops.to_vec();
    div()
        .absolute()
        .left_0()
        .right_0()
        .top(px(start_y.round()))
        .h(px(total_h.round()))
        .child(
            gpui::canvas(
                move |_, _, _| (),
                move |bounds, (), window, _| {
                    if owned_stops.len() < 2 {
                        return;
                    }
                    let ox = f32::from(bounds.origin.x);
                    let oy = f32::from(bounds.origin.y);
                    let bw = f32::from(bounds.size.width).max(1.0);
                    let bh = f32::from(bounds.size.height).max(1.0);

                    let (_, py, _, ph) = clip_bounds.get();
                    let has_clip = ph >= 40.0;
                    let clip_top = if has_clip { py } else { oy };
                    let clip_bot = if has_clip { py + ph } else { oy + bh };
                    let r = top_radius.max(0.0);

                    let sample_alpha = |f: f32| -> f32 {
                        let f = f.clamp(0.0, 1.0);
                        for i in 0..(owned_stops.len() - 1) {
                            let (f0, a0) = owned_stops[i];
                            let (f1, a1) = owned_stops[i + 1];
                            if f <= f1 || i + 2 == owned_stops.len() {
                                let span = (f1 - f0).max(1e-5);
                                let t = ((f - f0) / span).clamp(0.0, 1.0);
                                return a0 + (a1 - a0) * t;
                            }
                        }
                        owned_stops.last().map(|s| s.1).unwrap_or(0.0)
                    };

                    for i in 0..(owned_stops.len() - 1) {
                        let (f0, a0) = owned_stops[i];
                        let (f1, a1) = owned_stops[i + 1];
                        let sy0 = oy + f0 * bh;
                        let sy1 = oy + f1 * bh;
                        let vy0 = sy0.max(clip_top);
                        let vy1 = sy1.min(clip_bot);
                        if vy1 <= vy0 + 0.25 {
                            continue;
                        }
                        let arc_end = (clip_top + r).min(vy1);
                        if has_clip && r > 0.5 && vy0 < arc_end {
                            let mut y = vy0.floor();
                            while y < arc_end {
                                let slice_h = (arc_end - y).min(1.0);
                                if slice_h <= 0.05 {
                                    break;
                                }
                                let d = (y + slice_h * 0.5 - clip_top).clamp(0.0, r);
                                let dy = r - d;
                                let inset = (r - (r * r - dy * dy).max(0.0).sqrt()).max(0.0);
                                let w = (bw - inset * 2.0).max(0.0);
                                if w > 0.25 {
                                    let f_mid = ((y + slice_h * 0.5 - oy) / bh).clamp(0.0, 1.0);
                                    let a = (sample_alpha(f_mid) * 255.0).round().clamp(0.0, 255.0) as u8;
                                    window.paint_quad(quad(
                                        Bounds::new(
                                            point(px(ox + inset), px(y)),
                                            gpui::size(px(w), px(slice_h + 0.15)),
                                        ),
                                        Corners::all(px(0.0)),
                                        rgba_u8(rgb[0], rgb[1], rgb[2], a),
                                        0.0,
                                        rgba_u8(0, 0, 0, 0),
                                        Default::default(),
                                    ));
                                }
                                y += 1.0;
                            }
                        }
                        let rect_y0 = if has_clip && r > 0.5 {
                            vy0.max(clip_top + r)
                        } else {
                            vy0
                        };
                        if vy1 > rect_y0 + 0.25 {
                            let rf0 = ((rect_y0 - oy) / bh).clamp(0.0, 1.0);
                            let rf1 = ((vy1 - oy) / bh).clamp(0.0, 1.0);
                            let u0 = if (rect_y0 - sy0).abs() < 0.01 {
                                (a0.clamp(0.0, 1.0) * 255.0).round() as u8
                            } else {
                                (sample_alpha(rf0) * 255.0).round().clamp(0.0, 255.0) as u8
                            };
                            let u1 = if (vy1 - sy1).abs() < 0.01 {
                                (a1.clamp(0.0, 1.0) * 255.0).round() as u8
                            } else {
                                (sample_alpha(rf1) * 255.0).round().clamp(0.0, 255.0) as u8
                            };
                            window.paint_quad(quad(
                                Bounds::new(
                                    point(px(ox), px(rect_y0)),
                                    gpui::size(px(bw), px(vy1 - rect_y0)),
                                ),
                                Corners::all(px(0.0)),
                                linear_gradient(
                                    180.0,
                                    linear_color_stop(rgba_u8(rgb[0], rgb[1], rgb[2], u0), 0.0),
                                    linear_color_stop(rgba_u8(rgb[0], rgb[1], rgb[2], u1), 1.0),
                                ),
                                0.0,
                                rgba_u8(0, 0, 0, 0),
                                Default::default(),
                            ));
                        }
                    }
                },
            )
            .size_full(),
        )
        .into_any_element()
}

struct TopbarCollapseState {
    collapse_t: f32,
    edge_hover: bool,
    last_tick: Instant,
}

fn topbar_collapse_store() -> &'static Mutex<TopbarCollapseState> {
    static STORE: OnceLock<Mutex<TopbarCollapseState>> = OnceLock::new();
    STORE.get_or_init(|| {
        Mutex::new(TopbarCollapseState {
            collapse_t: 0.0,
            edge_hover: false,
            last_tick: Instant::now(),
        })
    })
}

pub fn is_topbar_collapse_animating() -> bool {
    let st = topbar_collapse_store().lock();
    st.collapse_t > 0.002 && st.collapse_t < 0.998
}

fn active_page_scroll_y(app: &mut NimbusGpuiApp) -> f32 {
    match app.hub.page {
        NavPage::Home => app.smooth_scroll.current_y("home_scroll"),
        NavPage::Feed => app.smooth_scroll.current_y("feed_cards_scroll"),
        NavPage::Friends => app.smooth_scroll.current_y("friends_list"),
        NavPage::Library => match app.hub.library_tab {
            rc_ui_core::prefs::LibraryTab::Likes => app.smooth_scroll.current_y("likes_grid_scroll"),
            rc_ui_core::prefs::LibraryTab::Playlists => app.smooth_scroll.current_y("pl_scroll"),
            _ => 0.0,
        },
        NavPage::Stats => app.smooth_scroll.current_y("stats_scroll"),
        NavPage::Search => match app.search_tab {
            1 => app.smooth_scroll.current_y("search_artists_scroll"),
            2 => app.smooth_scroll.current_y("search_pls_scroll"),
            _ => app.smooth_scroll.current_y("search_all_scroll"),
        },
        NavPage::TrackDetail => app.smooth_scroll.current_y("td_scroll"),
        NavPage::Artist => match app.profile_tab {
            1 => app.smooth_scroll.current_y("prof_pls_scroll"),
            4 => app.smooth_scroll.current_y("prof_friends_scroll"),
            _ => 0.0,
        },
        NavPage::Reels | NavPage::Settings | NavPage::PlaylistDetail => 0.0,
    }
}

fn render_win_controls_cluster(
    app: &NimbusGpuiApp,
    pal: &GpuiPalette,
    anim_on: bool,
    pill_chrome: bool,
    cx: &mut Context<NimbusGpuiApp>,
) -> AnyElement {
    let transp = rgba_u8(0, 0, 0, 0);
    let inner = div()
        .flex_shrink_0()
        .flex()
        .items_center()
        .gap(px(2.0))
        .child(
            icon_btn_smooth(
                "win_min",
                "win_min",
                "icons/minimize.svg",
                30.0,
                14.0,
                pal.text_secondary,
                pal.text_primary,
                transp,
                pal.surface_hover,
                0.0,
                anim_on,
                cx,
            )
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(|_, window, _| window.minimize_window()),
        )
        .child(
            icon_btn_smooth(
                "win_max",
                "win_max",
                if app.is_maximized_cached || app.is_fullscreen_cached {
                    "icons/restore.svg"
                } else {
                    "icons/maximize.svg"
                },
                30.0,
                12.0,
                pal.text_secondary,
                pal.text_primary,
                transp,
                pal.surface_hover,
                0.0,
                anim_on,
                cx,
            )
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(|this, _, window, cx| {
                this.toggle_maximize_restore(window, cx);
                cx.stop_propagation();
                cx.notify();
            })),
        )
        .child(
            icon_btn_smooth(
                "win_close",
                "win_close",
                "icons/close.svg",
                30.0,
                14.0,
                pal.text_secondary,
                rgba_u8(255, 255, 255, 255),
                transp,
                rgba_u8(232, 17, 35, 220),
                0.0,
                anim_on,
                cx,
            )
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(|this, _, window, cx| {
                this.handle_close_request(window, cx);
            })),
        );

    if pill_chrome {
        glass_capsule(pal, 999.0)
            .px(px(4.0))
            .py(px(3.0))
            .child(inner)
            .into_any_element()
    } else {
        inner.into_any_element()
    }
}

/// Ultra-minimal frameless window controls bar for Auth screen (no logo, search, or nav).
pub fn render_window_controls_only(
    app: &mut NimbusGpuiApp,
    pal: &GpuiPalette,
    cx: &mut Context<NimbusGpuiApp>,
) -> AnyElement {
    let anim_on = app.hub.prefs.animations_enabled && !app.hub.prefs.performance_profile.is_lite();
    div()
        .w_full()
        .h(px(54.0))
        .px(px(16.0))
        .flex()
        .items_center()
        .justify_end()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, ev: &MouseDownEvent, window, cx| {
                if ev.click_count >= 2 {
                    this.toggle_maximize_restore(window, cx);
                    cx.notify();
                } else {
                    window.start_window_move();
                    rc_ui_core::win_sys::start_window_drag(NimbusGpuiApp::window_hwnd(window));
                }
            }),
        )
        .child(render_win_controls_cluster(app, pal, anim_on, true, cx))
        .into_any_element()
}

/// Borderless Nimbus top bar with floating Liquid Glass capsules, auto-collapse on deep scroll,
/// and responsive breakpoints.
pub fn render_topbar(
    app: &mut NimbusGpuiApp,
    pal: &GpuiPalette,
    cx: &mut Context<NimbusGpuiApp>,
) -> AnyElement {
    let cur_page = app.hub.page;
    let can_back = app.hub.can_go_back();
    let can_fwd = app.hub.can_go_forward();
    let transp = rgba_u8(0, 0, 0, 0);
    let win_w = app.viewport_size[0].max(400.0);
    let hide_hotkey = win_w < 1340.0;
    let narrow = win_w < 1200.0;
    let compact = win_w < 1040.0;
    let ultra_compact = win_w < 840.0;
    let anim_on = app.hub.prefs.animations_enabled && !app.hub.prefs.performance_profile.is_lite();

    // Auto-collapse chrome when deeply scrolled so album art breathes cleanly.
    // Reappears instantly on top-edge hover, search focus, Jam popover, or scrolling back up.
    let scroll_y = active_page_scroll_y(app);
    let force_show = app.active_field == ActiveTextField::Search
        || app.jam_popover_open
        || matches!(cur_page, NavPage::Settings | NavPage::Reels);
    let want_collapse = !force_show && scroll_y < -140.0;
    let collapse_t = {
        let mut st = topbar_collapse_store().lock();
        let now = Instant::now();
        let dt = now.duration_since(st.last_tick).as_secs_f32().clamp(0.0, 0.05);
        st.last_tick = now;
        let target = if want_collapse && !st.edge_hover { 1.0 } else { 0.0 };
        if !anim_on {
            st.collapse_t = target;
        } else {
            let tau = if target > st.collapse_t { 0.09 } else { 0.065 };
            let k = 1.0 - (-dt / tau).exp();
            st.collapse_t += (target - st.collapse_t) * k;
            if (st.collapse_t - target).abs() < 0.005 {
                st.collapse_t = target;
            }
        }
        st.collapse_t
    };
    let chrome_vis = (1.0 - collapse_t).clamp(0.0, 1.0);
    let chrome_slide_y = -18.0 * collapse_t;

    let mut nav_items = vec![
        (NavPage::Home, SharedString::from(loc("Home", "Главная"))),
        (NavPage::Feed, SharedString::from(loc("Feed", "Лента"))),
        (NavPage::Reels, SharedString::from(loc("Reels", "Рилсы"))),
        (NavPage::Friends, SharedString::from(loc("Friends", "Друзья"))),
        (NavPage::Library, SharedString::from(loc("Library", "Медиатека"))),
    ];
    if app.hub.yearly_recap_enabled {
        nav_items.push((NavPage::Stats, SharedString::from(loc("Stats", "Итоги"))));
    }
    let nav_labels: Vec<SharedString> = nav_items.iter().map(|(_, l)| l.clone()).collect();
    let active_idx = nav_items.iter().position(|(p, _)| *p == cur_page);

    let search_focused = app.active_field == ActiveTextField::Search;
    let search_active_wide = search_focused || cur_page == NavPage::Search;
    let search_has_text = !app.hub.search_query.is_empty();
    let target_search_w = if win_w >= 1340.0 {
        if search_active_wide { 248.0 } else { 196.0 }
    } else if win_w >= 1200.0 {
        if search_active_wide { 206.0 } else { 156.0 }
    } else if search_active_wide {
        156.0
    } else {
        118.0
    };
    let search_focus_hkey = hover_key_str("tb_search_focus_anim");
    set_hover_state(search_focus_hkey, search_active_wide);
    let search_focus_t = hover_progress(search_focus_hkey, 240.0, anim_on);
    let search_ring_hkey = hover_key_str("tb_search_ring_anim");
    set_hover_state(search_ring_hkey, search_focused);
    let search_ring_t = hover_progress(search_ring_hkey, 190.0, anim_on);
    let base_search_w = if win_w >= 1340.0 {
        196.0
    } else if win_w >= 1200.0 {
        156.0
    } else {
        118.0
    };
    let search_w = base_search_w + (target_search_w - base_search_w) * search_focus_t;
    let (_search_dip, search_type_flash) =
        crate::views::btn_press_envelope(hover_key_str("tb_search_type_pulse"), anim_on);
    let caret_pulse = if search_focused && anim_on {
        let phase = (app.anim_elapsed_secs() * 1.15).fract();
        if phase < 0.56 {
            1.0_f32
        } else {
            ((1.0 - phase) / 0.44).clamp(0.15, 1.0)
        }
    } else {
        1.0
    };
    let accent_rim = lerp_rgba(
        pal.glass_rim,
        rgba_u8(pal.accent_rgb[0], pal.accent_rgb[1], pal.accent_rgb[2], 225),
        search_ring_t.max(search_type_flash * 0.65),
    );

    let search_hkey = hover_key_str("tb_search");
    let search_ht = hover_progress(search_hkey, 140.0, anim_on);
    let search_bg = lerp_rgba(
        pal.glass,
        pal.glass_elevated,
        search_ht.max(search_ring_t * 0.92).max(search_type_flash * 0.35),
    );

    let search_el: AnyElement = if compact {
        let mut btn = glass_capsule(pal, 999.0)
            .id("tb_search_compact")
            .w(px(34.0))
            .h(px(34.0))
            .bg(search_bg)
            .justify_center()
            .cursor_pointer()
            .on_hover(cx.listener(move |_, hovered: &bool, _, cx| {
                set_hover_state(search_hkey, *hovered);
                cx.notify();
            }))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(|this, _, _, cx| {
                this.hub.navigate_to(NavPage::Search);
                this.focus_text_field(ActiveTextField::Search);
                cx.notify();
            }))
            .child(
                icon_svg("icons/search.svg")
                    .size(px(14.0 + search_ht * 0.8))
                    .text_color(if search_focused {
                        pal.accent
                    } else {
                        lerp_rgba(pal.text_secondary, pal.text_primary, search_ht)
                    }),
            );
        if search_focused {
            btn = btn.border_color(accent_rim);
        }
        btn.into_any_element()
    } else {
        let pill = glass_capsule(pal, 999.0)
            .id("tb_search_pill")
            .w(px(search_w))
            .h(px(34.0))
            .px(px(11.0 + search_focus_t * 2.0))
            .bg(search_bg)
            .border_color(accent_rim)
            .shadow(vec![
                gpui::BoxShadow {
                    color: rgba_u8(0, 0, 0, if pal.is_light { 16 } else { 52 }).into(),
                    offset: point(px(0.0), px(4.0)),
                    blur_radius: px(16.0),
                    spread_radius: px(0.0),
                    inset: false,
                },
                gpui::BoxShadow {
                    color: rgba_u8(
                        pal.accent_rgb[0],
                        pal.accent_rgb[1],
                        pal.accent_rgb[2],
                        ((search_ring_t * 78.0) + (search_type_flash * 48.0)).round() as u8,
                    )
                    .into(),
                    offset: point(px(0.0), px(0.0)),
                    blur_radius: px(12.0 + search_ring_t * 8.0),
                    spread_radius: px(0.0),
                    inset: false,
                },
            ])
            .justify_between()
            .gap(px(6.0))
            .cursor_text()
            .on_hover(cx.listener(move |_, hovered: &bool, _, cx| {
                set_hover_state(search_hkey, *hovered);
                cx.notify();
            }))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(|this, _, _, cx| {
                crate::views::trigger_btn_press(hover_key_str("tb_search_type_pulse"));
                this.hub.navigate_to(NavPage::Search);
                this.focus_text_field(ActiveTextField::Search);
                cx.notify();
            }));

        let input_content: AnyElement = if !search_has_text {
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap(px(1.5))
                .overflow_hidden()
                .children(search_focused.then(|| {
                    div()
                        .flex_shrink_0()
                        .w(px(1.5))
                        .h(px(13.0))
                        .rounded(px(1.0))
                        .opacity(caret_pulse)
                        .bg(pal.accent)
                }))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_xs()
                        .text_color(lerp_rgba(pal.text_muted, pal.text_secondary, search_ring_t * 0.5))
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .truncate()
                        .child(loc("Search…", "Поиск…")),
                )
                .into_any_element()
        } else {
            let parts = app
                .text_edits
                .get(ActiveTextField::Search)
                .map(|st| crate::text_input::render_parts(&app.hub.search_query, st))
                .unwrap_or(crate::text_input::RenderParts {
                    before_sel: &app.hub.search_query,
                    selected: "",
                    after_sel: "",
                    caret_pos: app.hub.search_query.len(),
                });
            let sel_bg = rgba_u8(
                pal.accent_rgb[0],
                pal.accent_rgb[1],
                pal.accent_rgb[2],
                if pal.is_light { 74 } else { 96 },
            );
            let show_caret = search_focused && parts.selected.is_empty();
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .overflow_hidden()
                .children((!parts.before_sel.is_empty()).then(|| {
                    div()
                        .flex_shrink_0()
                        .text_xs()
                        .text_color(lerp_rgba(
                            pal.text_primary,
                            crate::views::readable_accent(pal),
                            search_type_flash * 0.35,
                        ))
                        .whitespace_nowrap()
                        .child(parts.before_sel.to_string())
                }))
                .children(show_caret.then(|| {
                    div()
                        .flex_shrink_0()
                        .w(px(1.5))
                        .h(px(13.0))
                        .rounded(px(1.0))
                        .opacity(caret_pulse)
                        .bg(pal.accent)
                }))
                .children((!parts.selected.is_empty()).then(|| {
                    div()
                        .flex_shrink_0()
                        .rounded(px(3.0))
                        .bg(sel_bg)
                        .text_xs()
                        .text_color(pal.text_primary)
                        .whitespace_nowrap()
                        .child(parts.selected.to_string())
                }))
                .children((!parts.after_sel.is_empty()).then(|| {
                    div()
                        .flex_shrink_0()
                        .text_xs()
                        .text_color(pal.text_primary)
                        .whitespace_nowrap()
                        .child(parts.after_sel.to_string())
                }))
                .into_any_element()
        };

        pill.child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap(px(7.0))
                .child(
                    icon_svg("icons/search.svg")
                        .size(px(14.0 + search_ring_t * 1.1 + search_type_flash * 1.4))
                        .flex_shrink_0()
                        .text_color(lerp_rgba(
                            pal.text_secondary,
                            crate::views::readable_accent(pal),
                            search_ring_t.max(search_type_flash * 0.6),
                        )),
                )
                .child(input_content),
        )
        .children(if search_has_text {
            let clr_hkey = hover_key_str("tb_search_clear");
            let clr_ht = hover_progress(clr_hkey, 130.0, anim_on);
            Some(
                div()
                    .id("tb_search_clear")
                    .flex_shrink_0()
                    .w(px(20.0))
                    .h(px(20.0))
                    .rounded(px(10.0))
                    .bg(lerp_rgba(transp, pal.surface_hover, clr_ht))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .on_hover(cx.listener(move |_, hovered: &bool, _, cx| {
                        set_hover_state(clr_hkey, *hovered);
                        cx.notify();
                    }))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                        cx.stop_propagation();
                    })
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.hub.search_query.clear();
                        this.focus_text_field(ActiveTextField::Search);
                        cx.stop_propagation();
                        cx.notify();
                    }))
                    .child(
                        icon_svg("icons/close.svg")
                            .size(px(11.0 + clr_ht * 0.6))
                            .text_color(lerp_rgba(pal.text_secondary, pal.text_primary, clr_ht)),
                    )
                    .into_any_element(),
            )
        } else if !hide_hotkey && !search_focused {
            Some(
                div()
                    .flex_shrink_0()
                    .px(px(6.0))
                    .py(px(2.0))
                    .rounded(px(6.0))
                    .bg(pal.surface)
                    .text_xs()
                    .text_color(pal.text_muted)
                    .child("Ctrl+F")
                    .into_any_element(),
            )
        } else {
            None
        })
        .into_any_element()
    };

    // Left cluster (compact natural width, yields space cleanly on narrow windows)
    let brand_hkey = hover_key_str("brand_home");
    let brand_ht = hover_progress(brand_hkey, 140.0, anim_on);
    let left = div()
        .min_w_0()
        .flex_shrink(1.0)
        .flex()
        .items_center()
        .justify_start()
        .gap(px(8.0))
        .child(
            div()
                .id("brand_home")
                .flex()
                .items_center()
                .gap(px(7.0))
                .px(px(4.0))
                .opacity(0.92 + brand_ht * 0.08)
                .cursor_pointer()
                .active(|s| s.opacity(0.72))
                .on_hover(cx.listener(move |_, hovered: &bool, _, cx| {
                    set_hover_state(brand_hkey, *hovered);
                    cx.notify();
                }))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(|this, _, _, cx| {
                    this.hub.navigate_to(NavPage::Home);
                    cx.notify();
                }))
                .child(icon_svg("icons/nimbus.svg").w(px(26.0)).h(px(18.0)).text_color(pal.text_primary))
                .children(if !compact {
                    Some(
                        div()
                            .text_base()
                            .font_weight(FontWeight::BOLD)
                            .text_color(pal.text_primary)
                            .child("Nimbus"),
                    )
                } else {
                    None
                }),
        )
        .child(
            glass_capsule(pal, 999.0)
                .px(px(4.0))
                .py(px(3.0))
                .gap(px(2.0))
                .child(
                    icon_btn_smooth(
                        "tb_back",
                        "tb_back",
                        "icons/back.svg",
                        26.0,
                        14.0,
                        if can_back { pal.text_primary } else { pal.text_muted },
                        if can_back { pal.text_primary } else { pal.text_secondary },
                        transp,
                        pal.surface_hover,
                        0.06,
                        anim_on,
                        cx,
                    )
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.hub.go_back();
                        cx.notify();
                    })),
                )
                .child(
                    icon_btn_smooth(
                        "tb_fwd",
                        "tb_fwd",
                        "icons/forward.svg",
                        26.0,
                        14.0,
                        if can_fwd { pal.text_primary } else { pal.text_muted },
                        if can_fwd { pal.text_primary } else { pal.text_secondary },
                        transp,
                        pal.surface_hover,
                        0.06,
                        anim_on,
                        cx,
                    )
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.hub.go_forward();
                        cx.notify();
                    })),
                ),
        )
        .child(search_el);

    // Center cluster: floating Liquid Glass gliding pill navigation bar
    let center_nav = sliding_pill_bar(
        app,
        "tb_center_nav",
        &nav_labels,
        active_idx,
        if ultra_compact {
            6.0
        } else if compact {
            8.0
        } else if narrow {
            10.0
        } else {
            14.0
        },
        6.0,
        pal.glass,
        pal.glass_elevated,
        pal,
        true,
        cx,
        move |this, idx, cx| {
            this.images.cancel_stale_fetches();
            this.hub.navigate_to(nav_items[idx].0);
            cx.notify();
        },
    );

    // Center Top Nav symmetrically relative to the full window axis (balanced with Bottom Player!)
    let jam_in_room = app.hub.jam_room.is_some();
    let update_rel = app.hub.available_update.clone();
    let update_unseen = app.hub.has_unseen_update();
    let update_any = update_rel.is_some();
    let win_center_x = win_w * 0.5;
    let measured_nav_w = app
        .pill_layouts
        .borrow()
        .get("tb_center_nav")
        .map(|l| l.bar_w)
        .filter(|&w| w > 120.0)
        .unwrap_or(if narrow { 430.0 } else { 500.0 });
    let left_clear = if ultra_compact {
        136.0
    } else if compact {
        158.0
    } else {
        172.0 + search_w + 16.0
    };
    let update_extra_w = if update_unseen {
        if compact { 44.0 } else { 88.0 }
    } else {
        0.0
    };
    let right_clear = (if ultra_compact {
        262.0
    } else if jam_in_room && !compact {
        336.0
    } else {
        304.0
    }) + update_extra_w;
    let max_center_w = (win_w - left_clear - right_clear).max(0.0);
    let clamped_nav_w = measured_nav_w.min(max_center_w);
    let max_left = (win_w - right_clear - clamped_nav_w).max(left_clear);
    let center_left = (win_center_x - clamped_nav_w * 0.5)
        .clamp(left_clear, max_left)
        .round();
    let show_center_nav = win_w >= 580.0 && max_center_w >= 120.0;

    // Right cluster
    let settings_active = cur_page == NavPage::Settings;
    let island_on = app.island_enabled;
    let jam_open = app.jam_popover_open;
    let (jam_pending, _jam_is_joining) = crate::views::overlays::jam_pending_kind();
    let (_, jam_chrome_bloom, _, _, _) = crate::views::overlays::jam_chrome_state();
    let jam_hkey = hover_key_str("tb_jam");
    let jam_ht = hover_progress(jam_hkey, 140.0, anim_on);
    let live_pulse = if jam_in_room && anim_on && !app.game_mode_active {
        0.55 + 0.45 * ((app.anim_elapsed_secs() * 3.0).sin() * 0.5 + 0.5)
    } else {
        1.0
    };
    let jam_dot_col = if pal.is_light {
        rgba_u8(22, 163, 74, (live_pulse * 255.0).round() as u8)
    } else {
        rgba_u8(34, 197, 94, (live_pulse * 255.0).round() as u8)
    };
    let jam_btn_bg = if jam_open || jam_in_room || jam_pending {
        pal.accent_soft
    } else {
        lerp_rgba(transp, pal.surface_hover, jam_ht)
    };
    let jam_label = if let Some(ref room) = app.hub.jam_room {
        if compact {
            "Jam".to_string()
        } else {
            format!("Jam · {}", room.members.len())
        }
    } else if jam_pending {
        "Jam…".to_string()
    } else {
        "Jam".to_string()
    };

    let upd_hkey = hover_key_str("tb_update");
    let upd_ht = hover_progress(upd_hkey, 140.0, anim_on);
    let update_pill: Option<AnyElement> = update_unseen
        .then_some(update_rel.as_ref())
        .flatten()
        .map(|rel| {
            let ver_short = format!("v{}", rel.version);
            let bg = lerp_rgba(
                pal.accent_soft,
                rgba_u8(
                    pal.accent_rgb[0],
                    pal.accent_rgb[1],
                    pal.accent_rgb[2],
                    if pal.is_light { 58 } else { 72 },
                ),
                upd_ht,
            );
            let rim = rgba_u8(
                pal.accent_rgb[0],
                pal.accent_rgb[1],
                pal.accent_rgb[2],
                if pal.is_light { 86 } else { 98 },
            );
            let fg = if pal.is_light {
                pal.text_primary
            } else {
                crate::views::readable_accent(pal)
            };
            glass_capsule(pal, 999.0)
                .id("tb_update_pill")
                .h(px(36.0))
                .px(px(if compact { 10.0 } else { 11.0 }))
                .bg(bg)
                .border_color(rim)
                .gap(px(5.0))
                .cursor_pointer()
                .active(|s| s.opacity(0.76))
                .on_hover(cx.listener(move |_, hovered: &bool, _, cx| {
                    set_hover_state(upd_hkey, *hovered);
                    cx.notify();
                }))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(|this, _, _, cx| {
                    this.hub.open_update_modal();
                    cx.notify();
                }))
                .child(
                    icon_svg("icons/download.svg")
                        .size(px(13.5))
                        .flex_shrink_0()
                        .text_color(fg),
                )
                .children((!compact).then(|| {
                    div()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(pal.text_primary)
                        .whitespace_nowrap()
                        .child(ver_short)
                }))
                .into_any_element()
        });

    let right = div()
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_end()
        .gap(px(8.0))
        .children(update_pill)
        .child(
            glass_capsule(pal, 999.0)
                .h(px(36.0))
                .px(px(4.0))
                .gap(px(5.0))
                .child(
                    div()
                        .id("tb_jam")
                        .h(px(28.0))
                        .px(px(11.0))
                        .rounded(px(999.0))
                        .bg(jam_btn_bg)
                        .border_1()
                        .border_color(if jam_chrome_bloom > 0.01 {
                            lerp_rgba(
                                rgba_u8(pal.accent_rgb[0], pal.accent_rgb[1], pal.accent_rgb[2], 74),
                                rgba_u8(52, 211, 153, 195),
                                jam_chrome_bloom * 0.78,
                            )
                        } else if jam_in_room || jam_open || jam_pending {
                            rgba_u8(pal.accent_rgb[0], pal.accent_rgb[1], pal.accent_rgb[2], 74)
                        } else {
                            transp
                        })
                        .flex()
                        .items_center()
                        .justify_center()
                        .gap(px(6.0))
                        .cursor_pointer()
                        .active(|s| s.opacity(0.74))
                        .on_hover(cx.listener(move |_, hovered: &bool, _, cx| {
                            set_hover_state(jam_hkey, *hovered);
                            cx.notify();
                        }))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.jam_popover_open = !this.jam_popover_open;
                            if this.jam_popover_open {
                                this.fx_popover_open = false;
                                this.wave_tune_open = false;
                            } else if this.active_field == ActiveTextField::JamCode {
                                this.active_field = ActiveTextField::None;
                            }
                            cx.notify();
                        }))
                        .children(jam_pending.then(|| {
                            crate::views::render_loading_spinner(
                                12.5,
                                pal.accent,
                                app.anim_elapsed_secs(),
                            )
                        }))
                        .children((jam_in_room && !jam_pending).then(|| {
                            let halo_el = (jam_chrome_bloom > 0.01).then(|| {
                                let p = 1.0 - jam_chrome_bloom;
                                let sz = 7.0 + (1.0 - (1.0 - p).powi(3)) * 13.0;
                                div()
                                    .absolute()
                                    .left(px((7.0 - sz) * 0.5))
                                    .top(px((7.0 - sz) * 0.5))
                                    .w(px(sz))
                                    .h(px(sz))
                                    .rounded(px(999.0))
                                    .bg(rgba_u8(52, 211, 153, (jam_chrome_bloom * 175.0).round() as u8))
                            });
                            div()
                                .relative()
                                .w(px(7.0))
                                .h(px(7.0))
                                .children(halo_el)
                                .child(
                                    div()
                                        .w(px(7.0))
                                        .h(px(7.0))
                                        .rounded(px(999.0))
                                        .bg(jam_dot_col),
                                )
                        }))
                        .child(
                            icon_svg("icons/friends.svg")
                                .size(px(14.0))
                                .text_color(if jam_in_room || jam_open || jam_pending {
                                    pal.accent
                                } else {
                                    lerp_rgba(pal.text_secondary, pal.text_primary, jam_ht)
                                }),
                        )
                        .children((!ultra_compact).then(|| {
                            div()
                                .text_xs()
                                .font_weight(if jam_in_room || jam_open || jam_pending {
                                    FontWeight::SEMIBOLD
                                } else {
                                    FontWeight::MEDIUM
                                })
                                .text_color(if jam_in_room || jam_open || jam_pending {
                                    pal.text_primary
                                } else {
                                    lerp_rgba(pal.text_secondary, pal.text_primary, jam_ht)
                                })
                                .whitespace_nowrap()
                                .child(jam_label)
                        })),
                )
                .child(
                    icon_btn_smooth(
                        "tb_island",
                        "tb_island",
                        "icons/island.svg",
                        28.0,
                        15.0,
                        if island_on { pal.accent } else { pal.text_secondary },
                        if island_on { lerp_rgba(pal.accent, pal.text_primary, 0.35) } else { pal.text_primary },
                        if island_on { pal.accent_soft } else { transp },
                        if island_on {
                            rgba_u8(pal.accent_rgb[0], pal.accent_rgb[1], pal.accent_rgb[2], if pal.is_light { 74 } else { 88 })
                        } else {
                            pal.surface_hover
                        },
                        0.06,
                        anim_on,
                        cx,
                    )
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.toggle_dynamic_island(cx);
                        cx.notify();
                    })),
                )
                .child(
                    div()
                        .relative()
                        .child(
                            icon_btn_smooth(
                                "tb_settings",
                                "tb_settings",
                                "icons/settings.svg",
                                28.0,
                                15.0,
                                if settings_active { pal.text_primary } else { pal.text_secondary },
                                pal.text_primary,
                                if settings_active { pal.surface_hover } else { transp },
                                pal.surface_hover,
                                0.06,
                                anim_on,
                                cx,
                            )
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.hub.navigate_to(NavPage::Settings);
                                cx.notify();
                            })),
                        )
                        .children((update_any && !update_unseen).then(|| {
                            div()
                                .absolute()
                                .top(px(4.0))
                                .right(px(4.0))
                                .w(px(6.0))
                                .h(px(6.0))
                                .rounded(px(999.0))
                                .bg(pal.accent)
                        })),
                )
                .child(
                    icon_btn_smooth(
                        "tb_profile",
                        "tb_profile",
                        "icons/user.svg",
                        28.0,
                        15.0,
                        pal.text_secondary,
                        pal.text_primary,
                        transp,
                        pal.surface_hover,
                        0.06,
                        anim_on,
                        cx,
                    )
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let rc_ui_core::hub::AuthPhase::Authenticated(ref me) = this.hub.auth {
                            this.hub.open_artist(me.id);
                        } else {
                            this.hub.navigate_to(NavPage::Friends);
                        }
                        cx.notify();
                    })),
                ),
        )
        ;

    let win_btns = render_win_controls_cluster(app, pal, anim_on, collapse_t > 0.35, cx);
    let show_chrome = chrome_vis > 0.02;

    div()
        .id("tb_edge_zone")
        .relative()
        .h(px(62.0))
        .w_full()
        .min_w_0()
        .px(px(16.0))
        .bg(if collapse_t > 0.02 {
            lerp_rgba(pal.topbar_bg, transp, collapse_t)
        } else {
            pal.topbar_bg
        })
        .flex()
        .items_center()
        .justify_between()
        .gap(px(12.0))
        .on_hover(cx.listener(|_, hovered: &bool, _, cx| {
            let mut st = topbar_collapse_store().lock();
            if st.edge_hover != *hovered {
                st.edge_hover = *hovered;
                st.last_tick = Instant::now();
                cx.notify();
            }
        }))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, ev: &MouseDownEvent, window, cx| {
                if ev.click_count >= 2 {
                    this.toggle_maximize_restore(window, cx);
                    cx.notify();
                } else {
                    window.start_window_move();
                    rc_ui_core::win_sys::start_window_drag(NimbusGpuiApp::window_hwnd(window));
                }
            }),
        )
        .child(if show_chrome {
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(12.0))
                .mt(px(chrome_slide_y))
                .opacity(chrome_vis)
                .child(left)
                .child(right)
                .into_any_element()
        } else {
            div().flex_1().into_any_element()
        })
        .child(win_btns)
        .children((show_center_nav && show_chrome).then(|| {
            let mut center_wrap = div()
                .absolute()
                .top(px(chrome_slide_y))
                .bottom(px(-chrome_slide_y))
                .left(px(center_left))
                .max_w(px(max_center_w))
                .opacity(chrome_vis)
                .flex()
                .items_center()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());
            if measured_nav_w > max_center_w {
                center_wrap = center_wrap.overflow_hidden();
            }
            center_wrap.child(center_nav)
        }))
        .into_any_element()
}

/// Estimates wrapped height for a lyric line as a frame-0 fallback before GPUI measures it.
pub(crate) fn estimate_lyric_line_height(
    text: &str,
    max_w_px: f32,
    font_size_px: f32,
    line_h_mult: f32,
) -> f32 {
    let usable_w = max_w_px.max(80.0);
    let adlib_sz = (font_size_px * 0.78).clamp(11.0, 20.0);
    let gap_x = (font_size_px * 0.30).clamp(3.5, 7.0);
    let mut paren_depth: usize = 0;
    let mut lines = 1usize;
    let mut line_w = 0.0_f32;
    for tok in text.split_whitespace() {
        let opens = tok.chars().filter(|&c| c == '(').count();
        let closes = tok.chars().filter(|&c| c == ')').count();
        let is_adlib = paren_depth > 0 || (tok.starts_with('(') && tok.contains(')')) || opens > 0;
        paren_depth = paren_depth.saturating_add(opens).saturating_sub(closes);
        let sz = if is_adlib { adlib_sz } else { font_size_px };
        let tok_w: f32 = tok
            .chars()
            .map(|c| {
                let ratio = match c {
                    'i' | 'l' | 'I' | '1' | '.' | ',' | ':' | ';' | '!' | '\'' | '(' | ')' => 0.30,
                    'ж' | 'ш' | 'щ' | 'ю' | 'ф' | 'ы' | 'м' | 'W' | 'M' | 'Ж' | 'Ш' | 'Щ' | 'Ю' => 0.74,
                    'A'..='Z' | 'А'..='Я' | 'Ё' => 0.62,
                    _ => 0.52,
                };
                sz * ratio
            })
            .sum();
        let need = if line_w > 0.0 { gap_x + tok_w } else { tok_w };
        if line_w > 0.0 && line_w + need > usable_w {
            lines += 1;
            line_w = tok_w;
        } else {
            line_w += need;
        }
    }
    let gap_y = (font_size_px * 0.16).clamp(2.0, 3.5);
    lines as f32 * (font_size_px * line_h_mult) + (lines.saturating_sub(1) as f32) * gap_y
}

#[derive(Default)]
struct LyricHeightCache {
    key: (u64, u32, u32), // (track_id, width_bucket_px, font_sz_x10)
    heights: HashMap<usize, f32>,
}

fn preview_height_cache() -> &'static Mutex<LyricHeightCache> {
    static CACHE: OnceLock<Mutex<LyricHeightCache>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(LyricHeightCache::default()))
}

fn cached_lyric_height(
    cache: &Mutex<LyricHeightCache>,
    track_id: u64,
    width_bucket: u32,
    font_sz_x10: u32,
    idx: usize,
) -> Option<f32> {
    let st = cache.lock();
    if st.key == (track_id, width_bucket, font_sz_x10) {
        st.heights.get(&idx).copied()
    } else {
        None
    }
}

fn store_lyric_height(
    cache: &Mutex<LyricHeightCache>,
    track_id: u64,
    width_bucket: u32,
    font_sz_x10: u32,
    idx: usize,
    height_px: f32,
) {
    if !height_px.is_finite() || height_px < 4.0 {
        return;
    }
    let mut st = cache.lock();
    let k = (track_id, width_bucket, font_sz_x10);
    if st.key != k {
        st.key = k;
        st.heights.clear();
    }
    st.heights.insert(idx, height_px);
}

/// Renders a lyric line with distinct subtle styling for parenthesized ad-libs like `(эй!)`, `(да)`.
/// Every word (main and ad-lib) is its own flex child so `flex_wrap` wraps cleanly at word
/// boundaries and NEVER clips mid-letter on the right edge.
pub fn render_lyric_line_with_adlibs(
    text: &str,
    main_col: gpui::Rgba,
    adlib_col: gpui::Rgba,
    bold: bool,
    font_size_px: f32,
) -> AnyElement {
    let adlib_sz = (font_size_px * 0.78).clamp(11.0, 20.0);
    let gap_x = (font_size_px * 0.30).clamp(3.5, 7.0);
    let gap_y = (font_size_px * 0.16).clamp(2.0, 3.5);
    let mut row = div()
        .w_full()
        .min_w_0()
        .flex()
        .flex_wrap()
        .items_center()
        .gap_x(px(gap_x))
        .gap_y(px(gap_y));

    let mut paren_depth: usize = 0;
    for raw_tok in text.split_whitespace() {
        // Handle tokens glued directly to a parenthesis like `слово(эдлиб)` cleanly.
        let mut rest = raw_tok;
        while !rest.is_empty() {
            let chunk = if paren_depth == 0 {
                if let Some(open) = rest.find('(') {
                    if open > 0 {
                        let (head, tail) = rest.split_at(open);
                        rest = tail;
                        head
                    } else {
                        let s = rest;
                        rest = "";
                        s
                    }
                } else {
                    let s = rest;
                    rest = "";
                    s
                }
            } else {
                let s = rest;
                rest = "";
                s
            };
            let opens = chunk.chars().filter(|&c| c == '(').count();
            let closes = chunk.chars().filter(|&c| c == ')').count();
            let is_adlib =
                paren_depth > 0 || (chunk.starts_with('(') && chunk.contains(')')) || opens > 0;
            paren_depth = paren_depth.saturating_add(opens).saturating_sub(closes);
            row = row.child(
                div()
                    .max_w_full()
                    .text_size(px(if is_adlib { adlib_sz } else { font_size_px }))
                    .font_weight(if is_adlib {
                        FontWeight::MEDIUM
                    } else if bold {
                        FontWeight::BOLD
                    } else {
                        FontWeight::NORMAL
                    })
                    .text_color(if is_adlib { adlib_col } else { main_col })
                    .child(chunk.to_string()),
            );
        }
    }
    row.into_any_element()
}

/// Apple Music–style word-by-word time-sync glow renderer for the active Karaoke line.
/// Smoothly illuminates each word from dimmed to full brightness (and warm accent for parenthesized ad-libs).
pub fn render_karaoke_word_sync_line(
    text: &str,
    word_fills: Option<&[f32]>,
    main_col: gpui::Rgba,
    adlib_col: gpui::Rgba,
    is_focus: bool,
    font_size_px: f32,
    is_light: bool,
) -> AnyElement {
    let Some(fills) = word_fills.filter(|f| is_focus && !f.is_empty()) else {
        return render_lyric_line_with_adlibs(text, main_col, adlib_col, is_focus, font_size_px);
    };
    let adlib_sz = (font_size_px * 0.78).clamp(11.0, 20.0);
    let dim_alpha = if is_light { 0.34_f32 } else { 0.36_f32 };
    let gap_x = (font_size_px * 0.30).clamp(3.5, 7.0);
    let gap_y = (font_size_px * 0.16).clamp(2.0, 3.5);
    let mut row = div()
        .w_full()
        .min_w_0()
        .flex()
        .flex_wrap()
        .items_center()
        .gap_x(px(gap_x))
        .gap_y(px(gap_y));

    let mut paren_depth: usize = 0;
    for (idx, tok) in text.split_whitespace().enumerate() {
        let opens = tok.chars().filter(|&c| c == '(').count();
        let closes = tok.chars().filter(|&c| c == ')').count();
        let is_adlib = paren_depth > 0 || (tok.starts_with('(') && tok.contains(')')) || opens > 0;
        paren_depth = paren_depth.saturating_add(opens).saturating_sub(closes);

        // Zero layout jitter: strictly constant font_size, font_weight, padding, and margin.
        // Differentiate sung vs unsung words purely via smooth color & opacity interpolation.
        let fill = fills.get(idx).copied().unwrap_or(1.0).clamp(0.0, 1.0);
        let alpha = dim_alpha + (1.0 - dim_alpha) * fill;
        let warmth = if is_adlib { fill * 0.18 } else { 0.0 };
        let base = if is_adlib { adlib_col } else { main_col };
        let col = gpui::Rgba {
            r: (base.r + (1.0 - base.r) * warmth).clamp(0.0, 1.0),
            g: (base.g + (1.0 - base.g) * warmth * 0.6).clamp(0.0, 1.0),
            b: (base.b + (1.0 - base.b) * warmth * 0.3).clamp(0.0, 1.0),
            a: (base.a * alpha).clamp(0.0, 1.0),
        };
        row = row.child(
            div()
                .max_w_full()
                .text_size(px(if is_adlib { adlib_sz } else { font_size_px }))
                .font_weight(if is_adlib {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::BOLD
                })
                .text_color(col)
                .child(tok.to_string()),
        );
    }
    row.into_any_element()
}

/// Spotify-style Liquid Glass «Сейчас играет» side panel (Right default / Left / Hidden).
pub fn render_now_playing_panel(
    app: &mut NimbusGpuiApp,
    snap: &PlaybackSnapshot,
    pal: &GpuiPalette,
    cx: &mut Context<NimbusGpuiApp>,
) -> AnyElement {
    let cur = app
        .visual_track_override
        .clone()
        .or_else(|| snap.current_track.clone());
    let transp = rgba_u8(0, 0, 0, 0);
    let acc = pal.accent_rgb;
    let anim_on = app.hub.prefs.animations_enabled && !app.hub.prefs.performance_profile.is_lite();
    let is_lite = app.hub.prefs.performance_profile.is_lite();
    let game_paused = is_game_mode_paused(app.hub.prefs.game_mode);
    let is_playing = snap.state.is_active();
    let ambient_on = app.hub.prefs.ambient_canvas && cur.is_some();
    let ambient_animate = ambient_on && anim_on && !is_lite && !game_paused && app.was_active;
    let ambient_playing = ambient_animate && is_playing;
    let np_scroll_h = app.smooth_scroll.handle("np_panel_scroll");
    let panel_inner_bounds = Rc::new(Cell::new((0.0_f32, 0.0_f32, 0.0_f32, 0.0_f32)));

    // Step Ambient Canvas GPU subpixel UV motion driven directly by app.rs's monotonic frame clock:
    // - True subpixel zoom + fractional UV drift + viscous cursor parallax run inside
    //   `polychrome_sprite_vertex` in `vendor/gpui_renderer_d3d11/src/shaders.hlsl` with bilinear
    //   sampling (bypassing GPUI's integer sub-tile UV rounding whenever `image_bounds == bounds`).
    // - Zero intrusive top-left spotlight; only an ultra-subtle glass sheen on cursor hover.
    let (sheen_x, sheen_y, hover_alpha, ken_phase, breath_env) = {
        let mut st = ambient_store().lock();
        let dt = app.frame_dt_s.clamp(0.0, 0.05);
        if ambient_animate {
            // Smooth viscous exponential smoothing (zero jump on hover enter/leave or frame spikes)
            let s_k = 1.0 - (-dt / 0.18).exp();
            st.sheen_x += (st.target_sheen_x - st.sheen_x) * s_k;
            st.sheen_y += (st.target_sheen_y - st.sheen_y) * s_k;
            if !st.hovered && st.sheen_x.abs() < 0.002 {
                st.sheen_x = 0.0;
            }
            if !st.hovered && st.sheen_y.abs() < 0.002 {
                st.sheen_y = 0.0;
            }

            let h_target = if st.hovered { 1.0 } else { 0.0 };
            let h_k = 1.0 - (-dt / 0.22).exp();
            st.hover_alpha += (h_target - st.hover_alpha) * h_k;
            if (h_target - st.hover_alpha).abs() < 0.003 {
                st.hover_alpha = h_target;
            }

            st.ken_phase = app.ambient_anim_time_s;
            let tgt_env = if ambient_playing { 1.0 } else { 0.0 };
            let b_k = 1.0 - (-dt / 0.55).exp();
            st.breath_env += (tgt_env - st.breath_env) * b_k;
            if !ambient_playing && st.breath_env < 0.003 {
                st.breath_env = 0.0;
            }
        } else {
            st.breath_env = 0.0;
            st.sheen_x = 0.0;
            st.sheen_y = 0.0;
            st.target_sheen_x = 0.0;
            st.target_sheen_y = 0.0;
            st.hover_alpha = 0.0;
        }
        (
            st.sheen_x,
            st.sheen_y,
            st.hover_alpha,
            st.ken_phase,
            st.breath_env,
        )
    };

    let mut panel = div()
        .relative()
        .size_full()
        .rounded(px(22.0))
        .bg(pal.glass)
        .shadow(vec![
            gpui::BoxShadow {
                color: rgba_u8(0, 0, 0, if pal.is_light { 26 } else { 96 }).into(),
                offset: gpui::point(px(0.0), px(14.0)),
                blur_radius: px(36.0),
                spread_radius: px(0.0),
                inset: false,
            },
            gpui::BoxShadow {
                color: rgba_u8(255, 255, 255, if pal.is_light { 160 } else { 44 }).into(),
                offset: gpui::point(px(0.0), px(1.0)),
                blur_radius: px(1.5),
                spread_radius: px(0.0),
                inset: true,
            },
        ])
        .flex()
        .flex_col()
        .overflow_hidden();
    if !ambient_on {
        panel = panel
            .border_1()
            .border_color(pal.glass_rim)
            .p(px(16.0))
            .gap(px(12.0));
    } else {
        panel = panel.p(px(1.0));
    }

    // Header (always crisp light-on-dark-vignette when ambient canvas is active so it reads over white covers)
    let header_title_col = if ambient_on {
        rgba_u8(248, 248, 248, 245)
    } else {
        pal.text_primary
    };
    let header_btn_fg = if ambient_on {
        rgba_u8(236, 236, 236, 224)
    } else {
        pal.text_secondary
    };
    let header_btn_hover_bg = if ambient_on {
        rgba_u8(255, 255, 255, 42)
    } else {
        pal.surface_hover
    };
    let header_row = div()
        .w_full()
        .h(px(28.0))
        .flex()
        .items_center()
        .justify_between()
        .flex_shrink_0()
        .child(
            div()
                .text_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(header_title_col)
                .child(loc("Now playing", "Сейчас играет")),
        )
        .child(
            div()
                .flex_shrink_0()
                .flex()
                .items_center()
                .gap(px(2.0))
                .child(
                    icon_btn_smooth(
                        "np_karaoke",
                        "np_karaoke",
                        "icons/lyrics.svg",
                        26.0,
                        13.5,
                        header_btn_fg,
                        pal.text_primary,
                        transp,
                        header_btn_hover_bg,
                        0.06,
                        anim_on,
                        cx,
                    )
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.set_karaoke_mode(true);
                        cx.stop_propagation();
                        cx.notify();
                    })),
                )
                .child(
                    icon_btn_smooth(
                        "np_close",
                        "np_close",
                        "icons/close.svg",
                        26.0,
                        13.0,
                        header_btn_fg,
                        pal.text_primary,
                        transp,
                        header_btn_hover_bg,
                        0.06,
                        anim_on,
                        cx,
                    )
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.hub.prefs.now_playing_side = NowPlayingSide::Hidden;
                        this.hub.save_prefs();
                        cx.stop_propagation();
                        cx.notify();
                    })),
                ),
        );

    // Match `home.rs` scroll layout exactly: plain `overflow_y_scroll()` container (no `flex_col`)
    // with a `flex_shrink_0()` inner column carrying `on_scroll` + `cx.stop_propagation()`.
    let scroll_body = div()
        .id("np_panel_scroll")
        .track_scroll(&np_scroll_h)
        .flex_1()
        .w_full()
        .min_w_0()
        .min_h_0()
        .overflow_y_scroll()
        .overflow_x_hidden();

    let mut scroll_inner = div()
        .w_full()
        .min_w_0()
        .flex_shrink_0()
        .overflow_x_hidden()
        .flex()
        .flex_col()
        .on_scroll(cx.listener(|this, ev: &gpui::ScrollEvent, _, cx| {
            let dy = f32::from(ev.delta.pixel_delta(px(52.0)).y);
            this.smooth_scroll
                .push_scroll_y("np_panel_scroll", dy, ev.delta.precise(), None);
            cx.stop_propagation();
            cx.notify();
        }));
    if !ambient_on {
        scroll_inner = scroll_inner.gap(px(14.0));
    }

    let mut content_col = div()
        .w_full()
        .flex_shrink_0()
        .flex()
        .flex_col()
        .gap(px(14.0));
    if ambient_on {
        content_col = content_col.px(px(16.0)).pb(px(16.0));
    }

    if let Some(ref tr) = cur {
        let liked = app.hub.liked_ids.contains(&tr.id);
        let tr_like = tr.clone();
        let tr_hero = tr.clone();
        let tr_vibe = tr.clone();
        let artist_id = tr.user.id;
        let artist_name = tr.user.display_name().to_string();
        let artist_av = app
            .images
            .get_or_load(tr.user.avatar_hq().as_deref().unwrap_or(""));
        let tr_ctx = tr.clone();

        let meta_t = app.np_meta_fade_t.clamp(0.0, 1.0);
        let meta_ease = meta_t * meta_t * (3.0 - 2.0 * meta_t);
        let meta_text_block = {
            let mut stack = div().relative().w_full().min_w_0().overflow_hidden();
            if meta_ease < 0.995
                && let Some((ref prev_title, ref prev_artist)) = app.np_meta_prev
            {
                stack = stack.child(
                    div()
                        .absolute()
                        .top(px(-meta_ease * 6.0))
                        .left_0()
                        .right_0()
                        .opacity(1.0 - meta_ease)
                        .child(
                            div()
                                .w_full()
                                .text_base()
                                .font_weight(FontWeight::BOLD)
                                .text_color(pal.text_primary)
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .truncate()
                                .child(prev_title.clone()),
                        )
                        .child(
                            div()
                                .w_full()
                                .text_xs()
                                .text_color(pal.text_secondary)
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .truncate()
                                .child(prev_artist.clone()),
                        ),
                );
            }
            stack.child(
                div()
                    .relative()
                    .top(px((1.0 - meta_ease) * 6.0))
                    .opacity(if app.np_meta_prev.is_some() { meta_ease } else { 1.0 })
                    .child(
                        div()
                            .w_full()
                            .text_base()
                            .font_weight(FontWeight::BOLD)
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
                            .child(artist_name.clone()),
                    ),
            )
        };

        let meta_row = div()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .child(
                div()
                    .id("np_meta")
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .cursor_pointer()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.hub.open_track_hero(tr_hero.clone());
                        cx.stop_propagation();
                        cx.notify();
                    }))
                    .child(meta_text_block),
            )
            .child(
                icon_btn_smooth(
                    "np_heart",
                    "np_heart",
                    if liked { "icons/heart_filled.svg" } else { "icons/heart.svg" },
                    32.0,
                    18.0,
                    if liked { pal.heart_red } else { pal.text_secondary },
                    if liked { pal.heart_red } else { pal.text_primary },
                    transp,
                    pal.surface_hover,
                    0.10,
                    anim_on,
                    cx,
                )
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.trigger_like(&tr_like);
                    cx.stop_propagation();
                    cx.notify();
                })),
            );

        if ambient_on {
            // Stable ambient cover canvas:
            // - Drawn inside `gpui::canvas` with `image_bounds == bounds` so GPUI 0.3.0 skips its
            //   integer sub-tile UV crop rounding (`.round() as i32`) — zero 1px texel jitter!
            // - Clipped cleanly to the panel's exact inner top corner radius (`21.0px`) with GPU SDF
            //   corner_radii + optional opaque spandrel mask on Classic mode + 1px border drawn on top.
            // - Calm slow breathing ambient glow (alpha only) + subtle smooth cursor hover sheen.
            const PANEL_INNER_W: f32 = 290.0;
            const HERO_H: f32 = 290.0;
            const TOP_R: f32 = 21.0;

            let fade_t = app.cover_fade_t.clamp(0.0, 1.0);
            let eased_fade = fade_t * fade_t * (3.0 - 2.0 * fade_t);
            let prev_src = app.cover_prev_image.clone();
            let cur_src = app.cover_cur_image.clone();
            let has_cover = cur_src.is_some() || (eased_fade < 0.995 && prev_src.is_some());
            let karaoke_is_open = app.karaoke_mode || app.karaoke_anim > 0.004;

            // Exact perceived surface color of the translucent panel for a zero-seam vertical dissolve
            let dissolve_rgb = mix_rgb_u8(
                rgba_to_rgb_u8(pal.bg),
                rgba_to_rgb_u8(pal.glass),
                pal.glass.a.clamp(0.0, 1.0),
            );
            // Compute livelier yet silky-smooth GPU subpixel UV transform driven by:
            // - sub-bass (25-72 Hz) + kick (72-185 Hz) via `app.cover_bass`
            // - vocal/synth mids (250-2000 Hz) via `app.lava_mid`
            let bass_breath = if ambient_animate {
                app.cover_bass.clamp(0.0, 1.0) * breath_env
            } else {
                0.0
            };
            let mid_breath = if ambient_animate {
                app.lava_mid.clamp(0.0, 1.0) * breath_env
            } else {
                0.0
            };
            let (uv_scale, uv_off_u, uv_off_v) = if ambient_animate {
                let base_scale = 1.076 + breath_env * 0.015;
                let breathe_amp = 0.009 + breath_env * 0.007;
                let scale = (base_scale
                    + (ken_phase * 0.74).sin() * breathe_amp
                    + bass_breath * 0.038
                    + mid_breath * 0.010)
                    .clamp(1.06, 1.155);
                let drift_amp_u = (0.008 + breath_env * 0.007) * (1.0 + mid_breath * 0.28);
                let drift_amp_v = (0.007 + breath_env * 0.006) * (1.0 + mid_breath * 0.24);
                let drift_u = (ken_phase * 0.48).sin() * drift_amp_u
                    + (ken_phase * 0.24 + 1.1).cos() * (drift_amp_u * 0.35);
                let drift_v = (ken_phase * 0.40 + 0.7).cos() * drift_amp_v
                    + (ken_phase * 0.20 + 2.4).sin() * (drift_amp_v * 0.35);
                let parallax_amp = 0.018 + breath_env * 0.003;
                let max_shift = (0.5 - 0.5 / scale - 0.004).max(0.0);
                let off_u = (drift_u - sheen_x * parallax_amp).clamp(-max_shift, max_shift);
                let off_v = (drift_v - sheen_y * parallax_amp).clamp(-max_shift, max_shift);
                (scale, off_u, off_v)
            } else {
                (1.0, 0.0, 0.0)
            };
            // Only an ultra-subtle, natural glass edge sheen on cursor hover (no intrusive spotlight!).
            let sheen_alpha = (hover_alpha * 14.0).clamp(0.0, 16.0) as u8;
            let top_corners = Corners {
                top_left: px(TOP_R),
                top_right: px(TOP_R),
                bottom_left: px(0.0),
                bottom_right: px(0.0),
            };
            let mask_legacy_bg = pal.is_legacy.then_some(pal.bg);
            let sheen_angle = 132.0 + sheen_x * 20.0 + sheen_y * 12.0;
            let sheen_stop = (0.52 + sheen_x * 0.10 - sheen_y * 0.06).clamp(0.36, 0.72);
            let _ = acc;

            let hero_bounds = Rc::new(Cell::new((0.0_f32, 0.0_f32, PANEL_INNER_W, HERO_H)));
            let hb_probe = Rc::clone(&hero_bounds);
            let hb_move = Rc::clone(&hero_bounds);
            let pb_for_cover = Rc::clone(&panel_inner_bounds);

            let mut hero_layer = div()
                .id("np_cover")
                .relative()
                .w_full()
                .h(px(HERO_H))
                .flex_shrink_0()
                .rounded_tl(px(TOP_R))
                .rounded_tr(px(TOP_R))
                .overflow_hidden()
                .cursor_pointer()
                // No solid rectangular background on `hero_layer` — when scrolled up past the top
                // arc, an unclipped div bg leaks square corners outside the rounded 21px panel rim.
                .on_hover(cx.listener(|_, hovered: &bool, _, cx| {
                    let mut st = ambient_store().lock();
                    st.hovered = *hovered;
                    if !*hovered {
                        st.target_sheen_x = 0.0;
                        st.target_sheen_y = 0.0;
                    }
                    cx.notify();
                }))
                .on_mouse_move(cx.listener(move |_, ev: &MouseMoveEvent, _, cx| {
                    let (ox, oy, w, h) = hb_move.get();
                    if w > 8.0 && h > 8.0 {
                        let nx = (((f32::from(ev.position.x) - ox) / w) * 2.0 - 1.0).clamp(-1.0, 1.0);
                        let ny = (((f32::from(ev.position.y) - oy) / h) * 2.0 - 1.0).clamp(-1.0, 1.0);
                        let mut st = ambient_store().lock();
                        if !st.hovered
                            || (nx - st.target_sheen_x).abs() > 0.015
                            || (ny - st.target_sheen_y).abs() > 0.015
                        {
                            st.hovered = true;
                            st.target_sheen_x = nx;
                            st.target_sheen_y = ny;
                            cx.notify();
                        }
                    }
                }))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.set_karaoke_mode(true);
                    cx.notify();
                }))
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                        this.open_track_context_menu(tr_ctx.clone(), ev.position);
                        cx.stop_propagation();
                        cx.notify();
                    }),
                );

            // Cover artwork with exact `image_bounds == bounds` (bypasses GPUI's integer UV rounding)
            // + live GPU subpixel UV transform registered for the exact snapped bounds in device pixels.
            if has_cover {
                let paint_fade = eased_fade;
                let prev_for_paint = prev_src.clone();
                let cur_for_paint = cur_src.clone();
                hero_layer = hero_layer.child(
                    div().absolute().inset_0().child(
                        gpui::canvas(
                            move |_, _, _| (),
                            move |bounds, (), window, cx| {
                                let ox = f32::from(bounds.origin.x);
                                let oy = f32::from(bounds.origin.y);
                                let bw = f32::from(bounds.size.width).max(1.0);
                                let bh = f32::from(bounds.size.height).max(1.0);
                                hb_probe.set((ox, oy, bw, bh));

                                let sf = window.scale_factor();
                                let (px_x, px_y, px_w, px_h) = pb_for_cover.get();
                                let clip_ok = px_w >= 120.0 && px_h >= 120.0;
                                // Never overwrite Karaoke's cover UV shader state while Karaoke is active.
                                if !karaoke_is_open {
                                    crate::shader_bridge::set_nimbus_cover_uv_state(
                                        crate::shader_bridge::NimbusCoverUvState {
                                            enabled: ambient_animate,
                                            rect_px: [ox * sf, oy * sf, bw * sf, bh * sf],
                                            scale: uv_scale,
                                            offset_uv: [uv_off_u, uv_off_v],
                                            clip_rect_px: if clip_ok {
                                                [px_x * sf, px_y * sf, px_w * sf, px_h * sf]
                                            } else {
                                                [0.0; 4]
                                            },
                                            clip_radius_px: if clip_ok { TOP_R * sf } else { 0.0 },
                                        },
                                    );
                                }

                                let old_render = if paint_fade < 0.995 {
                                    prev_for_paint
                                        .as_ref()
                                        .and_then(|img| Arc::clone(img).use_render_image(window, cx))
                                } else {
                                    None
                                };
                                let new_render = if paint_fade >= 0.995 {
                                    cur_for_paint
                                        .as_ref()
                                        .and_then(|img| Arc::clone(img).use_render_image(window, cx))
                                } else {
                                    None
                                };

                                window.with_content_mask(Some(ContentMask { bounds }), |window| {
                                    if let Some(old_img) = old_render {
                                        let _ = window.paint_image(
                                            bounds,
                                            bounds,
                                            top_corners,
                                            old_img,
                                            0,
                                            false,
                                        );
                                    }
                                    if let Some(new_img) = new_render {
                                        let _ = window.paint_image(
                                            bounds,
                                            bounds,
                                            top_corners,
                                            new_img,
                                            0,
                                            false,
                                        );
                                    }
                                    if let Some(bg_col) = mask_legacy_bg {
                                        paint_top_corner_spandrels(window, bounds, TOP_R, bg_col);
                                    }
                                });
                            },
                        )
                        .size_full(),
                    ),
                );
                // If crossfading a new track cover, softly blend via GPU element opacity layer
                if eased_fade < 0.995
                    && let Some(ref new_img) = cur_src
                {
                    let new_for_fade = Arc::clone(new_img);
                    hero_layer = hero_layer.child(
                        div().absolute().inset_0().opacity(eased_fade).child(
                            gpui::canvas(
                                move |_, _, _| (),
                                move |bounds, (), window, cx| {
                                    if let Some(render_img) =
                                        Arc::clone(&new_for_fade).use_render_image(window, cx)
                                    {
                                        let _ = window.paint_image(
                                            bounds,
                                            bounds,
                                            top_corners,
                                            render_img,
                                            0,
                                            false,
                                        );
                                    }
                                },
                            )
                            .size_full(),
                        ),
                    );
                }
            } else {
                hero_layer = hero_layer.child(
                    div()
                        .absolute()
                        .inset_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            icon_svg("icons/nimbus.svg")
                                .size(px(58.0))
                                .text_color(pal.text_muted),
                        ),
                );
            }

            // Ultra-subtle natural glass reflection sheen only on cursor hover (no intrusive spotlight).
            // Skip once scrolled into the panel's top rounded corner arc so it never leaks past the rim.
            if sheen_alpha > 0 {
                let pb_for_sheen = Rc::clone(&panel_inner_bounds);
                hero_layer = hero_layer.child(
                    div().absolute().inset_0().child(
                        gpui::canvas(
                            move |_, _, _| (),
                            move |bounds, (), window, _| {
                                let (_, py, _, ph) = pb_for_sheen.get();
                                let scrolled_into_arc =
                                    ph >= 40.0 && f32::from(bounds.origin.y) < py - 0.5;
                                if scrolled_into_arc {
                                    return;
                                }
                                window.paint_quad(quad(
                                    bounds,
                                    top_corners,
                                    linear_gradient(
                                        sheen_angle,
                                        linear_color_stop(
                                            rgba_u8(255, 255, 255, sheen_alpha),
                                            0.0,
                                        ),
                                        linear_color_stop(
                                            rgba_u8(255, 255, 255, 0),
                                            sheen_stop,
                                        ),
                                    ),
                                    0.0,
                                    rgba_u8(0, 0, 0, 0),
                                    Default::default(),
                                ));
                            },
                        )
                        .size_full(),
                    ),
                );
            }

            // Seamless 7-stop ease-in vertical dissolve strictly clipped to the rounded 21px top arc.
            hero_layer = hero_layer
                .child(multi_stop_vertical_fade_rounded(
                    dissolve_rgb,
                    92.0,
                    HERO_H,
                    &[
                        (0.00, 0.00),
                        (0.18, 0.04),
                        (0.36, 0.12),
                        (0.54, 0.28),
                        (0.72, 0.55),
                        (0.88, 0.85),
                        (1.00, 1.00),
                    ],
                    Rc::clone(&panel_inner_bounds),
                    TOP_R,
                ))
                // Title + artist + heart nestled cleanly inside the dissolved lower fade
                .child(
                    div()
                        .absolute()
                        .left_0()
                        .right_0()
                        .bottom(px(10.0))
                        .px(px(16.0))
                        .child(meta_row),
                );

            // Soft ease-out tail directly below the hero dissolving back to translucent panel glass
            scroll_inner = scroll_inner.child(
                div()
                    .relative()
                    .w_full()
                    .flex_shrink_0()
                    .flex()
                    .flex_col()
                    .child(hero_layer)
                    .child(
                        div()
                            .relative()
                            .w_full()
                            .pt(px(8.0))
                            .child(multi_stop_vertical_fade_rounded(
                                dissolve_rgb,
                                0.0,
                                84.0,
                                &[
                                    (0.00, 1.00),
                                    (0.22, 0.72),
                                    (0.46, 0.42),
                                    (0.70, 0.18),
                                    (0.88, 0.06),
                                    (1.00, 0.00),
                                ],
                                Rc::clone(&panel_inner_bounds),
                                TOP_R,
                            ))
                            .child(div().h(px(2.0))),
                    ),
            );
        } else {
            content_col = content_col
                .child(
                    div()
                        .id("np_cover")
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.set_karaoke_mode(true);
                            cx.notify();
                        }))
                        .on_mouse_down(
                            MouseButton::Right,
                            cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                                this.open_track_context_menu(tr_ctx.clone(), ev.position);
                                cx.stop_propagation();
                                cx.notify();
                            }),
                        )
                        .child(artwork_crossfade_box(
                            app.cover_prev_image.clone(),
                            app.cover_cur_image.clone(),
                            app.cover_fade_t,
                            258.0,
                            16.0,
                            pal,
                        )),
                )
                .child(meta_row);
        }

        // Segmented tabs: Текст / Очередь / Похожие
        let np_tab = (app.np_tab as usize).min(2);
        let np_tab_labels = [
            SharedString::from(loc("Lyrics", "Текст")),
            SharedString::from(loc("Queue", "Очередь")),
            SharedString::from(loc("Similar", "Похожие")),
        ];
        let np_tabs = sliding_pill_bar(
            app,
            "np_tabs_seg",
            &np_tab_labels,
            Some(np_tab),
            12.0,
            5.0,
            pal.surface,
            pal.glass_elevated,
            pal,
            false,
            cx,
            |this, idx, cx| {
                this.np_tab = idx as u8;
                if idx == 2
                    && let Some(cur_tr) = this.audio.current_track()
                {
                    let empty_cached = this
                        .hub
                        .related_tracks
                        .get(&cur_tr.id)
                        .is_some_and(|v| v.is_empty());
                    if empty_cached && this.hub.loading_related_for != Some(cur_tr.id) {
                        this.hub.refresh_related_tracks(cur_tr.id);
                    } else if !this.hub.related_tracks.contains_key(&cur_tr.id)
                        && this.hub.loading_related_for != Some(cur_tr.id)
                    {
                        this.hub.request_related_tracks(cur_tr.id);
                    }
                }
                cx.notify();
            },
        );
        content_col = content_col.child(
            div()
                .w_full()
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .child(np_tabs),
        );

        let np_tab_t = crate::views::tab_transition_progress("np_tab_body", np_tab as u64, anim_on);
        let tab_body_col = {
            let outer_content_col = content_col;
            let mut content_col = div()
                .w_full()
                .flex()
                .flex_col()
                .gap(px(10.0))
                .opacity(if anim_on { 0.25 + np_tab_t * 0.75 } else { 1.0 })
                .pt(px(if anim_on { (1.0 - np_tab_t) * 8.0 } else { 0.0 }));

        match np_tab {
            0 => {
                // Tab 0: Whisper-tinted fixed-height Lyrics preview card (strictly guarded by `lyr.track_id == tr.id`)
                let lyrics_alpha_u8 = if pal.is_light { 12u8 } else { 15u8 };
                let lyrics_bg = rgba_u8(acc[0], acc[1], acc[2], lyrics_alpha_u8);
                const LYR_VP_H: f32 = 172.0;
                const LYR_CENTER_Y: f32 = 68.0;
                const LYR_LINE_GAP: f32 = 10.0;
                const LYR_FONT_SZ: f32 = 13.5;
                const LYR_INNER_W: f32 = 228.0;
                let mut lyr_vp = div()
                    .relative()
                    .w_full()
                    .h(px(LYR_VP_H))
                    .overflow_hidden();

                if let Some(ref lyr) = app.hub.current_lyrics
                    && lyr.track_id == tr.id
                {
                    if !lyr.synced.is_empty() {
                        let count = lyr.synced.len();
                        let target_idx = lyr
                            .synced
                            .iter()
                            .rposition(|l| {
                                snap.position_secs
                                    + lyr.offset_secs
                                    + rc_core::lyrics::LYRIC_LEAD_IN_SECS
                                    >= l.time_secs
                            })
                            .unwrap_or(0);
                        let cursor = lyr.playback_cursor(snap.position_secs, snap.duration_secs);
                        let active_word_sync: Option<(usize, Vec<f32>)> = match cursor {
                            Some(rc_core::lyrics::LyricCursor::ActiveLine {
                                idx,
                                word_fills,
                                ..
                            }) if lyr
                                .synced
                                .get(idx)
                                .is_some_and(|l| !l.words.is_empty())
                                && !word_fills.is_empty() =>
                            {
                                Some((idx, word_fills))
                            }
                            _ => None,
                        };
                        let display_pos = app
                            .lyrics_display_pos
                            .clamp(0.0, count.saturating_sub(1) as f32);

                        let lo_idx = display_pos.floor() as usize;
                        let hi_idx = (lo_idx + 1).min(count.saturating_sub(1));
                        let frac = (display_pos - lo_idx as f32).clamp(0.0, 1.0);

                        let win_start = lo_idx.saturating_sub(3);
                        let win_end = (hi_idx + 6).min(count);
                        let w_bucket = (LYR_INNER_W as u32) / 8;
                        let f_key = (LYR_FONT_SZ * 10.0) as u32;
                        let tid = lyr.track_id;

                        // Measure cumulative Y strictly over non-empty lines with constant LYR_LINE_GAP
                        // so empty LRC entries never create blank holes, and actual GPUI-measured
                        // heights center the active line with subpixel accuracy.
                        let mut tops: Vec<f32> = Vec::with_capacity(win_end - win_start);
                        let mut heights: Vec<f32> = Vec::with_capacity(win_end - win_start);
                        let mut cursor_y = 0.0_f32;
                        for (idx, line) in lyr.synced.iter().enumerate().take(win_end).skip(win_start) {
                            let text = line.text.trim();
                            if text.is_empty() {
                                tops.push(cursor_y);
                                heights.push(0.0);
                                continue;
                            }
                            let h = cached_lyric_height(preview_height_cache(), tid, w_bucket, f_key, idx)
                                .unwrap_or_else(|| {
                                    estimate_lyric_line_height(text, LYR_INNER_W, LYR_FONT_SZ, 1.30)
                                });
                            tops.push(cursor_y);
                            heights.push(h);
                            cursor_y += h + LYR_LINE_GAP;
                        }
                        let lo_rel = lo_idx - win_start;
                        let hi_rel = hi_idx - win_start;
                        let lo_center = tops[lo_rel] + heights[lo_rel] * 0.5;
                        let hi_center = tops[hi_rel] + heights[hi_rel] * 0.5;
                        let raw_camera_y = lo_center + (hi_center - lo_center) * frac;
                        // Keep line 0 cleanly docked right beneath the header at the start of a track.
                        let camera_y = if win_start == 0 {
                            raw_camera_y.max(LYR_CENTER_Y - 12.0)
                        } else {
                            raw_camera_y
                        };
                        let win_top_y = LYR_CENTER_Y - camera_y;

                        // Single real flexbox column guarantees exact uniform LYR_LINE_GAP between
                        // every adjacent lyric line (zero accidental holes or collisions, EVER).
                        let mut stack = div()
                            .absolute()
                            .left_0()
                            .right_0()
                            .top(px(win_top_y))
                            .w_full()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(LYR_LINE_GAP));

                        for (rel, idx) in (win_start..win_end).enumerate() {
                            let text = lyr.synced[idx].text.trim();
                            if text.is_empty() {
                                continue;
                            }
                            let y_top = win_top_y + tops[rel];
                            let y_bot = y_top + heights[rel];
                            let is_focus = idx == target_idx;
                            let top_fade = if win_start == 0 && y_top >= 2.0 {
                                1.0
                            } else {
                                ((y_bot - 2.0) / 36.0).clamp(0.0, 1.0)
                            };
                            let bottom_fade = ((LYR_VP_H - y_top - 2.0) / 42.0).clamp(0.0, 1.0);
                            let edge_fade = top_fade.min(bottom_fade);
                            let opacity = if is_focus {
                                (0.45 + 0.55 * edge_fade).clamp(0.20, 1.0)
                            } else {
                                (0.52 * edge_fade).clamp(0.0, 0.52)
                            };
                            let main_col = if is_focus {
                                pal.text_primary
                            } else {
                                pal.text_secondary
                            };
                            let adlib_col = if is_focus {
                                rgba_u8(
                                    pal.accent_rgb[0].saturating_add(45),
                                    pal.accent_rgb[1].saturating_add(45),
                                    pal.accent_rgb[2].saturating_add(45),
                                    225,
                                )
                            } else {
                                pal.text_muted
                            };
                            let word_fills = active_word_sync
                                .as_ref()
                                .filter(|(aidx, _)| *aidx == idx)
                                .map(|(_, wf)| wf.as_slice());
                            let line_el = if word_fills.is_some() {
                                render_karaoke_word_sync_line(
                                    text,
                                    word_fills,
                                    main_col,
                                    adlib_col,
                                    is_focus,
                                    LYR_FONT_SZ,
                                    pal.is_light,
                                )
                            } else {
                                // Keep weight constant on line-only LRC so focus shifts purely via opacity & color.
                                render_lyric_line_with_adlibs(
                                    text,
                                    main_col,
                                    adlib_col,
                                    false,
                                    LYR_FONT_SZ,
                                )
                            };
                            stack = stack.child(
                                div()
                                    .relative()
                                    .w_full()
                                    .min_w_0()
                                    .opacity(opacity)
                                    .child(
                                        div().absolute().inset_0().child(
                                            gpui::canvas(
                                                move |_, _, _| (),
                                                move |bounds, (), _, _| {
                                                    store_lyric_height(
                                                        preview_height_cache(),
                                                        tid,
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
                                    .child(line_el),
                            );
                        }
                        // Fade lines purely via text opacity (no mismatched dark overlay strips over translucent card).
                        lyr_vp = lyr_vp.child(stack);
                    } else if let Some(ref plain) = lyr.plain {
                        let mut col = div()
                            .w_full()
                            .min_w_0()
                            .pt(px(4.0))
                            .pb(px(16.0))
                            .flex()
                            .flex_col()
                            .gap(px(8.0));
                        for (li, line) in plain
                            .lines()
                            .filter(|l| !l.trim().is_empty())
                            .take(8)
                            .enumerate()
                        {
                            let line_op = if li < 4 {
                                0.85
                            } else {
                                (0.85 - (li - 3) as f32 * 0.16).clamp(0.18, 0.85)
                            };
                            col = col.child(
                                div().opacity(line_op).child(render_lyric_line_with_adlibs(
                                    line.trim(),
                                    pal.text_secondary,
                                    pal.text_muted,
                                    false,
                                    13.0,
                                )),
                            );
                        }
                        lyr_vp = lyr_vp.child(col);
                    } else {
                        lyr_vp = lyr_vp.flex().items_center().justify_center().child(
                            div()
                                .text_xs()
                                .text_color(pal.text_secondary)
                                .child(loc("Lyrics not found", "Текст не найден")),
                        );
                    }
                } else {
                    lyr_vp = lyr_vp.flex().items_center().justify_center().child(
                        div()
                            .text_xs()
                            .text_color(pal.text_secondary)
                            .child(if app.hub.lyrics_loading {
                                loc("Searching lyrics…", "Поиск текста…")
                            } else {
                                loc("Open Karaoke", "Нажми, чтобы открыть Караоке")
                            }),
                    );
                }

                content_col = content_col.child(
                    div()
                        .id("np_lyrics_card")
                        .flex_shrink_0()
                        .p(px(14.0))
                        .rounded(px(16.0))
                        .bg(lyrics_bg)
                        .border_1()
                        .border_color(pal.border)
                        .cursor_pointer()
                        .hover(|s| s.border_color(rgba_u8(acc[0], acc[1], acc[2], 70)))
                        .flex()
                        .flex_col()
                        .gap(px(6.0))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.set_karaoke_mode(true);
                            cx.notify();
                        }))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .text_xs()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(pal.text_primary)
                                        .child(loc("Lyrics · Karaoke", "Предпросмотр текста")),
                                )
                                .child(
                                    icon_svg("icons/lyrics.svg")
                                        .size(px(12.5))
                                        .text_color(pal.text_secondary),
                                ),
                        )
                        .child(lyr_vp),
                );

                // About artist card with circular 42x42 avatar (rock-solid vertical position!)
                content_col = content_col.child(
                    div()
                        .id("np_artist_card")
                        .flex_shrink_0()
                        .p(px(12.0))
                        .rounded(px(16.0))
                        .bg(pal.surface)
                        .border_1()
                        .border_color(pal.border)
                        .cursor_pointer()
                        .hover(|s| s.bg(pal.surface_hover))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(10.0))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.hub.open_artist(artist_id);
                            cx.notify();
                        }))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .items_center()
                                .gap(px(10.0))
                                .child(artwork_box(artist_av, 42.0, 21.0, pal))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .overflow_hidden()
                                        .flex()
                                        .flex_col()
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(pal.text_secondary)
                                                .child(loc("About artist", "Об исполнителе")),
                                        )
                                        .child(
                                            div()
                                                .w_full()
                                                .text_sm()
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(pal.text_primary)
                                                .whitespace_nowrap()
                                                .overflow_hidden()
                                                .truncate()
                                                .child(artist_name),
                                        ),
                                ),
                        )
                        .child(
                            icon_svg("icons/forward.svg")
                                .size(px(14.0))
                                .text_color(pal.text_secondary),
                        ),
                );

                // Similar vibe next (queues 5 similar tracks without interrupting current playback!)
                let vibe_hkey = hover_key_str("np_similar_vibe");
                let vibe_ht = hover_progress(vibe_hkey, 140.0, anim_on);
                content_col = content_col.child(
                    div()
                        .id("np_similar_vibe")
                        .h(px(36.0))
                        .flex_shrink_0()
                        .rounded(px(999.0))
                        .bg(lerp_rgba(pal.surface, pal.surface_hover, vibe_ht))
                        .border_1()
                        .border_color(pal.border)
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .justify_center()
                        .gap(px(7.0))
                        .on_hover(cx.listener(move |_, hovered: &bool, _, cx| {
                            set_hover_state(vibe_hkey, *hovered);
                            cx.notify();
                        }))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let a = this.audio.clone();
                            this.hub.queue_similar_vibe(tr_vibe.clone(), a);
                            cx.notify();
                        }))
                        .child(icon_svg("icons/sparkle.svg").size(px(14.0 + vibe_ht * 0.8)).text_color(pal.accent))
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(pal.text_primary)
                                .child(loc("Similar vibe next", "Похожий вайб далее")),
                        ),
                );
            }
            1 => {
                // Tab 1: Очередь (unified server queue in Jam, local queue with Drag & Drop otherwise)
                let jam_room_opt = app.hub.jam_room.clone();
                let in_jam = jam_room_opt.is_some();
                let is_jam_host = app.hub.jam_is_host();
                let can_edit_q = !in_jam || is_jam_host;
                let jam_tracks: Vec<rc_core::Track> = jam_room_opt
                    .as_ref()
                    .map(|r| r.queue.iter().map(rc_core::JamTrack::to_stub_track).collect())
                    .unwrap_or_default();
                let jam_added_by: Vec<Option<String>> = jam_room_opt
                    .as_ref()
                    .map(|r| r.queue.iter().map(|t| t.added_by_name.clone()).collect())
                    .unwrap_or_default();

                let upcoming_start = if in_jam {
                    0
                } else {
                    (snap.queue_index + 1).min(snap.queue.len())
                };
                let source_len = if in_jam {
                    jam_tracks.len()
                } else {
                    snap.queue.len()
                };
                let upcoming_total = source_len.saturating_sub(upcoming_start);
                let drag_from = app.queue_drag_from;
                let drag_over = app.queue_drag_over;

                let q_origin = if in_jam {
                    None
                } else {
                    snap.queue_origin.clone()
                };
                let q_header = div()
                    .w_full()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(6.0))
                    .child(
                        div()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.text_secondary)
                                    .child(if in_jam {
                                        format!("{} · {upcoming_total}", loc("Jam queue", "Очередь Jam"))
                                    } else {
                                        format!("{} · {upcoming_total}", loc("Up next", "Далее"))
                                    }),
                            )
                            .children(q_origin.clone().map(|orig| {
                                div()
                                    .min_w_0()
                                    .max_w(px(140.0))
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
                                    .overflow_hidden()
                                    .truncate()
                                    .child(orig)
                            })),
                    )
                    .children((upcoming_total > 0 && can_edit_q).then(|| {
                        let clr_hkey = hover_key_str("np_q_clear");
                        let clr_ht = hover_progress(clr_hkey, 140.0, anim_on);
                        div()
                            .id("np_q_clear")
                            .px(px(10.0))
                            .py(px(4.0))
                            .rounded(px(999.0))
                            .bg(lerp_rgba(pal.surface, pal.surface_hover, clr_ht))
                            .border_1()
                            .border_color(pal.border)
                            .text_size(px(11.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(lerp_rgba(pal.text_secondary, pal.text_primary, clr_ht))
                            .cursor_pointer()
                            .on_hover(cx.listener(move |_, hovered: &bool, _, cx| {
                                set_hover_state(clr_hkey, *hovered);
                                cx.notify();
                            }))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.player_clear_upcoming_queue();
                                cx.notify();
                            }))
                            .child(loc("Clear", "Очистить"))
                    }));

                content_col = content_col.child(q_header);

                if upcoming_total == 0 {
                    content_col = content_col.child(
                        div()
                            .w_full()
                            .py(px(28.0))
                            .rounded(px(16.0))
                            .bg(pal.surface)
                            .border_1()
                            .border_color(pal.border)
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_xs()
                            .text_color(pal.text_secondary)
                            .child(if in_jam {
                                loc("Shared queue is empty", "Общая очередь Jam пуста")
                            } else {
                                loc("Queue is empty", "Очередь пуста")
                            }),
                    );
                } else {
                    let render_limit = 40usize;
                    let q_end = (upcoming_start + render_limit).min(source_len);
                    let mut q_list = div().w_full().flex().flex_col().gap(px(5.0));

                    for idx in upcoming_start..q_end {
                        let item = if in_jam {
                            &jam_tracks[idx]
                        } else {
                            &snap.queue[idx]
                        };
                        let item_tid = item.id;
                        let added_by = if in_jam {
                            jam_added_by.get(idx).and_then(|s| s.clone())
                        } else {
                            let base = q_origin.as_deref();
                            snap.queue_sources
                                .get(idx)
                                .and_then(|s| s.as_deref())
                                .filter(|src| Some(*src) != base)
                                .map(str::to_owned)
                        };
                        let q_art = app
                            .images
                            .get_or_load(item.small_artwork_url().as_deref().unwrap_or(""));
                        let q_artist_id = item.user.id;
                        let q_artist_name = if let Some(who) = added_by {
                            format!("{} · {}", item.user.display_name(), who)
                        } else {
                            item.user.display_name().to_string()
                        };
                        let unavailable = !in_jam && snap.is_track_unavailable(item.id);
                        let is_dragged = can_edit_q && drag_from == Some(idx);
                        let is_target = can_edit_q
                            && drag_from.is_some()
                            && drag_over == Some(idx)
                            && drag_from != Some(idx);
                        let drop_below = drag_from.is_some_and(|f| f < idx);

                        let grip_col = if is_dragged {
                            pal.accent
                        } else {
                            pal.text_muted
                        };

                        let mut row = div()
                            .id(("np_q_row", idx))
                            .relative()
                            .w_full()
                            .p(px(6.0))
                            .rounded(px(12.0))
                            .bg(if is_dragged {
                                pal.accent_soft
                            } else {
                                pal.surface
                            })
                            .border_1()
                            .border_color(if is_dragged {
                                pal.accent
                            } else {
                                pal.border
                            })
                            .opacity(if is_dragged {
                                0.55
                            } else if unavailable {
                                0.48
                            } else {
                                1.0
                            })
                            .flex()
                            .items_center()
                            .gap(px(7.0))
                            .cursor_pointer()
                            .hover(|s| s.bg(pal.surface_hover))
                            .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                                if can_edit_q
                                    && *hovered
                                    && this.queue_drag_from.is_some()
                                    && this.queue_drag_over != Some(idx)
                                {
                                    this.queue_drag_over = Some(idx);
                                    cx.notify();
                                }
                            }))
                            .on_mouse_move(cx.listener(move |this, _, _, cx| {
                                if can_edit_q
                                    && this.queue_drag_from.is_some()
                                    && this.queue_drag_over != Some(idx)
                                {
                                    this.queue_drag_over = Some(idx);
                                    cx.notify();
                                }
                            }))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if this.queue_drag_from.is_none() {
                                    this.player_jump_to_queue_index(idx, Some(item_tid));
                                    cx.notify();
                                }
                            }));

                        // Crisp 2px accent drop-indicator bar above or below target row
                        if is_target {
                            let mut bar = div()
                                .absolute()
                                .left(px(6.0))
                                .right(px(6.0))
                                .h(px(2.0))
                                .rounded(px(1.0))
                                .bg(pal.accent);
                            if drop_below {
                                bar = bar.bottom(px(-3.0));
                            } else {
                                bar = bar.top(px(-3.0));
                            }
                            row = row.child(bar);
                        }

                        if can_edit_q {
                            // Minimalist 2-line drag grip handle
                            row = row.child(
                                div()
                                    .id(("np_q_grip", idx))
                                    .flex_shrink_0()
                                    .w(px(16.0))
                                    .h(px(32.0))
                                    .flex()
                                    .flex_col()
                                    .items_center()
                                    .justify_center()
                                    .gap(px(3.5))
                                    .cursor_pointer()
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(move |this, _, _, cx| {
                                            this.queue_drag_from = Some(idx);
                                            this.queue_drag_over = Some(idx);
                                            cx.stop_propagation();
                                            cx.notify();
                                        }),
                                    )
                                    .on_click(|_, _, cx| {
                                        cx.stop_propagation();
                                    })
                                    .child(
                                        div()
                                            .w(px(10.0))
                                            .h(px(1.5))
                                            .rounded(px(1.0))
                                            .bg(grip_col),
                                    )
                                    .child(
                                        div()
                                            .w(px(10.0))
                                            .h(px(1.5))
                                            .rounded(px(1.0))
                                            .bg(grip_col),
                                    ),
                            );
                        }

                        row = row
                            .child(artwork_box(q_art, 36.0, 8.0, pal))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .flex()
                                    .flex_col()
                                    .child(
                                        div()
                                            .w_full()
                                            .flex()
                                            .items_center()
                                            .gap(px(5.0))
                                            .overflow_hidden()
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .text_xs()
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(pal.text_primary)
                                                    .whitespace_nowrap()
                                                    .overflow_hidden()
                                                    .truncate()
                                                    .child(item.title.clone()),
                                            )
                                            .children(unavailable.then(|| {
                                                div()
                                                    .flex_shrink_0()
                                                    .px(px(5.0))
                                                    .py(px(1.0))
                                                    .rounded(px(5.0))
                                                    .bg(pal.glass_elevated)
                                                    .border_1()
                                                    .border_color(pal.border)
                                                    .text_size(px(9.5))
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(pal.text_muted)
                                                    .child(loc("N/A", "Недост."))
                                            })),
                                    )
                                    .child(
                                        div()
                                            .w_full()
                                            .min_w_0()
                                            .flex()
                                            .items_center()
                                            .child(crate::views::artist_name_link(
                                                ("np_q_artist", idx),
                                                crate::views::hover_key("np_q_artist", idx),
                                                q_artist_name,
                                                q_artist_id,
                                                11.0,
                                                FontWeight::NORMAL,
                                                pal.text_secondary,
                                                pal.text_primary,
                                                pal,
                                                app.hub.prefs.animations_enabled
                                                    && !app.hub.prefs.performance_profile.is_lite(),
                                                cx,
                                            )),
                                    ),
                            );

                        if can_edit_q {
                            row = row.child(
                                div()
                                    .id(("np_q_rm", idx))
                                    .flex_shrink_0()
                                    .w(px(22.0))
                                    .h(px(22.0))
                                    .rounded(px(11.0))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor_pointer()
                                    .hover(|s| s.bg(pal.glass_elevated))
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation();
                                    })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.player_remove_from_queue(idx, Some(item_tid));
                                        cx.stop_propagation();
                                        cx.notify();
                                    }))
                                    .child(
                                        icon_svg("icons/close.svg")
                                            .size(px(11.0))
                                            .text_color(pal.text_muted),
                                    ),
                            );
                        }

                        q_list = q_list.child(row);
                    }

                    if upcoming_total > render_limit {
                        q_list = q_list.child(
                            div()
                                .w_full()
                                .py(px(6.0))
                                .flex()
                                .justify_center()
                                .text_size(px(11.0))
                                .text_color(pal.text_muted)
                                .child(format!(
                                    "+{} {}",
                                    upcoming_total - render_limit,
                                    loc("more", "ещё")
                                )),
                        );
                    }

                    content_col = content_col.child(q_list);
                }
            }
            _ => {
                // Tab 2: Похожие (related tracks + auto-load + retry on empty cache)
                let cur_tid = tr.id;
                if !app.hub.related_tracks.contains_key(&cur_tid)
                    && app.hub.loading_related_for != Some(cur_tid)
                {
                    app.hub.request_related_tracks(cur_tid);
                }

                let sim_top_hkey = hover_key_str("np_sim_vibe_top");
                let sim_top_ht = hover_progress(sim_top_hkey, 140.0, anim_on);
                let sim_top_border = lerp_rgba(
                    rgba_u8(acc[0], acc[1], acc[2], 120),
                    pal.accent,
                    sim_top_ht,
                );
                content_col = content_col.child(
                    div()
                        .id("np_sim_vibe_top")
                        .h(px(34.0))
                        .flex_shrink_0()
                        .rounded(px(999.0))
                        .bg(lerp_rgba(
                            pal.accent_soft,
                            rgba_u8(acc[0], acc[1], acc[2], if pal.is_light { 86 } else { 72 }),
                            sim_top_ht,
                        ))
                        .border_1()
                        .border_color(sim_top_border)
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .justify_center()
                        .gap(px(7.0))
                        .on_hover(cx.listener(move |_, hovered: &bool, _, cx| {
                            set_hover_state(sim_top_hkey, *hovered);
                            cx.notify();
                        }))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let a = this.audio.clone();
                            this.hub.queue_similar_vibe(tr_vibe.clone(), a);
                            cx.notify();
                        }))
                        .child(icon_svg("icons/sparkle.svg").size(px(13.0 + sim_top_ht * 0.8)).text_color(pal.accent))
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(pal.accent)
                                .child(loc("Similar vibe next", "Похожий вайб далее")),
                        ),
                );

                let cached_sim = app.hub.related_tracks.get(&cur_tid).cloned();
                let is_loading_sim = app.hub.loading_related_for == Some(cur_tid);

                if is_loading_sim && cached_sim.as_ref().is_none_or(|v| v.is_empty()) {
                    content_col = content_col.child(
                        div()
                            .w_full()
                            .py(px(28.0))
                            .rounded(px(16.0))
                            .bg(pal.surface)
                            .border_1()
                            .border_color(pal.border)
                            .flex()
                            .flex_col()
                            .items_center()
                            .justify_center()
                            .gap(px(6.0))
                            .text_xs()
                            .text_color(pal.text_secondary)
                            .child(loc("Loading similar tracks…", "Загрузка похожих…")),
                    );
                } else if let Some(sim_list) = cached_sim.filter(|v| !v.is_empty()) {
                        let shown = sim_list.len().min(20);
                        let mut s_col = div().w_full().flex().flex_col().gap(px(5.0));
                        for i in 0..shown {
                            let sim_tr = &sim_list[i];
                            let s_art = app
                                .images
                                .get_or_load(sim_tr.small_artwork_url().as_deref().unwrap_or(""));
                            let list_play = sim_list.clone();
                            let tr_enqueue = sim_tr.clone();
                            let enq_title = sim_tr.title.clone();

                            s_col = s_col.child(
                                div()
                                    .id(("np_sim_row", i))
                                    .w_full()
                                    .p(px(6.0))
                                    .rounded(px(12.0))
                                    .bg(pal.surface)
                                    .border_1()
                                    .border_color(pal.border)
                                    .flex()
                                    .items_center()
                                    .gap(px(8.0))
                                    .cursor_pointer()
                                    .hover(|s| s.bg(pal.surface_hover))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.player_play_queue(list_play.clone(), i);
                                        cx.notify();
                                    }))
                                    .child(artwork_box(s_art, 36.0, 8.0, pal))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .overflow_hidden()
                                            .flex()
                                            .flex_col()
                                            .child(
                                                div()
                                                    .w_full()
                                                    .text_xs()
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(pal.text_primary)
                                                    .whitespace_nowrap()
                                                    .overflow_hidden()
                                                    .truncate()
                                                    .child(sim_tr.title.clone()),
                                            )
                                            .child(
                                                div()
                                                    .w_full()
                                                    .text_size(px(11.0))
                                                    .text_color(pal.text_secondary)
                                                    .whitespace_nowrap()
                                                    .overflow_hidden()
                                                    .truncate()
                                                    .child(sim_tr.user.display_name().to_string()),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .id(("np_sim_add", i))
                                            .flex_shrink_0()
                                            .w(px(24.0))
                                            .h(px(24.0))
                                            .rounded(px(12.0))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .cursor_pointer()
                                            .hover(|s| s.bg(pal.glass_elevated))
                                            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                                cx.stop_propagation();
                                            })
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.player_enqueue_next(tr_enqueue.clone());
                                                let _ = &enq_title;
                                                cx.stop_propagation();
                                                cx.notify();
                                            }))
                                            .child(
                                                icon_svg("icons/plus.svg")
                                                    .size(px(12.5))
                                                    .text_color(pal.text_secondary),
                                            ),
                                    ),
                            );
                        }
                        content_col = content_col.child(s_col);
                } else {
                    let retry_hkey = hover_key_str("np_sim_retry");
                    let retry_ht = hover_progress(retry_hkey, 140.0, anim_on);
                    content_col = content_col.child(
                        div()
                            .w_full()
                            .py(px(24.0))
                            .px(px(14.0))
                            .rounded(px(16.0))
                            .bg(pal.surface)
                            .border_1()
                            .border_color(pal.border)
                            .flex()
                            .flex_col()
                            .items_center()
                            .justify_center()
                            .gap(px(10.0))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(pal.text_secondary)
                                    .child(loc("No similar tracks found", "Похожие треки не найдены")),
                            )
                            .child(
                                div()
                                    .id("np_sim_retry")
                                    .px(px(12.0))
                                    .py(px(5.0))
                                    .rounded(px(999.0))
                                    .bg(lerp_rgba(pal.surface_hover, pal.glass_elevated, retry_ht))
                                    .border_1()
                                    .border_color(pal.border)
                                    .text_size(px(11.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(lerp_rgba(pal.text_secondary, pal.text_primary, retry_ht))
                                    .cursor_pointer()
                                    .on_hover(cx.listener(move |_, hovered: &bool, _, cx| {
                                        set_hover_state(retry_hkey, *hovered);
                                        cx.notify();
                                    }))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.hub.related_tracks.remove(&cur_tid);
                                        this.hub.request_related_tracks(cur_tid);
                                        cx.notify();
                                    }))
                                    .child(loc("Retry", "Обновить")),
                            ),
                    );
                }
            }
        }
            outer_content_col.child(content_col)
        };
        content_col = tab_body_col;
    }

    scroll_inner = scroll_inner.child(content_col);
    let scroll_body = scroll_body.child(scroll_inner);
    if ambient_on {
        let top_corners = Corners {
            top_left: px(21.0),
            top_right: px(21.0),
            bottom_left: px(0.0),
            bottom_right: px(0.0),
        };
        let bot_corners = Corners {
            top_left: px(0.0),
            top_right: px(0.0),
            bottom_left: px(21.0),
            bottom_right: px(21.0),
        };
        let dissolve_rgb = mix_rgb_u8(
            rgba_to_rgb_u8(pal.bg),
            rgba_to_rgb_u8(pal.glass),
            pal.glass.a.clamp(0.0, 1.0),
        );
        // Pinned top dark gradient scrim behind "Сейчас играет" and top buttons so white text/icons
        // remain crisply legible over solid white covers (`ihatelove`, `Abu Dhaby Ba6y`), B&W artwork,
        // and while scrolled in BOTH Dark and Light themes.
        let scroll_y = f32::from(np_scroll_h.offset().y);
        let header_solid_t = ((-scroll_y) / 28.0).clamp(0.0, 1.0);
        let hdr_rgb = rc_ui_core::theme::adaptive_tint_rgb(12, pal.accent_rgb, 0.08, None);
        let hdr_top_col = rgba_u8(
            hdr_rgb[0],
            hdr_rgb[1],
            hdr_rgb[2],
            (184.0 + (228.0 - 184.0) * header_solid_t).round() as u8,
        );
        let hdr_bot_col = rgba_u8(
            hdr_rgb[0],
            hdr_rgb[1],
            hdr_rgb[2],
            (138.0 * header_solid_t).round() as u8,
        );
        let hdr_tail_col = rgba_u8(
            hdr_rgb[0],
            hdr_rgb[1],
            hdr_rgb[2],
            (138.0 * header_solid_t).round() as u8,
        );
        let pb_probe = Rc::clone(&panel_inner_bounds);
        panel = panel
            .child(
                div()
                    .relative()
                    .size_full()
                    .rounded(px(21.0))
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    // Measure exact inner rounded panel bounds FIRST so `hero_layer` SDF-clips the
                    // cover sprite against the panel's 21px rounded corners on every scroll frame.
                    .child(
                        div().absolute().inset_0().child(
                            gpui::canvas(
                                move |_, _, _| (),
                                move |bounds, (), _, _| {
                                    pb_probe.set((
                                        f32::from(bounds.origin.x),
                                        f32::from(bounds.origin.y),
                                        f32::from(bounds.size.width),
                                        f32::from(bounds.size.height),
                                    ));
                                },
                            )
                            .size_full(),
                        ),
                    )
                    .child(scroll_body)
                    // Soft bottom fade keeps scrolled cards gracefully tucked inside the 21px rounded bottom frame.
                    .child(
                        div()
                            .absolute()
                            .bottom_0()
                            .left_0()
                            .right_0()
                            .h(px(20.0))
                            .child(
                                gpui::canvas(
                                    move |_, _, _| (),
                                    move |bounds, (), window, _| {
                                        window.paint_quad(quad(
                                            bounds,
                                            bot_corners,
                                            linear_gradient(
                                                180.0,
                                                linear_color_stop(rgba_u8(dissolve_rgb[0], dissolve_rgb[1], dissolve_rgb[2], 0), 0.0),
                                                linear_color_stop(rgba_u8(dissolve_rgb[0], dissolve_rgb[1], dissolve_rgb[2], 215), 1.0),
                                            ),
                                            0.0,
                                            rgba_u8(0, 0, 0, 0),
                                            Default::default(),
                                        ));
                                    },
                                )
                                .size_full(),
                            ),
                    )
                    // Pinned rounded top dark scrim (~rgba(10,12,18,0.72) -> transparent over 64px)
                    .child(
                        div()
                            .absolute()
                            .top_0()
                            .left_0()
                            .right_0()
                            .h(px(64.0))
                            .child(
                                gpui::canvas(
                                    move |_, _, _| (),
                                    move |bounds, (), window, _| {
                                        window.paint_quad(quad(
                                            bounds,
                                            top_corners,
                                            linear_gradient(
                                                180.0,
                                                linear_color_stop(hdr_top_col, 0.0),
                                                linear_color_stop(hdr_bot_col, 1.0),
                                            ),
                                            0.0,
                                            rgba_u8(0, 0, 0, 0),
                                            Default::default(),
                                        ));
                                    },
                                )
                                .size_full(),
                            ),
                    )
                    // Smooth downward fade below the pinned header when scrolled so cover melts underneath cleanly.
                    .children((header_solid_t > 0.02).then(|| {
                        div()
                            .absolute()
                            .top(px(64.0))
                            .left_0()
                            .right_0()
                            .h(px(22.0))
                            .bg(linear_gradient(
                                180.0,
                                linear_color_stop(hdr_tail_col, 0.0),
                                linear_color_stop(rgba_u8(dissolve_rgb[0], dissolve_rgb[1], dissolve_rgb[2], 0), 1.0),
                            ))
                    }))
                    // Explicitly sized header row so title & buttons are never clipped at top edge
                    .child(
                        div()
                            .absolute()
                            .top_0()
                            .left_0()
                            .right_0()
                            .h(px(52.0))
                            .px(px(16.0))
                            .pt(px(13.0))
                            .pb(px(9.0))
                            .flex()
                            .items_center()
                            .child(header_row),
                    ),
            )
            // 1px rounded panel rim drawn strictly ON TOP so zero cover pixels ever touch/escape it
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .rounded(px(22.0))
                    .border_1()
                    .border_color(pal.glass_rim),
            );
    } else {
        panel = panel.child(header_row).child(scroll_body);
    }
    // Outer padding wrapper guarantees the glass panel clears topbar/scrim and bottom dock cleanly
    div()
        .w(px(316.0))
        .h_full()
        .flex_shrink_0()
        .px(px(12.0))
        .pt(px(72.0))
        .pb(px(104.0))
        .flex()
        .child(panel)
        .into_any_element()
}

/// Bold architectural Floating Stage Deck — single-baseline hardware console with a
/// full-width top progress rail (tooltip floats cleanly in open air above the deck, zero overlap!),
/// sculptural luminous Play key, unified recessed tool capsule, and live cover-reactive glass.
pub fn render_bottom_player(
    app: &mut NimbusGpuiApp,
    snap: &PlaybackSnapshot,
    pal: &GpuiPalette,
    cx: &mut Context<NimbusGpuiApp>,
) -> AnyElement {
    let cur = snap.current_track.clone();
    let art = app.images.get_or_load_current_track(
        cur.as_ref()
            .and_then(|t| t.best_artwork_url().or_else(|| t.small_artwork_url()))
            .as_deref(),
    );
    let playing = snap.state.is_active();
    let is_loading = snap.state == rc_audio::PlayState::Loading;
    let transp = rgba_u8(0, 0, 0, 0);
    let anim_on = app.hub.prefs.animations_enabled && !app.hub.prefs.performance_profile.is_lite();
    let prog = if snap.duration_secs > 0.1 {
        (snap.position_secs / snap.duration_secs).clamp(0.0, 1.0) as f32
    } else {
        0.0
    };
    let display_pos = if is_loading && snap.position_secs <= 0.001 {
        0.0
    } else {
        snap.position_secs
    };
    let display_prog = if is_loading && prog <= 0.001 { 0.0 } else { prog };
    let buf_frac = if is_loading {
        0.0
    } else {
        snap.buffered_fraction.clamp(0.0, 1.0)
    };
    let jam_guest_locked = app.hub.jam_is_guest();
    let jam_local_paused = jam_guest_locked && app.hub.jam_local_paused;

    let win_w = app.viewport_size[0];
    let compact = win_w < 980.0;
    let show_timestamps = win_w >= 860.0;
    let vol_w = if win_w < 920.0 {
        50.0
    } else if win_w < 1100.0 {
        64.0
    } else {
        76.0
    };

    let acc = pal.accent_rgb;
    let glass = crate::theme::chrome_glass(pal, 1.0);
    let deck_h = 66.0;
    let deck_r = 20.0;
    let cover_rim = if pal.is_light {
        rgba_u8(15, 23, 42, 26)
    } else {
        rgba_u8(255, 255, 255, 34)
    };

    // 1. LEFT WING: Framed cover art + track metadata + quiet Like & Add actions
    let mut left = div()
        .flex_1()
        .min_w_0()
        .pr(px(12.0))
        .flex()
        .items_center()
        .gap(px(if compact { 8.0 } else { 11.0 }));

    left = left.child(
        div()
            .id("pl_cover_karaoke")
            .flex_shrink_0()
            .p(px(1.0))
            .rounded(px(11.0))
            .border_1()
            .border_color(cover_rim)
            .shadow(vec![gpui::BoxShadow {
                color: rgba_u8(0, 0, 0, if pal.is_light { 26 } else { 96 }).into(),
                offset: gpui::point(px(0.0), px(3.0)),
                blur_radius: px(8.0),
                spread_radius: px(0.0),
                inset: false,
            }])
            .cursor_pointer()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(|this, _, _, cx| {
                this.set_karaoke_mode(true);
                cx.stop_propagation();
                cx.notify();
            }))
            .child(artwork_box(art, 42.0, 9.5, pal)),
    );

    if let Some(ref tr) = cur {
        let tr_open = tr.clone();
        let tr_like = tr.clone();
        let tr_pl = tr.clone();
        let artist_id = tr.user.id;
        let liked = app.hub.liked_ids.contains(&tr.id);
        let meta_opacity = 0.25 + 0.75 * app.track_switch_anim.clamp(0.0, 1.0);
        left = left
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .opacity(meta_opacity)
                    .flex()
                    .flex_col()
                    .gap(px(1.0))
                    .child({
                        let title_hkey = hover_key_str("pl_open_track");
                        let title_ht = hover_progress(title_hkey, 155.0, anim_on);
                        let line_col = gpui::Rgba {
                            r: pal.text_primary.r,
                            g: pal.text_primary.g,
                            b: pal.text_primary.b,
                            a: title_ht * 0.85,
                        };
                        div()
                            .id("pl_open_track")
                            .relative()
                            .max_w_full()
                            .min_w_0()
                            .pb(px(1.5))
                            .flex()
                            .flex_col()
                            .cursor_pointer()
                            .on_hover(cx.listener(move |_, hovered: &bool, _, cx| {
                                set_hover_state(title_hkey, *hovered);
                                cx.notify();
                            }))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.hub.open_track_hero(tr_open.clone());
                                cx.stop_propagation();
                                cx.notify();
                            }))
                            .child(
                                div()
                                    .max_w_full()
                                    .min_w_0()
                                    .text_size(px(13.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(lerp_rgba(
                                        pal.text_primary,
                                        crate::views::readable_accent(pal),
                                        title_ht * 0.25,
                                    ))
                                    .whitespace_nowrap()
                                    .overflow_hidden()
                                    .truncate()
                                    .child(tr.title.clone()),
                            )
                            .child(
                                div()
                                    .absolute()
                                    .left_0()
                                    .bottom(px(0.0))
                                    .h(px(1.0))
                                    .w(gpui::relative(title_ht))
                                    .bg(line_col),
                            )
                    })
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .child(crate::views::artist_name_link(
                                "pl_open_artist",
                                crate::views::hover_key_str("pl_open_artist"),
                                tr.user.display_name().to_string(),
                                artist_id,
                                11.5,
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
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap(px(2.0))
                    .child(
                        icon_btn_smooth(
                            "pl_like_btn",
                            "pl_like_btn",
                            if liked { "icons/heart_filled.svg" } else { "icons/heart.svg" },
                            30.0,
                            16.5,
                            if liked { pal.heart_red } else { pal.text_muted },
                            if liked { pal.heart_red } else { pal.text_primary },
                            transp,
                            glass.subtle_hover,
                            0.0,
                            anim_on,
                            cx,
                        )
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.trigger_like(&tr_like);
                            cx.stop_propagation();
                            cx.notify();
                        })),
                    )
                    .child(
                        icon_btn_smooth(
                            "pl_add_pl",
                            "pl_add_pl",
                            "icons/plus.svg",
                            30.0,
                            16.0,
                            pal.text_muted,
                            pal.text_primary,
                            transp,
                            glass.subtle_hover,
                            0.0,
                            anim_on,
                            cx,
                        )
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.hub.add_to_playlist_track = Some(tr_pl.clone());
                            cx.stop_propagation();
                            cx.notify();
                        })),
                    ),
            );
    } else {
        left = left.child(
            div()
                .text_xs()
                .text_color(pal.text_muted)
                .truncate()
                .child(loc("Nothing playing", "Ничего не играет")),
        );
    }

    // 2. CENTER CONSOLE: Pixel-symmetric single-row transport anchored by sculptural glass Play key
    let toggle_hkey = hover_key_str("pl_toggle");
    let toggle_ht = hover_progress(toggle_hkey, 130.0, anim_on);
    let (play_dip, play_flash) = crate::views::btn_press_envelope(toggle_hkey, anim_on);
    let play_bg: gpui::Background = if pal.is_light {
        let top_c = rc_ui_core::theme::adaptive_tint_rgb(36, acc, 0.22, None);
        let bot_c = rc_ui_core::theme::adaptive_tint_rgb(18, acc, 0.16, None);
        linear_gradient(
            145.0,
            linear_color_stop(rgba_u8(top_c[0], top_c[1], top_c[2], (196.0 + toggle_ht * 32.0 + play_flash * 26.0).min(255.0) as u8), 0.0),
            linear_color_stop(rgba_u8(bot_c[0], bot_c[1], bot_c[2], (218.0 + toggle_ht * 24.0 + play_flash * 20.0).min(255.0) as u8), 1.0),
        )
    } else {
        let top_c = rc_ui_core::theme::adaptive_tint_rgb(245, acc, 0.24, None);
        let bot_c = rc_ui_core::theme::adaptive_tint_rgb(215, acc, 0.30, None);
        linear_gradient(
            145.0,
            linear_color_stop(rgba_u8(top_c[0], top_c[1], top_c[2], (52.0 + toggle_ht * 32.0 + play_flash * 52.0).min(255.0) as u8), 0.0),
            linear_color_stop(rgba_u8(bot_c[0], bot_c[1], bot_c[2], (24.0 + toggle_ht * 22.0 + play_flash * 34.0).min(255.0) as u8), 1.0),
        )
    };
    let play_rim = if pal.is_light {
        rgba_u8(255, 255, 255, (72.0 + toggle_ht * 36.0 + play_flash * 80.0).min(255.0) as u8)
    } else {
        rgba_u8(255, 255, 255, (74.0 + toggle_ht * 46.0 + play_flash * 92.0).min(255.0) as u8)
    };
    let play_fg = rgba_u8(248, 250, 255, 252);

    let mut center = div()
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .gap(px(if compact { 5.0 } else { 8.0 }));

    if show_timestamps {
        center = center.child(
            div()
                .pr(px(4.0))
                .opacity(if jam_guest_locked && !jam_local_paused { 0.72 } else { 1.0 })
                .child(crate::views::render_tabular_time(
                    format_time_secs(display_pos),
                    34.0,
                    pal.text_muted,
                    true,
                )),
        );
    }

    center = center
        .child(
            icon_btn_smooth(
                "pl_shuffle",
                "pl_shuffle",
                "icons/shuffle.svg",
                30.0,
                16.0,
                if snap.shuffle { pal.accent } else { pal.text_muted },
                if snap.shuffle { lerp_rgba(pal.accent, pal.text_primary, 0.35) } else { pal.text_primary },
                if snap.shuffle { pal.accent_soft } else { transp },
                if snap.shuffle { rgba_u8(acc[0], acc[1], acc[2], if pal.is_light { 74 } else { 88 }) } else { glass.subtle_hover },
                0.06,
                anim_on,
                cx,
            )
            .opacity(if jam_guest_locked { 0.38 } else { 1.0 })
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(|this, _, _, cx| {
                this.player_toggle_shuffle();
                cx.stop_propagation();
                cx.notify();
            })),
        )
        .child(
            icon_btn_smooth(
                "pl_prev",
                "pl_prev",
                "icons/prev.svg",
                32.0,
                17.5,
                pal.text_secondary,
                pal.text_primary,
                transp,
                glass.subtle_hover,
                0.0,
                anim_on,
                cx,
            )
            .opacity(if jam_guest_locked { 0.38 } else { 1.0 })
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(|this, _, _, cx| {
                this.player_prev_track();
                cx.stop_propagation();
                cx.notify();
            })),
        )
        // Sculptural translucent glass Play key (46×40 squircle — tactile press bounce & optical glow)
        // Kept at full opacity for Jam guests so local pause / resume-and-sync is always reachable.
        .child({
            let icon_sz = (18.0 + toggle_ht * 1.4 + play_dip * 3.8).clamp(13.0, 22.0);
            let btn_w = (46.0 + play_dip * 4.5).clamp(40.0, 50.0);
            let btn_h = (40.0 + play_dip * 3.5).clamp(35.0, 44.0);
            let mx_comp = 2.0 + (46.0 - btn_w) * 0.5;
            let effective_rim = if jam_local_paused {
                pal.warn_amber
            } else {
                play_rim
            };
            div()
                .id("pl_toggle")
                .w(px(btn_w))
                .h(px(btn_h))
                .mx(px(mx_comp))
                .flex_shrink_0()
                .rounded(px(14.0 + play_dip * 1.8))
                .bg(play_bg)
                .border_1()
                .border_color(effective_rim)
                .shadow(vec![gpui::BoxShadow {
                    color: if jam_local_paused {
                        rgba_u8(245, 158, 11, 72).into()
                    } else {
                        rgba_u8(
                            acc[0],
                            acc[1],
                            acc[2],
                            (if pal.is_light { 26.0 } else { 32.0 } + toggle_ht * 42.0 + play_flash * 92.0).min(220.0) as u8,
                        )
                        .into()
                    },
                    offset: gpui::point(px(0.0), px(3.0)),
                    blur_radius: px(14.0 + toggle_ht * 8.0 + play_flash * 14.0),
                    spread_radius: px(play_flash * 2.5),
                    inset: false,
                }])
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .on_hover(cx.listener(move |_, hovered: &bool, _, cx| {
                    set_hover_state(toggle_hkey, *hovered);
                    cx.notify();
                }))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |this, _, _, cx| {
                    crate::views::trigger_btn_press(toggle_hkey);
                    this.player_toggle_play_pause();
                    cx.stop_propagation();
                    cx.notify();
                }))
                .child(if is_loading {
                    crate::views::render_loading_spinner(icon_sz, play_fg, app.anim_elapsed_secs())
                } else {
                    icon_svg(if playing { "icons/pause.svg" } else { "icons/play.svg" })
                        .size(px(icon_sz))
                        .opacity(1.0 - play_flash * 0.25)
                        .text_color(play_fg)
                        .into_any_element()
                })
        })
        .child(
            icon_btn_smooth(
                "pl_next",
                "pl_next",
                "icons/next.svg",
                32.0,
                17.5,
                pal.text_secondary,
                pal.text_primary,
                transp,
                glass.subtle_hover,
                0.0,
                anim_on,
                cx,
            )
            .opacity(if jam_guest_locked { 0.38 } else { 1.0 })
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(|this, _, _, cx| {
                this.player_next_track();
                cx.stop_propagation();
                cx.notify();
            })),
        )
        .child(
            icon_btn_smooth(
                "pl_repeat",
                "pl_repeat",
                if snap.repeat == RepeatMode::One {
                    "icons/repeat_one.svg"
                } else {
                    "icons/repeat.svg"
                },
                30.0,
                16.0,
                if snap.repeat != RepeatMode::Off { pal.accent } else { pal.text_muted },
                if snap.repeat != RepeatMode::Off { lerp_rgba(pal.accent, pal.text_primary, 0.35) } else { pal.text_primary },
                if snap.repeat != RepeatMode::Off { pal.accent_soft } else { transp },
                if snap.repeat != RepeatMode::Off { rgba_u8(acc[0], acc[1], acc[2], if pal.is_light { 74 } else { 88 }) } else { glass.subtle_hover },
                0.06,
                anim_on,
                cx,
            )
            .opacity(if jam_guest_locked { 0.38 } else { 1.0 })
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(|this, _, _, cx| {
                this.player_cycle_repeat();
                cx.stop_propagation();
                cx.notify();
            })),
        );

    if show_timestamps {
        center = center.child(
            div()
                .pl(px(4.0))
                .child(crate::views::render_tabular_time(
                    format_time_secs(snap.duration_secs),
                    34.0,
                    pal.text_muted,
                    false,
                )),
        );
    }

    // 3. RIGHT WING: Unified recessed glass tool pill (FX / Lyrics / EQ / Queue) + Mute & Volume
    let fx_active = snap.dsp.is_fx_active() || app.fx_popover_open;
    let eq_active = app.hub.page == NavPage::Settings
        && (app.settings_focus_eq || crate::views::settings::is_eq_tab_active());
    let fx_hkey = hover_key_str("pl_fx_btn");
    let fx_ht = hover_progress(fx_hkey, 125.0, anim_on);
    let (fx_dip, fx_flash) = crate::views::btn_press_envelope(fx_hkey, anim_on);
    let lyr_hkey = hover_key_str("pl_lyrics");
    let (lyr_dip, lyr_flash) = crate::views::btn_press_envelope(lyr_hkey, anim_on);
    let eq_hkey = hover_key_str("pl_eq");
    let (eq_dip, eq_flash) = crate::views::btn_press_envelope(eq_hkey, anim_on);
    let q_hkey = hover_key_str("pl_queue");
    let (q_dip, q_flash) = crate::views::btn_press_envelope(q_hkey, anim_on);
    let mute_hkey = hover_key_str("pl_mute");
    let (mute_dip, mute_flash) = crate::views::btn_press_envelope(mute_hkey, anim_on);
    let active_tool_bg = rgba_u8(acc[0], acc[1], acc[2], if pal.is_light { 42 } else { 52 });
    let press_flash_bg = rgba_u8(acc[0], acc[1], acc[2], if pal.is_light { 74 } else { 96 });

    let tool_pill = div()
        .h(px(36.0))
        .px(px(4.0))
        .flex_shrink_0()
        .rounded(px(12.0))
        .bg(glass.subtle_fill)
        .border_1()
        .border_color(glass.rim)
        .flex()
        .items_center()
        .gap(px(2.0))
        .child(
            div()
                .id("pl_fx_btn")
                .h(px((28.0 + fx_dip * 2.2).clamp(24.0, 31.0)))
                .px(px(if compact { 6.0 } else { 9.0 }))
                .rounded(px(9.0))
                .bg(lerp_rgba(
                    if fx_active {
                        active_tool_bg
                    } else {
                        lerp_rgba(transp, glass.subtle_hover, fx_ht)
                    },
                    press_flash_bg,
                    fx_flash * 0.7,
                ))
                .text_size(px((11.0 + fx_dip * 1.4 + fx_ht * 0.6).clamp(9.8, 12.6)))
                .font_weight(FontWeight::BOLD)
                .text_color(if fx_active {
                    pal.accent
                } else {
                    lerp_rgba(pal.text_secondary, pal.text_primary, fx_ht.max(fx_flash))
                })
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .on_hover(cx.listener(move |_, hovered: &bool, _, cx| {
                    set_hover_state(fx_hkey, *hovered);
                    cx.notify();
                }))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |this, _, _, cx| {
                    crate::views::trigger_btn_press(fx_hkey);
                    this.fx_popover_open = !this.fx_popover_open;
                    cx.stop_propagation();
                    cx.notify();
                }))
                .child("FX"),
        )
        .child(
            icon_btn_smooth(
                "pl_lyrics",
                "pl_lyrics",
                "icons/lyrics.svg",
                30.0,
                (16.5 + lyr_dip * 3.0).clamp(13.0, 20.0),
                if app.karaoke_mode { pal.accent } else { pal.text_secondary },
                if app.karaoke_mode { lerp_rgba(pal.accent, pal.text_primary, 0.35) } else { pal.text_primary },
                lerp_rgba(if app.karaoke_mode { active_tool_bg } else { transp }, press_flash_bg, lyr_flash * 0.7),
                if app.karaoke_mode { rgba_u8(acc[0], acc[1], acc[2], if pal.is_light { 78 } else { 94 }) } else { glass.subtle_hover },
                0.09,
                anim_on,
                cx,
            )
            .rounded(px(9.0))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, _, cx| {
                crate::views::trigger_btn_press(lyr_hkey);
                this.set_karaoke_mode(!this.karaoke_mode);
                cx.stop_propagation();
                cx.notify();
            })),
        )
        .child(
            icon_btn_smooth(
                "pl_eq",
                "pl_eq",
                "icons/eq.svg",
                30.0,
                (16.5 + eq_dip * 3.0).clamp(13.0, 20.0),
                if eq_active { pal.accent } else { pal.text_secondary },
                if eq_active { lerp_rgba(pal.accent, pal.text_primary, 0.35) } else { pal.text_primary },
                lerp_rgba(if eq_active { active_tool_bg } else { transp }, press_flash_bg, eq_flash * 0.7),
                if eq_active { rgba_u8(acc[0], acc[1], acc[2], if pal.is_light { 78 } else { 94 }) } else { glass.subtle_hover },
                0.09,
                anim_on,
                cx,
            )
            .rounded(px(9.0))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, _, cx| {
                crate::views::trigger_btn_press(eq_hkey);
                this.open_equalizer_in_settings();
                cx.stop_propagation();
                cx.notify();
            })),
        )
        .child(
            icon_btn_smooth(
                "pl_queue",
                "pl_queue",
                "icons/queue.svg",
                30.0,
                (16.5 + q_dip * 3.0).clamp(13.0, 20.0),
                if app.queue_open { pal.accent } else { pal.text_secondary },
                if app.queue_open { lerp_rgba(pal.accent, pal.text_primary, 0.35) } else { pal.text_primary },
                lerp_rgba(if app.queue_open { active_tool_bg } else { transp }, press_flash_bg, q_flash * 0.7),
                if app.queue_open { rgba_u8(acc[0], acc[1], acc[2], if pal.is_light { 78 } else { 94 }) } else { glass.subtle_hover },
                0.09,
                anim_on,
                cx,
            )
            .rounded(px(9.0))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, _, cx| {
                crate::views::trigger_btn_press(q_hkey);
                this.queue_open = !this.queue_open;
                cx.stop_propagation();
                cx.notify();
            })),
        );

    let vol = snap.volume.clamp(0.0, 1.0);
    let vol_frac = if snap.muted { 0.0 } else { vol };
    let vol_bounds: Rc<Cell<(f32, f32)>> = Rc::new(Cell::new((0.0, vol_w)));
    let vb_probe = Rc::clone(&vol_bounds);
    let vb_down = Rc::clone(&vol_bounds);
    let vb_move = Rc::clone(&vol_bounds);
    let vol_hkey = hover_key_str("pl_vol_slider");
    let vol_ht = hover_progress(vol_hkey, 125.0, anim_on);
    let vol_active = if app.vol_dragging { 1.0_f32 } else { vol_ht };
    let vol_bar_h = 4.0 + 1.0 * vol_active;
    let vol_track_bg = if pal.is_light {
        rgba_u8(20, 22, 28, 28)
    } else {
        rgba_u8(255, 255, 255, 28)
    };
    let vol_fill_col = lerp_rgba(pal.text_secondary, pal.accent, 0.35 + 0.45 * vol_active);

    let mut vol_slider = div()
        .id("pl_vol_slider")
        .relative()
        .w(px(vol_w))
        .flex_shrink_0()
        .h(px(20.0))
        .cursor_pointer()
        .flex()
        .items_center()
        .on_hover(cx.listener(move |_, hovered: &bool, _, cx| {
            set_hover_state(vol_hkey, *hovered);
            cx.notify();
        }))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                let (ox, w) = vb_down.get();
                let v = ((f32::from(ev.position.x) - ox) / w.max(1.0)).clamp(0.0, 1.0);
                this.vol_dragging = true;
                this.audio.set_volume(v);
                cx.stop_propagation();
                cx.notify();
            }),
        )
        .on_mouse_move(cx.listener(move |this, ev: &MouseMoveEvent, _, cx| {
            if ev.pressed_button != Some(MouseButton::Left) {
                this.vol_dragging = false;
                return;
            }
            if this.vol_dragging {
                let (ox, w) = vb_move.get();
                let v = ((f32::from(ev.position.x) - ox) / w.max(1.0)).clamp(0.0, 1.0);
                this.audio.set_volume(v);
                cx.stop_propagation();
                cx.notify();
            }
        }))
        .child(
            div().absolute().inset_0().child(
                gpui::canvas(
                    move |_, _, _| (),
                    move |bounds, (), _, _| {
                        vb_probe.set((f32::from(bounds.origin.x), f32::from(bounds.size.width)));
                    },
                )
                .size_full(),
            ),
        )
        .child(
            div()
                .w_full()
                .h(px(vol_bar_h))
                .rounded(px(vol_bar_h * 0.5))
                .bg(vol_track_bg)
                .overflow_hidden()
                .child(
                    div()
                        .h_full()
                        .w(gpui::relative(vol_frac))
                        .rounded(px(vol_bar_h * 0.5))
                        .bg(vol_fill_col),
                ),
        );
    if vol_active > 0.02 {
        let sz = 10.0;
        vol_slider = vol_slider.child(
            div()
                .absolute()
                .left(gpui::relative(vol_frac))
                .top(px(10.0 - sz * 0.5))
                .ml(px(-sz * 0.5))
                .w(px(sz))
                .h(px(sz))
                .rounded(px(sz * 0.5))
                .bg(gpui::Rgba {
                    r: pal.text_primary.r,
                    g: pal.text_primary.g,
                    b: pal.text_primary.b,
                    a: vol_active,
                })
                .shadow(vec![gpui::BoxShadow {
                    color: rgba_u8(0, 0, 0, (70.0 * vol_active) as u8).into(),
                    offset: gpui::point(px(0.0), px(1.0)),
                    blur_radius: px(4.0),
                    spread_radius: px(0.0),
                    inset: false,
                }]),
        );
    }

    let right = div()
        .flex_1()
        .min_w_0()
        .pl(px(12.0))
        .flex()
        .items_center()
        .justify_end()
        .gap(px(if compact { 5.0 } else { 8.0 }))
        .child(tool_pill)
        .child(
            icon_btn_smooth(
                "pl_mute",
                "pl_mute",
                if snap.muted { "icons/mute.svg" } else { "icons/volume.svg" },
                30.0,
                (16.5 + mute_dip * 3.4).clamp(12.5, 20.5),
                if snap.muted { pal.text_muted } else { pal.text_secondary },
                pal.text_primary,
                lerp_rgba(transp, press_flash_bg, mute_flash * 0.65),
                glass.subtle_hover,
                0.10,
                anim_on,
                cx,
            )
            .opacity(1.0 - mute_flash * 0.25)
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, _, cx| {
                crate::views::trigger_btn_press(mute_hkey);
                this.audio.toggle_mute();
                cx.stop_propagation();
                cx.notify();
            })),
        )
        .child(vol_slider);

    // Compact Jam role status pill directly above the floating deck (smooth fade & lift)
    let (jam_strip_anim, jam_strip_bloom, jam_strip_text, jam_strip_is_host, jam_strip_local_paused) =
        crate::views::overlays::jam_chrome_state();
    let jam_strip = (jam_strip_anim > 0.01 && !jam_strip_text.is_empty()).then(|| {
        let se = 1.0 - (1.0 - jam_strip_anim.clamp(0.0, 1.0)).powi(4);
        let dot_col = if jam_strip_local_paused {
            pal.warn_amber
        } else if jam_strip_is_host {
            if pal.is_light {
                rgba_u8(22, 163, 74, 255)
            } else {
                rgba_u8(52, 211, 153, 255)
            }
        } else {
            pal.accent
        };
        let strip_rim = if jam_strip_bloom > 0.01 {
            lerp_rgba(glass.rim, rgba_u8(52, 211, 153, 185), jam_strip_bloom * 0.7)
        } else {
            glass.rim
        };
        let halo_el = (jam_strip_bloom > 0.01).then(|| {
            let p = 1.0 - jam_strip_bloom;
            let sz = 6.5 + (1.0 - (1.0 - p).powi(3)) * 12.0;
            div()
                .absolute()
                .left(px((6.5 - sz) * 0.5))
                .top(px((6.5 - sz) * 0.5))
                .w(px(sz))
                .h(px(sz))
                .rounded(px(999.0))
                .bg(rgba_u8(52, 211, 153, (jam_strip_bloom * 165.0).round() as u8))
        });
        div()
            .id("pl_jam_status_strip")
            .occlude()
            .mb(px(6.0 + se * 8.0))
            .px(px(12.0))
            .py(px(4.0))
            .rounded(px(999.0))
            .bg(glass.bg)
            .border_1()
            .border_color(strip_rim)
            .opacity(se)
            .cursor_pointer()
            .hover(|s| s.opacity((se * 0.92).max(0.0)))
            .flex()
            .items_center()
            .gap(px(7.0))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(|this, _, _, cx| {
                this.jam_popover_open = !this.jam_popover_open;
                cx.stop_propagation();
                cx.notify();
            }))
            .child(
                div()
                    .relative()
                    .w(px(6.5))
                    .h(px(6.5))
                    .children(halo_el)
                    .child(div().w(px(6.5)).h(px(6.5)).rounded(px(999.0)).bg(dot_col)),
            )
            .child(
                div()
                    .text_size(px(11.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(pal.text_primary)
                    .child(jam_strip_text),
            )
    });

    // Full-width precision progress rail anchored straight onto the deck's upper crest
    let top_rail = crate::views::render_dock_rail_scrubber(
        app,
        "pl_scrubber_track",
        display_prog,
        buf_frac,
        snap.duration_secs,
        is_loading,
        jam_guest_locked,
        pal,
        anim_on,
        cx,
    );

    div()
        .relative()
        .w_full()
        .px(px(24.0))
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .children(jam_strip)
        .child(
            div()
                .id("pl_floating_dock")
                .occlude()
                .relative()
                .w_full()
                .max_w(px(980.0))
                .h(px(deck_h))
                .px(px(14.0))
                .rounded(px(deck_r))
                .bg(glass.bg)
                .border_1()
                .border_color(glass.rim)
                .shadow(glass.shadows)
                .flex()
                .items_center()
                .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                    if *hovered && this.hovered_cover_accent.is_some() {
                        this.clear_hovered_cover();
                        cx.notify();
                    }
                }))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                .on_click(|_, _, cx| cx.stop_propagation())
                .child(left)
                .child(center)
                .child(right)
                .child(
                    div()
                        .absolute()
                        .top(px(-7.0))
                        .left(px(22.0))
                        .right(px(22.0))
                        .child(top_rail),
                ),
        )
        .into_any_element()
}
