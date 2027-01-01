use crate::app::NimbusGpuiApp;
use crate::assets::icon_svg;
use crate::theme::{GpuiPalette, rgba_u8};
use crate::views::{
    action_pill_smooth, artwork_box, format_time_secs, icon_btn_smooth, unavailable_badge,
};
use gpui::{AnyElement, Context, FontWeight, KeyDownEvent, MouseButton, div, prelude::*, px};
use parking_lot::Mutex;
use rc_audio::PlaybackSnapshot;
use rc_core::Track;
use rc_ui_core::i18n::loc;
use std::sync::OnceLock;

struct SavedMainForReels {
    queue: Vec<Track>,
    queue_index: usize,
    position_secs: f64,
    volume: f32,
    personal_wave: bool,
}

#[derive(Default)]
struct ReelsSessionState {
    in_reels: bool,
    saved_main: Option<SavedMainForReels>,
}

fn reels_session() -> &'static Mutex<ReelsSessionState> {
    static STATE: OnceLock<Mutex<ReelsSessionState>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(ReelsSessionState::default()))
}

/// Restores the user's original main playback (paused, exact position & queue) when leaving Reels.
pub fn on_leave_reels(app: &mut NimbusGpuiApp) {
    let saved_main = {
        let mut st = reels_session().lock();
        if !st.in_reels && st.saved_main.is_none() {
            return;
        }
        st.in_reels = false;
        st.saved_main.take()
    };
    app.reels_queue_active = false;
    app.reels_pending_drop_seek = None;
    app.reels_last_synced_track_id = 0;
    if let Some(main) = saved_main {
        app.audio.set_volume(main.volume);
        if !main.queue.is_empty() && !app.hub.jam_is_guest() {
            let idx = main.queue_index.min(main.queue.len() - 1);
            app.audio.restore_paused_queue(
                main.queue,
                idx,
                main.position_secs.max(0.0),
                main.personal_wave,
            );
        } else {
            app.audio.pause();
        }
    }
}

