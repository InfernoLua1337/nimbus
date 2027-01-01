pub(crate) mod details;
mod feed;
pub(crate) mod friends;
pub(crate) mod home;
mod library;
pub(crate) mod reels;
mod search;
pub(crate) mod stats;

use crate::app::NimbusGpuiApp;
use crate::assets::icon_svg;
use crate::theme::{GpuiPalette, rgba_u8};
use crate::views::{artist_name_link, artwork_box, format_time_ms, readable_accent, unavailable_badge};
use gpui::{AnyElement, Context, FontWeight, MouseButton, div, prelude::*, px};
use rc_audio::PlaybackSnapshot;
use rc_core::Track;
use rc_ui_core::i18n::loc;
use rc_ui_core::prefs::NavPage;
use std::sync::Arc;

/// Visual presentation mode for the shared virtualized track list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrackListStyle {
    /// Stacked glass row cards (used in Library, History, Offline, Artist, etc.).
    Cards,
    /// Airy borderless editorial rows aligned cleanly with a `# / Название / Время` header
    /// (used in Album / Release and Playlist detail pages).
    Editorial { show_art: bool },
}

pub fn render_active_page(
    app: &mut NimbusGpuiApp,
    snap: &PlaybackSnapshot,
    pal: &GpuiPalette,
    cx: &mut Context<NimbusGpuiApp>,
) -> AnyElement {
    match app.hub.page {
        NavPage::Home => home::render_home(app, snap, pal, cx),
        NavPage::Feed => feed::render_feed(app, snap, pal, cx),
        NavPage::Search => search::render_search(app, snap, pal, cx),
        NavPage::Library => library::render_library(app, snap, pal, cx),
        NavPage::TrackDetail => details::render_track_detail(app, snap, pal, cx),
        NavPage::Artist => details::render_artist(app, snap, pal, cx),
        NavPage::PlaylistDetail => details::render_playlist_detail(app, snap, pal, cx),
        NavPage::Reels => reels::render_reels(app, snap, pal, cx),
        NavPage::Friends => friends::render_friends(app, snap, pal, cx),
        NavPage::Stats => stats::render_stats(app, snap, pal, cx),
        NavPage::Settings => crate::views::settings::render_settings(app, snap, pal, cx),
    }
}

/// Shared virtualized track list with proper bottom dock clearance (`+122px`) so the last rows
/// scroll completely above the floating centered bottom player dock.
#[allow(clippy::too_many_arguments)]
pub fn render_virtualized_track_list(
    app: &mut NimbusGpuiApp,
    id: &'static str,
    tracks: Arc<Vec<Track>>,
    file_sizes: Option<Arc<Vec<u64>>>,
    allow_offline_delete: bool,
    snap: &PlaybackSnapshot,
    pal: GpuiPalette,
    cx: &mut Context<NimbusGpuiApp>,
) -> AnyElement {
    render_virtualized_track_list_styled(
        app,
        id,
        tracks,
        file_sizes,
        allow_offline_delete,
        TrackListStyle::Cards,
        snap,
        pal,
        cx,
    )
}

