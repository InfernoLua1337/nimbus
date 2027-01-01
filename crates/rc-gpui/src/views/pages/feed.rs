use crate::app::NimbusGpuiApp;
use crate::assets::icon_svg;
use crate::theme::{GpuiPalette, rgba_u8};
use crate::views::{
    action_pill, artwork_box, format_compact_num, format_time_ms, icon_btn, interactive_waveform,
    pick_spaced_comments, sliding_pill_bar, unavailable_badge,
};
use gpui::{AnyElement, Context, FontWeight, MouseButton, SharedString, div, prelude::*, px};
use rc_audio::PlaybackSnapshot;
use rc_core::Track;
use rc_ui_core::i18n::{loc, tr};
use rc_ui_core::prefs::FeedDurationFilter;
use std::collections::HashSet;
use std::sync::Arc;

pub fn render_feed(
    app: &mut NimbusGpuiApp,
    snap: &PlaybackSnapshot,
    pal: &GpuiPalette,
    cx: &mut Context<NimbusGpuiApp>,
) -> AnyElement {
    let stage_w = (app.viewport_size[0] - app.stage_insets[0] - app.stage_insets[1]).max(320.0);
    let pad_x = if stage_w < 860.0 { 16.0 } else { 28.0 };
    let show_genre_badge = stage_w >= 880.0;
    let show_plays_count = stage_w >= 780.0;

    let hide_rep = app.hub.feed_hide_reposts;
    let only_rep = app.feed_only_reposts;
    let dur_f = app.hub.feed_dur_filter;
    let transp = rgba_u8(0, 0, 0, 0);

    let mut seen_feed_ids: HashSet<u64> = HashSet::new();
    let item_indices: Vec<usize> = app
        .hub
        .stream_items
        .iter()
        .enumerate()
        .filter(|(_, i)| !(hide_rep && i.is_repost) && !(only_rep && !i.is_repost))
        .filter(|(_, i)| {
            let secs = i.track.duration_ms() / 1000;
            match dur_f {
                FeedDurationFilter::All => true,
                FeedDurationFilter::TracksUnder10m => secs < 600,
                FeedDurationFilter::MixesOver15m => secs >= 900,
            }
        })
        .filter(|(_, i)| seen_feed_ids.insert(i.track.id))
        .map(|(idx, _)| idx)
        .collect();

    let count = item_indices.len();
    // Shared Arc queue — zero per-card/per-bar Vec<Track> deep clones!
    let queue_tracks: Arc<Vec<Track>> = Arc::new(
        item_indices
            .iter()
            .map(|&orig_idx| app.hub.stream_items[orig_idx].track.clone())
            .collect(),
    );

    let rep_cur = if hide_rep {
        1usize
    } else if only_rep {
        2
    } else {
        0
    };
    let rep_labels = [
        SharedString::from(loc("All", "Все")),
        SharedString::from(loc("No reposts", "Без репостов")),
        SharedString::from(loc("Reposts only", "Только репосты")),
    ];
    let rep_seg = sliding_pill_bar(
        app,
        "feed_rep_seg",
        &rep_labels,
        Some(rep_cur),
        12.0,
        5.0,
        pal.glass,
        pal.glass_elevated,
        pal,
        true,
        cx,
        |this, idx, cx| {
            this.hub.feed_hide_reposts = idx == 1;
            this.feed_only_reposts = idx == 2;
            cx.notify();
        },
    );

    let dur_options = [
        FeedDurationFilter::All,
        FeedDurationFilter::TracksUnder10m,
        FeedDurationFilter::MixesOver15m,
    ];
    let dur_labels = [
        SharedString::from(loc("Any length", "Любая длина")),
        SharedString::from(loc("< 10 min", "< 10 мин")),
        SharedString::from(loc("Mixes 15m+", "Миксы 15м+")),
    ];
    let dur_idx = dur_options.iter().position(|d| *d == dur_f);
    let dur_seg = sliding_pill_bar(
        app,
        "feed_dur_seg",
        &dur_labels,
        dur_idx,
        12.0,
        5.0,
        pal.glass,
        pal.glass_elevated,
        pal,
        true,
        cx,
        move |this, idx, cx| {
            this.hub.feed_dur_filter = dur_options[idx];
            cx.notify();
        },
    );

    const ITEM_STRIDE: f32 = 182.0; // 164px card+header + 18px gap
    const OVERSCAN: usize = 3;
    const DOCK_CLEARANCE: f32 = 132.0;
    let show_comments = app.hub.prefs.show_waveform_comments;
    let has_more_btn = app.hub.stream_next_href.is_some();
    let footer_h = if has_more_btn { 52.0 } else { 0.0 };
    let total_content_h = count as f32 * ITEM_STRIDE + footer_h + DOCK_CLEARANCE;

    let feed_scroll_h = app.smooth_scroll.handle("feed_cards_scroll");
    let scroll_y = (-app.smooth_scroll.current_y("feed_cards_scroll")).max(0.0);
    let est_view_h = app.viewport_size[1].max(720.0);
    let first_idx = ((scroll_y / ITEM_STRIDE).floor() as usize)
        .saturating_sub(OVERSCAN)
        .min(count);
    let last_idx = (((scroll_y + est_view_h) / ITEM_STRIDE).ceil() as usize + OVERSCAN).min(count);
    let top_pad = first_idx as f32 * ITEM_STRIDE;
    let bot_pad = count.saturating_sub(last_idx) as f32 * ITEM_STRIDE;

    // Only request waveforms & comments for the currently visible window
    for &orig_idx in &item_indices[first_idx..last_idx] {
        let tr = &app.hub.stream_items[orig_idx].track;
        let tr_id = tr.id;
        if !app.hub.waveforms.contains_key(&tr_id) {
            let tr_clone = tr.clone();
            app.hub.request_waveform(&tr_clone);
        }
        if show_comments && !app.hub.comments.contains_key(&tr_id) {
            app.hub.request_comments(tr_id);
        }
    }

    let cur_id = snap.current_track.as_ref().map(|t| t.id);
    let is_active = snap.state.is_active();
    let play_fg = if pal.is_light {
        rgba_u8(255, 255, 255, 255)
    } else {
        rgba_u8(12, 14, 20, 255)
    };
    let prog_cur = if snap.duration_secs > 0.1 {
        (snap.position_secs / snap.duration_secs).clamp(0.0, 1.0) as f32
    } else {
        0.0
    };
    let wave_style = app.theme.studio.wave_style;

    let max_scroll_hint = (total_content_h - (est_view_h - 140.0).max(200.0)).max(0.0);
    let mut inner = div()
        .w_full()
        .pt(px(top_pad))
        .pb(px(bot_pad + DOCK_CLEARANCE))
        .flex()
        .flex_col()
        .gap(px(18.0))
        .on_scroll(cx.listener(move |this, ev: &gpui::ScrollEvent, _, cx| {
            let dy = f32::from(ev.delta.pixel_delta(px(56.0)).y);
            this.smooth_scroll
                .push_wheel_y("feed_cards_scroll", dy, Some(max_scroll_hint));
            cx.stop_propagation();
            cx.notify();
        }));

    if count == 0 {
        inner = inner.child(
            div()
                .py(px(60.0))
                .flex()
                .justify_center()
                .text_sm()
                .text_color(pal.text_secondary)
                .child(if app.hub.loading_stream {
                    loc("Loading feed…", "Загрузка ленты…")
                } else {
                    loc(
                        "No tracks match this filter",
                        "Нет треков по выбранному фильтру",
                    )
                }),
        );
    }

    for idx in first_idx..last_idx {
        let orig_idx = item_indices[idx];
        let is_repost = app.hub.stream_items[orig_idx].is_repost;
        let actor_name = app.hub.stream_items[orig_idx].actor_name.clone();
        let tr = queue_tracks[idx].clone();
        let this_playing = cur_id == Some(tr.id);
        let unavailable = snap.is_track_unavailable(tr.id);
        let liked = app.hub.liked_ids.contains(&tr.id);
        let reposted = app.hub.reposted_ids.contains(&tr.id);
        let art_url = tr.small_artwork_url().unwrap_or_default();
        let art = app.images.get_or_load(&art_url);
        let hov_url = art_url.clone();
        let peaks = app.hub.waveforms.get(&tr.id).map(|v| v.as_slice());

        let q_play = Arc::clone(&queue_tracks);
        let q_play_btn = Arc::clone(&queue_tracks);
        let q_title = Arc::clone(&queue_tracks);
        let q_seek = Arc::clone(&queue_tracks);
        let tr_next = tr.clone();
        let tr_like = tr.clone();
        let tr_rep = tr.clone();
        let tr_pl = tr.clone();
        let tr_ctx = tr.clone();
        let artist_id = tr.user.id;
        let actor_lbl = if is_repost {
            format!("{actor_name} {}", loc("reposted", "сделал репост"))
        } else {
            format!("{actor_name} {}", loc("posted a track", "выложил трек"))
        };

        let wave_el = interactive_waveform(
            ("feed_wv", idx),
            tr.id,
            peaks,
            prog_cur,
            this_playing,
            wave_style,
            if this_playing {
                Some(&snap.spectrum[..])
            } else {
                None
            },
            48.0,
            64,
            pal,
            cx,
            move |this, frac, cx| {
                let target_tr = &q_seek[idx];
                if this
                    .audio
                    .current_track()
                    .is_some_and(|c| c.id == target_tr.id)
                {
                    this.player_seek_fraction(frac);
                } else {
                    let dur_secs = target_tr.duration_ms() as f64 / 1000.0;
                    this.player_play_at_offset((*q_seek).clone(), idx, dur_secs * frac as f64);
                }
                cx.notify();
            },
        );

        let wave_with_comments: AnyElement = if show_comments {
            let pins: Vec<(rc_core::TrackComment, f32)> = app
                .hub
                .comments
                .get(&tr.id)
                .map(|list| {
                    pick_spaced_comments(list, tr.duration_ms(), 8)
                        .into_iter()
                        .map(|(c, frac)| (c.clone(), frac))
                        .collect()
                })
                .unwrap_or_default();
            if pins.is_empty() {
                wave_el
            } else {
                let hovered_here = app.hovered_comment;
                let mut wrap = div().relative().w_full().h(px(48.0)).child(wave_el);
                let mut hovered_tooltip: Option<(rc_core::TrackComment, f32)> = None;

                for (pin_i, (c, frac)) in pins.into_iter().enumerate() {
                    let is_hov = hovered_here == Some((tr.id, c.id));
                    let av = c
                        .user_avatar
                        .as_deref()
                        .and_then(|u| app.images.get_or_load(u));
                    let initial = c
                        .user_name
                        .trim()
                        .chars()
                        .next()
                        .map(|ch| ch.to_uppercase().to_string())
                        .unwrap_or_else(|| "?".to_string());
                    let cid = c.id;
                    let tid = tr.id;
                    let ts_secs = c.timestamp_ms as f64 / 1000.0;
                    let q_pin = Arc::clone(&queue_tracks);

                    let mut pin_box = div()
                        .id(("feed_cm", idx * 16 + pin_i))
                        .absolute()
                        .bottom(px(-2.0))
                        .left(gpui::relative(frac))
                        .ml(px(-8.0))
                        .w(px(16.0))
                        .h(px(16.0))
                        .rounded(px(8.0))
                        .overflow_hidden()
                        .bg(pal.surface_hover)
                        .border_1()
                        .border_color(if is_hov { pal.accent } else { pal.glass_rim })
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(8.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(pal.text_secondary)
                        .child(initial)
                        .on_hover(cx.listener(move |this, h: &bool, _, cx| {
                            if *h {
                                this.hovered_comment = Some((tid, cid));
                            } else if this.hovered_comment == Some((tid, cid)) {
                                this.hovered_comment = None;
                            }
                            cx.notify();
                        }))
                        .on_mouse_down(
                            gpui::MouseButton::Left,
                            cx.listener(move |this, _, _, cx| {
                                if this
                                    .audio
                                    .current_track()
                                    .is_some_and(|cur_t| cur_t.id == tid)
                                {
                                    this.player_seek_seconds(ts_secs);
                                } else {
                                    this.player_play_at_offset((*q_pin).clone(), idx, ts_secs);
                                }
                                cx.stop_propagation();
                                cx.notify();
                            }),
                        );
                    if let Some(image) = av {
                        pin_box = pin_box.child(
                            gpui::img(image)
                                .absolute()
                                .inset_0()
                                .w(px(16.0))
                                .h(px(16.0))
                                .rounded(px(8.0)),
                        );
                    }
                    wrap = wrap.child(pin_box);
                    if is_hov {
                        hovered_tooltip = Some((c, frac));
                    }
                }

                if let Some((c, frac)) = hovered_tooltip {
                    let av = c
                        .user_avatar
                        .as_deref()
                        .and_then(|u| app.images.get_or_load(u));
                    let initial = c
                        .user_name
                        .trim()
                        .chars()
                        .next()
                        .map(|ch| ch.to_uppercase().to_string())
                        .unwrap_or_else(|| "?".to_string());
                    let mut av_box = div()
                        .relative()
                        .w(px(22.0))
                        .h(px(22.0))
                        .flex_shrink_0()
                        .rounded(px(11.0))
                        .overflow_hidden()
                        .bg(pal.surface_hover)
                        .border_1()
                        .border_color(pal.glass_rim)
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(10.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(pal.text_secondary)
                        .child(initial);
                    if let Some(image) = av {
                        av_box = av_box.child(
                            gpui::img(image)
                                .absolute()
                                .inset_0()
                                .w(px(22.0))
                                .h(px(22.0))
                                .rounded(px(11.0)),
                        );
                    }
                    let mut tip = div()
                        .absolute()
                        .bottom(px(52.0))
                        .w(px(260.0))
                        .px(px(10.0))
                        .py(px(8.0))
                        .rounded(px(12.0))
                        .bg(pal.glass_elevated)
                        .border_1()
                        .border_color(pal.glass_rim)
                        .shadow(vec![gpui::BoxShadow {
                            color: rgba_u8(0, 0, 0, if pal.is_light { 28 } else { 120 }).into(),
                            offset: gpui::point(px(0.0), px(8.0)),
                            blur_radius: px(22.0),
                            spread_radius: px(0.0),
                            inset: false,
                        }])
                        .flex()
                        .items_start()
                        .gap(px(8.0))
                        .child(av_box)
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
                                        .flex()
                                        .items_center()
                                        .gap(px(6.0))
                                        .child(
                                            div()
                                                .min_w_0()
                                                .text_xs()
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
                                                .text_size(px(10.5))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(pal.accent)
                                                .child(format_time_ms(c.timestamp_ms)),
                                        ),
                                )
                                .child(
                                    div()
                                        .w_full()
                                        .max_h(px(34.0))
                                        .overflow_hidden()
                                        .font_family("Golos Text")
                                        .text_size(px(12.5))
                                        .font_weight(FontWeight::MEDIUM)
                                        .line_height(px(16.0))
                                        .text_color(if pal.is_light {
                                            rgba_u8(28, 32, 42, 232)
                                        } else {
                                            rgba_u8(232, 236, 245, 232)
                                        })
                                        .child(c.body.trim().replace('\n', " ")),
                                ),
                        );
                    tip = if frac < 0.22 {
                        tip.left(px(0.0))
                    } else if frac > 0.78 {
                        tip.right(px(0.0))
                    } else {
                        tip.left(gpui::relative((frac - 0.18).clamp(0.0, 0.56)))
                    };
                    wrap = wrap.child(tip);
                }

                wrap.into_any_element()
            }
        } else {
            wave_el
        };

        let plays_lbl = show_plays_count
            .then(|| {
                tr.playback_count
                    .filter(|&c| c > 0)
                    .map(|c| format!("▶ {}", format_compact_num(c)))
            })
            .flatten();
        let genre_lbl = show_genre_badge
            .then(|| {
                tr.genre
                    .as_deref()
                    .map(str::trim)
                    .filter(|g| !g.is_empty())
                    .map(str::to_string)
            })
            .flatten();

        let anim_on = app.hub.prefs.animations_enabled && !app.hub.prefs.performance_profile.is_lite();
        let card_hkey = crate::views::hover_key("feed_card", idx);
        let card_ht = crate::views::hover_progress(card_hkey, 135.0, anim_on);
        let card_bg = if pal.is_legacy {
            crate::views::lerp_rgba(pal.card, pal.card_hover, card_ht * 0.5)
        } else {
            crate::views::lerp_rgba(pal.glass, pal.glass_elevated, card_ht * 0.36)
        };
        let acc = pal.accent_rgb;
        let card_rim = crate::views::lerp_rgba(
            if pal.is_legacy { pal.border } else { pal.glass_rim },
            rgba_u8(acc[0], acc[1], acc[2], if pal.is_light { 72 } else { 88 }),
            card_ht * 0.55,
        );
        // Real Liquid Glass card with solid translucent base + specular rim + smooth hover lift
        let mut card = div()
            .id(("feed_card", idx))
            .w_full()
            .h(px(142.0))
            .p(px(14.0))
            .rounded(px(pal.card_rounding.max(14.0)))
            .bg(card_bg)
            .border_1()
            .border_color(card_rim)
            .flex()
            .flex_row()
            .items_center()
            .gap(px(16.0))
            .on_hover(cx.listener(move |_, hovered: &bool, _, cx| {
                crate::views::set_hover_state(card_hkey, *hovered);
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
                div()
                    .id(("feed_art", idx))
                    .cursor_pointer()
                    .on_hover(cx.listener(move |this, h: &bool, _, cx| {
                        if *h {
                            this.set_hovered_cover_url(&hov_url);
                        } else {
                            this.clear_hovered_cover();
                        }
                        cx.notify();
                    }))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if this_playing {
                            this.player_toggle_play_pause();
                        } else {
                            this.player_play_queue((*q_play).clone(), idx);
                        }
                        cx.notify();
                    }))
                    .child(artwork_box(art, 114.0, 14.0, pal)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(10.0))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .items_center()
                                    .gap(px(12.0))
                                    .child(
                                        crate::views::icon_btn_smooth(
                                            ("feed_play", idx),
                                            &format!("feed_play_{idx}"),
                                            if this_playing && is_active {
                                                "icons/pause.svg"
                                            } else {
                                                "icons/play.svg"
                                            },
                                            36.0,
                                            15.0,
                                            play_fg,
                                            play_fg,
                                            pal.text_primary,
                                            pal.text_primary,
                                            0.08,
                                            anim_on,
                                            cx,
                                        )
                                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            cx.stop_propagation();
                                            if this_playing {
                                                this.player_toggle_play_pause();
                                            } else {
                                                this.player_play_queue((*q_play_btn).clone(), idx);
                                            }
                                            cx.notify();
                                        })),
                                    )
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
                                                    .gap(px(6.0))
                                                    .child(
                                                        div()
                                                            .id(("feed_title", idx))
                                                            .flex_1()
                                                            .min_w_0()
                                                            .text_sm()
                                                            .font_weight(FontWeight::BOLD)
                                                            .text_color(if this_playing { pal.accent } else { pal.text_primary })
                                                            .whitespace_nowrap()
                                                            .overflow_hidden()
                                                            .truncate()
                                                            .cursor_pointer()
                                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                                if this_playing {
                                                                    this.player_toggle_play_pause();
                                                                } else {
                                                                    this.player_play_queue((*q_title).clone(), idx);
                                                                }
                                                                cx.notify();
                                                            }))
                                                            .child(tr.title.clone()),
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
                                                    .child(crate::views::artist_name_link(
                                                        ("feed_art_name", idx),
                                                        crate::views::hover_key("feed_art_name", idx),
                                                        tr.user.display_name().to_string(),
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
                                    ),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .flex()
                                    .items_center()
                                    .gap(px(4.0))
                                    .children(genre_lbl.map(|g| {
                                        div()
                                            .max_w(px(120.0))
                                            .px(px(8.0))
                                            .py(px(2.0))
                                            .rounded(px(999.0))
                                            .bg(pal.surface)
                                            .text_xs()
                                            .text_color(pal.text_secondary)
                                            .whitespace_nowrap()
                                            .overflow_hidden()
                                            .truncate()
                                            .child(g)
                                    }))
                                    .children(plays_lbl.map(|p| {
                                        div()
                                            .mx(px(4.0))
                                            .whitespace_nowrap()
                                            .text_xs()
                                            .text_color(pal.text_muted)
                                            .child(p)
                                    }))
                                    .child(
                                        crate::views::icon_btn_smooth(
                                            ("feed_lk", idx),
                                            &format!("feed_lk_{idx}"),
                                            if liked {
                                                "icons/heart_filled.svg"
                                            } else {
                                                "icons/heart.svg"
                                            },
                                            28.0,
                                            15.0,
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
                                            transp,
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
                                        crate::views::icon_btn_smooth(
                                            ("feed_rep_btn", idx),
                                            &format!("feed_rep_{idx}"),
                                            "icons/repeat.svg",
                                            28.0,
                                            14.0,
                                            if reposted {
                                                pal.accent
                                            } else {
                                                pal.text_secondary
                                            },
                                            if reposted {
                                                pal.accent
                                            } else {
                                                pal.text_primary
                                            },
                                            if reposted { pal.accent_soft } else { transp },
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
                                        crate::views::icon_btn_smooth(
                                            ("feed_q", idx),
                                            &format!("feed_q_{idx}"),
                                            "icons/queue.svg",
                                            28.0,
                                            14.0,
                                            pal.text_secondary,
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
                                            this.player_enqueue_next(tr_next.clone());
                                            this.hub.push_toast(loc(
                                                "Queued next",
                                                "Будет играть следующим",
                                            ));
                                            cx.notify();
                                        })),
                                    )
                                    .child(
                                        crate::views::icon_btn_smooth(
                                            ("feed_pl", idx),
                                            &format!("feed_pl_{idx}"),
                                            "icons/plus.svg",
                                            28.0,
                                            14.0,
                                            pal.text_secondary,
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
                                    )
                                    .child(
                                        div()
                                            .ml(px(4.0))
                                            .flex_shrink_0()
                                            .whitespace_nowrap()
                                            .text_right()
                                            .text_xs()
                                            .text_color(pal.text_secondary)
                                            .child(format_time_ms(tr.duration_ms())),
                                    ),
                            ),
                    )
                    .child(wave_with_comments),
            );

        if unavailable {
            card = card.opacity(0.48);
        }

        inner = inner.child(
            div()
                .h(px(164.0))
                .flex()
                .flex_col()
                .gap(px(6.0))
                .child(
                    div()
                        .h(px(16.0))
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .child(
                            icon_svg(if is_repost {
                                "icons/repeat.svg"
                            } else {
                                "icons/feed.svg"
                            })
                            .size(px(12.0))
                            .text_color(pal.text_secondary),
                        )
                        .child(div().text_xs().text_color(pal.text_secondary).child(actor_lbl)),
                )
                .child(card),
        );
    }

    if has_more_btn && last_idx >= count {
        inner = inner.child(
            div()
                .flex()
                .justify_center()
                .pt(px(6.0))
                .child(
                    action_pill(
                        "feed_more",
                        if app.hub.loading_stream {
                            loc("Loading…", "Загрузка…")
                        } else {
                            loc("Load more", "Загрузить ещё")
                        },
                        pal.glass,
                        pal.text_primary,
                        pal,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.hub.load_more_stream();
                        cx.notify();
                    })),
                ),
        );
    }

    let feed_list = div()
        .id("feed_cards_scroll")
        .track_scroll(&feed_scroll_h)
        .flex_1()
        .w_full()
        .min_w_0()
        .overflow_y_scroll()
        .overflow_x_hidden()
        .child(inner);

    div()
        .size_full()
        .min_w_0()
        .overflow_hidden()
        .px(px(pad_x))
        .pt(px(78.0))
        .pb(px(10.0))
        .flex()
        .flex_col()
        .gap(px(14.0))
        .child(
            div()
                .w_full()
                .min_w_0()
                .flex()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(px(12.0))
                .child(
                    div()
                        .min_w_0()
                        .flex()
                        .flex_wrap()
                        .items_baseline()
                        .gap(px(12.0))
                        .child(
                            div()
                                .text_2xl()
                                .font_weight(FontWeight::BOLD)
                                .text_color(pal.text_primary)
                                .child(tr("nav.feed")),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(pal.text_secondary)
                                .child(loc(
                                    "Fresh drops & reposts, ad-free",
                                    "Новые треки и репосты без рекламы",
                                )),
                        ),
                )
                .child(
                    div()
                        .min_w_0()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap(px(8.0))
                        .child(rep_seg)
                        .child(dur_seg)
                        .child(
                            div()
                                .id("feed_comments_toggle")
                                .flex_shrink_0()
                                .whitespace_nowrap()
                                .px(px(11.0))
                                .py(px(6.0))
                                .rounded(px(999.0))
                                .bg(if show_comments {
                                    pal.accent_soft
                                } else {
                                    pal.glass
                                })
                                .border_1()
                                .border_color(if show_comments {
                                    rgba_u8(pal.accent_rgb[0], pal.accent_rgb[1], pal.accent_rgb[2], 120)
                                } else {
                                    pal.border
                                })
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(if show_comments {
                                    pal.accent
                                } else {
                                    pal.text_secondary
                                })
                                .cursor_pointer()
                                .hover(|s| {
                                    s.bg(if show_comments {
                                        pal.accent_soft
                                    } else {
                                        pal.glass_elevated
                                    })
                                })
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.hub.prefs.show_waveform_comments =
                                        !this.hub.prefs.show_waveform_comments;
                                    if !this.hub.prefs.show_waveform_comments {
                                        this.hovered_comment = None;
                                    }
                                    this.hub.save_prefs();
                                    cx.notify();
                                }))
                                .child(loc("Comments", "Комментарии")),
                        )
                        .child(
                            icon_btn(
                                "feed_refresh",
                                "icons/refresh.svg",
                                32.0,
                                15.0,
                                pal.text_secondary,
                                pal.glass,
                                pal.glass_elevated,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.hub.load_stream();
                                cx.notify();
                            })),
                        ),
                ),
        )
        .child(feed_list)
        .into_any_element()
}