pub fn render_reels(
    app: &mut NimbusGpuiApp,
    snap: &PlaybackSnapshot,
    pal: &GpuiPalette,
    cx: &mut Context<NimbusGpuiApp>,
) -> AnyElement {
    // Capture the user's main track/queue once on entering Reels so preview audio NEVER replaces it permanently.
    {
        let mut st = reels_session().lock();
        if !st.in_reels {
            st.in_reels = true;
            if st.saved_main.is_none() && !app.hub.jam_is_guest() {
                st.saved_main = Some(SavedMainForReels {
                    queue: (*snap.queue).clone(),
                    queue_index: snap.queue_index,
                    position_secs: snap.position_secs,
                    volume: snap.volume.clamp(0.05, 1.0),
                    personal_wave: snap.personal_wave,
                });
            }
            if snap.state.is_active() && !app.hub.jam_is_guest() {
                app.audio.pause();
            }
        }
    }

    if app.hub.reels_tracks.is_empty() && !app.hub.loading_reels {
        app.hub.load_reels(false);
    }
    if app.hub.reels_index + 8 >= app.hub.reels_tracks.len() && !app.hub.loading_reels {
        app.hub.load_reels(true);
    }

    // Auto-start standalone drop preview for the active reel without overwriting the saved main queue.
    let anim_on = app.hub.prefs.animations_enabled && !app.hub.prefs.performance_profile.is_lite();
    if let Some(active_tr) = app.hub.reels_tracks.get(app.hub.reels_index).cloned()
        && !app.hub.jam_is_guest()
        && app.reels_last_synced_track_id != active_tr.id
        && snap.current_track.as_ref().map(|t| t.id) != Some(active_tr.id)
    {
        let idx_auto = app.hub.reels_index;
        app.reels_last_synced_track_id = active_tr.id;
        app.reels_queue_active = true;
        let drop_off = app.compute_drop_offset_secs(&active_tr);
        app.reels_pending_drop_seek = None;
        app.player_play_at_offset(app.hub.reels_tracks.clone(), idx_auto, drop_off);
    }

    let cur = app.hub.reels_tracks.get(app.hub.reels_index).cloned();
    let cur_art_url = cur
        .as_ref()
        .and_then(|tr| tr.best_artwork_url())
        .unwrap_or_default();
    let reel_acc = if !cur_art_url.is_empty() {
        app.images
            .accent_for_url(&cur_art_url)
            .map(|a| [a[0], a[1], a[2]])
            .unwrap_or(pal.accent_rgb)
    } else {
        pal.accent_rgb
    };
    let scroll_h = app.smooth_scroll.handle("reels_scroll");
    let switch_t = app.reels_switch_anim.clamp(0.0, 1.0);
    let card_opacity = 0.25 + 0.75 * switch_t;
    let card_slide_y = (1.0 - switch_t) * 14.0;

    let mut card = div()
        .w(px(490.0))
        .max_w_full()
        .mt(px(card_slide_y))
        .opacity(card_opacity)
        .p(px(26.0))
        .rounded(px(30.0))
        .bg(pal.glass)
        .border_1()
        .border_color(rgba_u8(
            reel_acc[0],
            reel_acc[1],
            reel_acc[2],
            if pal.is_light { 54 } else { 48 },
        ))
        .shadow(vec![
            gpui::BoxShadow {
                color: rgba_u8(
                    reel_acc[0],
                    reel_acc[1],
                    reel_acc[2],
                    if pal.is_light { 56 } else { 92 },
                )
                .into(),
                offset: gpui::point(px(0.0), px(22.0)),
                blur_radius: px(84.0),
                spread_radius: px(12.0),
                inset: false,
            },
            gpui::BoxShadow {
                color: rgba_u8(0, 0, 0, if pal.is_light { 26 } else { 130 }).into(),
                offset: gpui::point(px(0.0), px(16.0)),
                blur_radius: px(42.0),
                spread_radius: px(0.0),
                inset: false,
            },
        ])
        .flex()
        .flex_col()
        .items_center()
        .gap(px(14.0));

    if let Some(tr) = cur {
        let art_url = cur_art_url;
        let art = app.images.get_or_load(&art_url);
        let liked = app.hub.liked_ids.contains(&tr.id);
        let reposted = app.hub.reposted_ids.contains(&tr.id);
        let unavailable = snap.is_track_unavailable(tr.id);
        let is_this = snap.current_track.as_ref().is_some_and(|c| c.id == tr.id);
        let is_playing = is_this && snap.state.is_active();
        let prog = if is_this && snap.duration_secs > 0.1 {
            (snap.position_secs / snap.duration_secs).clamp(0.0, 1.0) as f32
        } else {
            0.0
        };
        let tr_like = tr.clone();
        let tr_rep = tr.clone();
        let tr_pl = tr.clone();
        let tr_rad = tr.clone();
        let artist_id = tr.user.id;
        let idx_cur = app.hub.reels_index;
        let can_prev = idx_cur > 0;
        let play_fg = if pal.is_light {
            rgba_u8(255, 255, 255, 255)
        } else {
            rgba_u8(12, 14, 20, 255)
        };
        let reel_accent_col = rgba_u8(reel_acc[0], reel_acc[1], reel_acc[2], 245);

        let genre_pill = tr
            .genre
            .as_deref()
            .map(str::trim)
            .filter(|g| !g.is_empty())
            .map(|g| {
                div()
                    .px(px(10.0))
                    .py(px(3.0))
                    .rounded(px(999.0))
                    .bg(pal.surface)
                    .text_xs()
                    .text_color(pal.text_primary)
                    .child(g.to_string())
            });

        let is_mono_reel = (reel_acc[0].max(reel_acc[1]).max(reel_acc[2]) as i16
            - reel_acc[0].min(reel_acc[1]).min(reel_acc[2]) as i16)
            < 18;
        let viz_hi = if pal.is_light {
            if is_mono_reel { [28, 30, 36] } else { reel_acc }
        } else if is_mono_reel {
            [244, 246, 250]
        } else {
            [
                ((reel_acc[0] as f32 * 0.55) + 110.0).min(255.0) as u8,
                ((reel_acc[1] as f32 * 0.55) + 110.0).min(255.0) as u8,
                ((reel_acc[2] as f32 * 0.55) + 110.0).min(255.0) as u8,
            ]
        };
        let viz_lo = if pal.is_light {
            [90, 96, 112]
        } else if is_mono_reel {
            [148, 152, 164]
        } else {
            reel_acc
        };
        let spec_snapshot = app.animated_spectrum;
        let viz_phase = app.anim_elapsed_secs();
        let viz_playing = is_playing;
        let fft = div()
            .w(px(336.0))
            .h(px(46.0))
            .flex_shrink_0()
            .child(
                gpui::canvas(
                    move |_, _, _| (),
                    move |bounds, (), window, _| {
                        let ox = f32::from(bounds.origin.x);
                        let oy = f32::from(bounds.origin.y);
                        let bw = f32::from(bounds.size.width).max(1.0);
                        let bh = f32::from(bounds.size.height).max(1.0);
                        let mid_y = oy + bh * 0.5;
                        let max_half = bh * 0.44;
                        let bar_count = 39usize; // odd count = true symmetric center bar
                        let center = (bar_count / 2) as f32;
                        let gap = 4.2_f32;
                        let bar_w = ((bw - gap * (bar_count - 1) as f32) / bar_count as f32)
                            .clamp(2.2, 4.5);
                        let total_w = bar_w * bar_count as f32 + gap * (bar_count - 1) as f32;
                        let start_x = ox + (bw - total_w) * 0.5;

                        for i in 0..bar_count {
                            let dist = ((i as f32 - center).abs() / center).clamp(0.0, 1.0);
                            // Natural smooth bell taper so edges melt gracefully
                            let env = (1.0 - dist * dist * 0.72).max(0.24);
                            let bin = (dist * 34.0).round() as usize;
                            let raw = if viz_playing {
                                let s0 = spec_snapshot[bin.min(47)];
                                let s1 = spec_snapshot[(bin + 1).min(47)];
                                let s2 = spec_snapshot[(bin + 2).min(47)];
                                (s0 * 0.55 + s1 * 0.30 + s2 * 0.15).clamp(0.0, 1.0)
                            } else {
                                0.0
                            };
                            let idle_wave = 0.08
                                + 0.045
                                    * ((viz_phase * 1.4 - dist * 4.2).sin() * 0.5 + 0.5);
                            let level = if viz_playing {
                                ((raw * 1.38 + 0.05).powf(0.88) * env).max(0.09)
                            } else {
                                idle_wave * env
                            }
                            .clamp(0.07, 1.0);

                            let half_h = (level * max_half).max(2.0);
                            let x = start_x + i as f32 * (bar_w + gap);
                            let t_col = (1.0 - dist * 0.85).clamp(0.0, 1.0);
                            let cr = (viz_lo[0] as f32 + (viz_hi[0] as f32 - viz_lo[0] as f32) * t_col)
                                .round() as u8;
                            let cg = (viz_lo[1] as f32 + (viz_hi[1] as f32 - viz_lo[1] as f32) * t_col)
                                .round() as u8;
                            let cb = (viz_lo[2] as f32 + (viz_hi[2] as f32 - viz_lo[2] as f32) * t_col)
                                .round() as u8;
                            let alpha = if viz_playing {
                                (98.0 + level * 150.0).min(248.0) as u8
                            } else {
                                (54.0 + (1.0 - dist) * 52.0) as u8
                            };

                            // Soft luminous halo behind louder bars
                            if viz_playing && level > 0.34 {
                                let glow_pad = 1.6_f32;
                                let glow_a = ((level - 0.30) * 86.0).min(56.0) as u8;
                                let mut gq = gpui::fill(
                                    gpui::Bounds::new(
                                        gpui::point(px(x - glow_pad), px(mid_y - half_h - glow_pad)),
                                        gpui::size(
                                            px(bar_w + glow_pad * 2.0),
                                            px((half_h + glow_pad) * 2.0),
                                        ),
                                    ),
                                    rgba_u8(cr, cg, cb, glow_a),
                                );
                                gq.corner_radii = gpui::Corners::all(px((bar_w + glow_pad * 2.0) * 0.5));
                                window.paint_quad(gq);
                            }

                            // Crisp mirrored capsule bar
                            let mut q = gpui::fill(
                                gpui::Bounds::new(
                                    gpui::point(px(x), px(mid_y - half_h)),
                                    gpui::size(px(bar_w), px(half_h * 2.0)),
                                ),
                                rgba_u8(cr, cg, cb, alpha),
                            );
                            q.corner_radii = gpui::Corners::all(px(bar_w * 0.5));
                            window.paint_quad(q);
                        }
                    },
                )
                .size_full(),
            );

        if unavailable {
            card = card.opacity(0.48);
        }

        card = card
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(div().text_xs().font_weight(FontWeight::SEMIBOLD).text_color(pal.text_secondary).child(format!(
                                "#{} · {}",
                                idx_cur + 1,
                                app.hub.reels_tracks.len()
                            )))
                            .children(genre_pill)
                            .children(if unavailable {
                                Some(unavailable_badge(pal))
                            } else {
                                None
                            }),
                    ),
            )
            .child(
                div()
                    .id("reel_cover_btn")
                    .relative()
                    .p(px(4.0))
                    .rounded(px(26.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .active(|s| s.opacity(0.84))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if is_this {
                            this.player_toggle_play_pause();
                        } else {
                            this.reels_play_index(idx_cur);
                        }
                        cx.notify();
                    }))
                    // Soft multi-layered luminous aura in the reel track's own cover pigment
                    .child(
                        div()
                            .absolute()
                            .w(px(268.0))
                            .h(px(268.0))
                            .rounded(px(28.0))
                            .bg(rgba_u8(
                                reel_acc[0],
                                reel_acc[1],
                                reel_acc[2],
                                if pal.is_light { 34 } else { 48 },
                            ))
                            .shadow(vec![
                                gpui::BoxShadow {
                                    color: rgba_u8(
                                        reel_acc[0],
                                        reel_acc[1],
                                        reel_acc[2],
                                        if pal.is_light { 90 } else { 132 },
                                    )
                                    .into(),
                                    offset: gpui::point(px(0.0), px(14.0)),
                                    blur_radius: px(48.0),
                                    spread_radius: px(6.0),
                                    inset: false,
                                },
                                gpui::BoxShadow {
                                    color: rgba_u8(
                                        0,
                                        0,
                                        0,
                                        if pal.is_light { 38 } else { 150 },
                                    )
                                    .into(),
                                    offset: gpui::point(px(0.0), px(18.0)),
                                    blur_radius: px(36.0),
                                    spread_radius: px(-2.0),
                                    inset: false,
                                },
                            ]),
                    )
                    .child(
                        div()
                            .relative()
                            .rounded(px(22.0))
                            .shadow(vec![gpui::BoxShadow {
                                color: rgba_u8(0, 0, 0, if pal.is_light { 32 } else { 120 }).into(),
                                offset: gpui::point(px(0.0), px(10.0)),
                                blur_radius: px(24.0),
                                spread_radius: px(0.0),
                                inset: false,
                            }])
                            .child(artwork_box(art, 276.0, 22.0, pal)),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .px(px(6.0))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(4.0))
                    .child(
                        div()
                            .w_full()
                            .text_center()
                            .text_xl()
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
                            .min_w_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(crate::views::artist_name_link(
                                "reel_art_link",
                                crate::views::hover_key_str("reel_art_link"),
                                tr.user.display_name().to_string(),
                                artist_id,
                                14.0,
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
            .child(fft)
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(div().text_xs().text_color(pal.text_secondary).child(if is_this {
                        format_time_secs(snap.position_secs)
                    } else {
                        "0:00".into()
                    }))
                    .child(
                        div()
                            .flex_1()
                            .h(px(4.0))
                            .rounded(px(2.0))
                            .bg(pal.surface_hover)
                            .overflow_hidden()
                            .child(div().h_full().w(gpui::relative(prog)).rounded(px(2.0)).bg(reel_accent_col)),
                    )
                    .child(div().text_xs().text_color(pal.text_secondary).child(format_time_secs(
                        tr.duration_ms() as f64 / 1000.0,
                    ))),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .child(
                        icon_btn_smooth(
                            "reel_prev",
                            "reel_prev",
                            "icons/prev.svg",
                            40.0,
                            18.0,
                            if can_prev { pal.text_primary } else { pal.text_muted },
                            if can_prev { pal.text_primary } else { pal.text_muted },
                            pal.surface,
                            if can_prev { pal.surface_hover } else { pal.surface },
                            0.08,
                            anim_on,
                            cx,
                        )
                        .opacity(if can_prev { 1.0 } else { 0.45 })
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(|this, _, _, cx| {
                            cx.stop_propagation();
                            this.reels_step(-1);
                            cx.notify();
                        })),
                    )
                    .child(
                        icon_btn_smooth(
                            "reel_like",
                            "reel_like",
                            if liked { "icons/heart_filled.svg" } else { "icons/heart.svg" },
                            40.0,
                            18.0,
                            if liked { pal.heart_red } else { pal.text_secondary },
                            if liked { pal.heart_red } else { pal.text_primary },
                            pal.surface,
                            pal.surface_hover,
                            0.10,
                            anim_on,
                            cx,
                        )
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.trigger_like(&tr_like);
                            cx.notify();
                        })),
                    )
                    .child(
                        icon_btn_smooth(
                            "reel_play",
                            "reel_play",
                            if is_playing { "icons/pause.svg" } else { "icons/play.svg" },
                            58.0,
                            22.0,
                            play_fg,
                            play_fg,
                            pal.text_primary,
                            pal.text_primary,
                            0.12,
                            anim_on,
                            cx,
                        )
                        .rounded(px(20.0))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            crate::views::trigger_btn_press(crate::views::hover_key_str("reel_play"));
                            if is_this {
                                this.player_toggle_play_pause();
                            } else {
                                this.reels_play_index(idx_cur);
                            }
                            cx.notify();
                        })),
                    )
                    .child(
                        icon_btn_smooth(
                            "reel_radio",
                            "reel_radio",
                            "icons/sparkle.svg",
                            40.0,
                            18.0,
                            pal.accent,
                            pal.accent,
                            pal.accent_soft,
                            pal.surface_hover,
                            0.08,
                            anim_on,
                            cx,
                        )
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.player_start_track_radio(tr_rad.clone());
                            cx.notify();
                        })),
                    )
                    .child(
                        icon_btn_smooth(
                            "reel_rep",
                            "reel_rep",
                            "icons/repeat.svg",
                            38.0,
                            16.0,
                            if reposted { pal.accent } else { pal.text_secondary },
                            if reposted { pal.accent } else { pal.text_primary },
                            if reposted { pal.accent_soft } else { pal.surface },
                            pal.surface_hover,
                            0.08,
                            anim_on,
                            cx,
                        )
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.hub.toggle_repost(&tr_rep);
                            cx.notify();
                        })),
                    )
                    .child(
                        icon_btn_smooth(
                            "reel_pl",
                            "reel_pl",
                            "icons/plus.svg",
                            38.0,
                            16.0,
                            pal.text_secondary,
                            pal.text_primary,
                            pal.surface,
                            pal.surface_hover,
                            0.08,
                            anim_on,
                            cx,
                        )
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.hub.add_to_playlist_track = Some(tr_pl.clone());
                            cx.notify();
                        })),
                    )
                    .child(
                        icon_btn_smooth(
                            "reel_next",
                            "reel_next",
                            "icons/next.svg",
                            40.0,
                            18.0,
                            pal.text_primary,
                            pal.text_primary,
                            pal.surface,
                            pal.surface_hover,
                            0.08,
                            anim_on,
                            cx,
                        )
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(|this, _, _, cx| {
                            cx.stop_propagation();
                            this.reels_step(1);
                            cx.notify();
                        })),
                    ),
            );
    } else {
        card = card
            .child(icon_svg("icons/nimbus.svg").w(px(64.0)).h(px(44.0)).text_color(pal.text_muted))
            .child(
                div()
                    .text_sm()
                    .text_color(pal.text_secondary)
                    .child(loc("Loading music recommendations…", "Загрузка музыкальных рекомендаций…")),
            )
            .child(
                action_pill_smooth(
                    "reel_load",
                    "reel_load",
                    loc("Load Reels", "Загрузить Рилсы"),
                    pal.glass_elevated,
                    pal.surface_hover,
                    pal.text_primary,
                    pal.text_primary,
                    pal,
                    anim_on,
                    cx,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.hub.load_reels(false);
                    cx.notify();
                })),
            );
    }

    div()
        .id("reels_scroll")
        .track_scroll(&scroll_h)
        .size_full()
        .min_w_0()
        .overflow_y_scroll()
        .overflow_x_hidden()
        .px(px(28.0))
        .pt(px(78.0))
        .pb(px(36.0))
        .on_key_down(cx.listener(|this, ev: &KeyDownEvent, _, cx| {
            let k = ev.keystroke.key.as_str();
            if k.eq_ignore_ascii_case("down") || k.eq_ignore_ascii_case("j") {
                this.reels_step(1);
                cx.stop_propagation();
                cx.notify();
            } else if k.eq_ignore_ascii_case("up") || k.eq_ignore_ascii_case("k") {
                this.reels_step(-1);
                cx.stop_propagation();
                cx.notify();
            }
        }))
        .flex()
        .flex_col()
        .gap(px(18.0))
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(px(12.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(12.0))
                        .child(
                            div()
                                .text_2xl()
                                .font_weight(FontWeight::BOLD)
                                .text_color(pal.text_primary)
                                .child(loc("Music Reels · Discovery", "Рилсы · Открытия")),
                        )
                        .child(
                            div()
                                .px(px(10.0))
                                .py(px(4.0))
                                .rounded(px(999.0))
                                .bg(pal.glass)
                                .border_1()
                                .border_color(pal.glass_rim)
                                .flex()
                                .items_center()
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(pal.text_secondary)
                                .child(loc(
                                    "Instant drop preview · ↑ / ↓ or J / K",
                                    "Старт с дропа · ↑ / ↓ или кнопки",
                                )),
                        ),
                )
                .child(
                    action_pill_smooth(
                        "reels_fresh_mix",
                        "reels_fresh_mix",
                        loc("Fresh Mix", "Обновить ленту"),
                        pal.glass,
                        pal.glass_elevated,
                        pal.text_primary,
                        pal.text_primary,
                        pal,
                        anim_on,
                        cx,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.hub.load_reels(false);
                        cx.notify();
                    })),
                ),
        )
        .child(div().flex_1().flex().items_center().justify_center().child(card))
        .into_any_element()
}