/// Shared virtualized track list with selectable [`TrackListStyle`] (`Cards` vs borderless
/// `Editorial`).
#[allow(clippy::too_many_arguments)]
pub fn render_virtualized_track_list_styled(
    app: &mut NimbusGpuiApp,
    id: &'static str,
    tracks: Arc<Vec<Track>>,
    file_sizes: Option<Arc<Vec<u64>>>,
    allow_offline_delete: bool,
    style: TrackListStyle,
    snap: &PlaybackSnapshot,
    pal: GpuiPalette,
    cx: &mut Context<NimbusGpuiApp>,
) -> AnyElement {
    let count = tracks.len();
    if count == 0 {
        return div()
            .flex_1()
            .flex()
            .items_center()
            .justify_center()
            .pb(px(96.0))
            .text_sm()
            .text_color(pal.text_secondary)
            .child(loc("Nothing here yet", "Здесь пока пусто"))
            .into_any_element();
    }

    let anim_on = app.hub.prefs.animations_enabled && !app.hub.prefs.performance_profile.is_lite();
    let is_editorial = matches!(style, TrackListStyle::Editorial { .. });
    let show_art = match style {
        TrackListStyle::Cards => true,
        TrackListStyle::Editorial { show_art } => show_art,
    };
    let row_h: f32 = if is_editorial { 60.0 } else { 62.0 };
    const OVERSCAN: usize = 6;
    const DOCK_CLEARANCE: f32 = 128.0;
    let content_h = count as f32 * row_h;
    let total_scroll_h = content_h + DOCK_CLEARANCE;
    let scroll_h = app.smooth_scroll.handle(id);
    let scroll_y = (-app.smooth_scroll.current_y(id)).max(0.0);
    let est_view_h = app.viewport_size[1].max(720.0);
    let first_idx = ((scroll_y / row_h).floor() as usize)
        .saturating_sub(OVERSCAN)
        .min(count);
    let last_idx = (((scroll_y + est_view_h) / row_h).ceil() as usize + OVERSCAN).min(count);
    let top_pad = first_idx as f32 * row_h;
    let bot_pad = (count.saturating_sub(last_idx)) as f32 * row_h + DOCK_CLEARANCE;

    let cur_id = snap.current_track.as_ref().map(|t| t.id);
    let is_active = snap.state.is_active();
    let transp = rgba_u8(0, 0, 0, 0);
    let acc = pal.accent_rgb;
    let active_accent = readable_accent(&pal);
    let active_row_bg = rgba_u8(
        acc[0],
        acc[1],
        acc[2],
        if is_editorial {
            if pal.is_light { 24 } else { 32 }
        } else if pal.is_light {
            38
        } else {
            44
        },
    );
    let active_row_rim = rgba_u8(acc[0], acc[1], acc[2], if pal.is_light { 86 } else { 98 });
    let row_hover_rim = rgba_u8(acc[0], acc[1], acc[2], if pal.is_light { 62 } else { 78 });
    let base_row_bg = if pal.is_legacy { pal.card } else { pal.glass };
    let hov_row_bg = if pal.is_legacy {
        pal.card_hover
    } else {
        pal.glass_elevated
    };
    let ed_hov_bg = if pal.is_light {
        rgba_u8(255, 255, 255, 92)
    } else {
        rgba_u8(255, 255, 255, 28)
    };
    let ed_active_hov_bg = rgba_u8(acc[0], acc[1], acc[2], if pal.is_light { 42 } else { 54 });
    let row_rim_idle = if pal.is_legacy {
        pal.border
    } else {
        pal.glass_rim
    };
    let art_hkey_base = crate::views::hover_key(id, 777_777);

    let mut inner = div()
        .w_full()
        .h(px(total_scroll_h))
        .pt(px(top_pad))
        .pb(px(bot_pad))
        .flex()
        .flex_col();

    for idx in first_idx..last_idx {
        let tr = &tracks[idx];
        let this_playing = cur_id == Some(tr.id);
        let unavailable = snap.is_track_unavailable(tr.id);
        let liked = app.hub.liked_ids.contains(&tr.id);
        let art = if show_art {
            app.images
                .get_or_load(tr.small_artwork_url().as_deref().unwrap_or(""))
        } else {
            None
        };
        let q_play = Arc::clone(&tracks);
        let q_next = Arc::clone(&tracks);
        let tr_like = tr.clone();
        let tr_pl = tr.clone();
        let tr_ctx = tr.clone();
        let artist_id = tr.user.id;
        let tid = tr.id;
        let size_label = file_sizes
            .as_ref()
            .and_then(|s| s.get(idx).copied())
            .map(|b| format!("{:.1} MB", b as f64 / (1024.0 * 1024.0)));

        let row_hkey = crate::views::hover_key(id, idx);
        let ht = crate::views::hover_progress(row_hkey, 130.0, anim_on);
        let row_bg = if is_editorial {
            if this_playing {
                crate::views::lerp_rgba(active_row_bg, ed_active_hov_bg, ht)
            } else {
                crate::views::lerp_rgba(transp, ed_hov_bg, ht)
            }
        } else if this_playing {
            crate::views::lerp_rgba(
                active_row_bg,
                rgba_u8(acc[0], acc[1], acc[2], if pal.is_light { 50 } else { 58 }),
                ht,
            )
        } else {
            crate::views::lerp_rgba(base_row_bg, hov_row_bg, ht * 0.62)
        };
        let row_border = if is_editorial {
            transp
        } else if this_playing {
            active_row_rim
        } else {
            crate::views::lerp_rgba(row_rim_idle, row_hover_rim, ht * 0.68)
        };
        let like_tag = format!("{id}_lk_{idx}");
        let q_tag = format!("{id}_q_{idx}");
        let pl_tag = format!("{id}_pl_{idx}");
        let del_tag = format!("{id}_del_{idx}");
        let action_op = if is_editorial && !this_playing {
            ht
        } else {
            1.0
        };
        let like_op = if liked { 1.0 } else { action_op };

        let mut right = div().flex_shrink_0().flex().items_center().gap(px(4.0));
        if let Some(sz) = size_label {
            right = right.child(div().mr(px(4.0)).text_xs().text_color(pal.text_muted).child(sz));
        }
        right = right
            .child(
                div()
                    .opacity(like_op)
                    .child(
                        crate::views::icon_btn_smooth(
                            (id, idx * 7 + 1),
                            &like_tag,
                            if liked { "icons/heart_filled.svg" } else { "icons/heart.svg" },
                            28.0,
                            15.0,
                            if liked { pal.heart_red } else { pal.text_muted },
                            if liked { pal.heart_red } else { pal.text_primary },
                            transp,
                            pal.surface_hover,
                            0.08,
                            anim_on,
                            cx,
                        )
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.trigger_like(&tr_like);
                            cx.notify();
                        })),
                    ),
            )
            .child(
                div()
                    .opacity(action_op)
                    .child(
                        crate::views::icon_btn_smooth(
                            (id, idx * 7 + 2),
                            &q_tag,
                            "icons/queue.svg",
                            28.0,
                            14.0,
                            pal.text_muted,
                            pal.text_primary,
                            transp,
                            pal.surface_hover,
                            0.06,
                            anim_on,
                            cx,
                        )
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.player_enqueue_next(q_next[idx].clone());
                            this.hub.push_toast(loc("Queued next", "Будет играть следующим"));
                            cx.notify();
                        })),
                    ),
            )
            .child(
                div()
                    .opacity(action_op)
                    .child(
                        crate::views::icon_btn_smooth(
                            (id, idx * 7 + 3),
                            &pl_tag,
                            "icons/plus.svg",
                            28.0,
                            14.0,
                            pal.text_muted,
                            pal.text_primary,
                            transp,
                            pal.surface_hover,
                            0.06,
                            anim_on,
                            cx,
                        )
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.hub.add_to_playlist_track = Some(tr_pl.clone());
                            cx.notify();
                        })),
                    ),
            )
            .child(
                div()
                    .w(px(44.0))
                    .flex_shrink_0()
                    .whitespace_nowrap()
                    .text_right()
                    .text_xs()
                    .text_color(if this_playing {
                        active_accent
                    } else {
                        pal.text_secondary
                    })
                    .child(format_time_ms(tr.duration_ms())),
            );

        if allow_offline_delete {
            right = right.child(
                crate::views::icon_btn_smooth(
                    (id, idx * 7 + 4),
                    &del_tag,
                    "icons/trash.svg",
                    28.0,
                    14.0,
                    pal.err_red,
                    pal.err_red,
                    transp,
                    pal.surface_hover,
                    0.06,
                    anim_on,
                    cx,
                )
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.hub.remove_offline_track(tid);
                    cx.notify();
                })),
            );
        }

        let index_cell: AnyElement = if this_playing && is_active {
            icon_svg("icons/wave.svg")
                .size(px(15.0))
                .text_color(active_accent)
                .into_any_element()
        } else if this_playing || (is_editorial && ht > 0.55) {
            icon_svg("icons/play.svg")
                .size(px(12.5))
                .text_color(if this_playing {
                    active_accent
                } else {
                    pal.text_primary
                })
                .into_any_element()
        } else {
            div()
                .text_xs()
                .text_color(pal.text_muted)
                .child(format!("{}", idx + 1))
                .into_any_element()
        };

        let mut left_group = div()
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .gap(px(if is_editorial { 14.0 } else { 12.0 }))
            .overflow_hidden()
            .child(
                div()
                    .w(px(28.0))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(index_cell),
            );
        if show_art {
            left_group = left_group.child(artwork_box(art, 40.0, 9.0, &pal));
        }

        let artist_hkey = art_hkey_base.wrapping_add((idx as u64).wrapping_mul(0x9e3779b97f4a7c15));
        let mut row = div()
            .id((id, idx * 7))
            .h(px(if is_editorial { row_h - 4.0 } else { row_h - 6.0 }))
            .mb(px(if is_editorial { 4.0 } else { 6.0 }))
            .w_full()
            .px(px(if is_editorial { 14.0 } else { 12.0 }))
            .rounded(px(if is_editorial { 12.0 } else { 14.0 }))
            .bg(row_bg)
            .flex()
            .items_center()
            .justify_between()
            .gap(px(12.0))
            .cursor_pointer()
            .active(|s| s.opacity(0.80))
            .on_hover(cx.listener(move |_, hovered: &bool, _, cx| {
                crate::views::set_hover_state(row_hkey, *hovered);
                cx.notify();
            }))
            .on_click(cx.listener(move |this, _, _, cx| {
                if this_playing {
                    this.player_toggle_play_pause();
                } else {
                    let ctx_title = if this.hub.page == rc_ui_core::prefs::NavPage::PlaylistDetail {
                        this.hub
                            .current_playlist
                            .as_ref()
                            .map(|pl| pl.title.clone())
                            .filter(|s| !s.is_empty())
                    } else {
                        None
                    };
                    if !this.hub.jam_is_guest() {
                        this.audio.set_discord_context_title(ctx_title);
                    }
                    this.player_play_queue((*q_play).clone(), idx);
                }
                cx.notify();
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, ev: &gpui::MouseDownEvent, _, cx| {
                    this.open_track_context_menu(tr_ctx.clone(), ev.position);
                    cx.stop_propagation();
                    cx.notify();
                }),
            )
            .child(
                left_group.child(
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
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .text_sm()
                                        .font_weight(if this_playing {
                                            FontWeight::SEMIBOLD
                                        } else {
                                            FontWeight::MEDIUM
                                        })
                                        .text_color(if this_playing {
                                            active_accent
                                        } else {
                                            pal.text_primary
                                        })
                                        .whitespace_nowrap()
                                        .overflow_hidden()
                                        .truncate()
                                        .child(tr.title.clone()),
                                )
                                .children(if unavailable {
                                    Some(unavailable_badge(&pal))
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
                                    (id, idx * 7 + 6),
                                    artist_hkey,
                                    tr.user.display_name().to_string(),
                                    artist_id,
                                    12.0,
                                    FontWeight::NORMAL,
                                    pal.text_secondary,
                                    pal.text_primary,
                                    &pal,
                                    anim_on,
                                    cx,
                                )),
                        ),
                ),
            )
            .child(right);

        if !is_editorial {
            row = row.border_1().border_color(row_border).shadow(vec![gpui::BoxShadow {
                color: rgba_u8(0, 0, 0, if pal.is_light { 12 } else { 36 }).into(),
                offset: gpui::point(px(0.0), px(2.0 + ht * 2.0)),
                blur_radius: px(10.0 + ht * 6.0),
                spread_radius: px(0.0),
                inset: false,
            }]);
        } else {
            // Always reserve the 1px border slot so hovering never shifts inner content by 1px!
            row = row.border_1().border_color(crate::views::lerp_rgba(
                transp,
                if this_playing { active_row_rim } else { pal.glass_rim },
                if this_playing { 0.85 } else { ht * 0.72 },
            ));
        }
        if unavailable {
            row = row.opacity(0.48);
        }

        inner = inner.child(row);
    }

    let max_scroll_hint = (total_scroll_h - est_view_h * 0.65).max(0.0);
    inner = inner.on_scroll(cx.listener(move |this, ev: &gpui::ScrollEvent, _, cx| {
        let dy = f32::from(ev.delta.pixel_delta(px(52.0)).y);
        this.smooth_scroll
            .push_scroll_y(id, dy, ev.delta.precise(), Some(max_scroll_hint));
        cx.stop_propagation();
        cx.notify();
    }));
    div()
        .id((id, 999_999usize))
        .size_full()
        .min_w_0()
        .overflow_y_scroll()
        .overflow_x_hidden()
        .track_scroll(&scroll_h)
        .child(inner)
        .into_any_element()
}
