use crate::app::NimbusGpuiApp;
use crate::assets::icon_svg;
use crate::text_input::ActiveTextField;
use crate::theme::{GpuiPalette, rgba_u8};
use crate::views::pages::{TrackListStyle, render_virtualized_track_list, render_virtualized_track_list_styled};
use crate::views::{
    action_pill, artist_name_link, artwork_box, borderless_playlist_tile, format_compact_num,
    format_time_ms, interactive_waveform, readable_accent, section_card, sliding_pill_bar,
    text_box_display_with_state,
};
use gpui::{AnyElement, Context, FontWeight, MouseButton, SharedString, div, prelude::*, px};
use rc_audio::PlaybackSnapshot;
use rc_core::Track;
use rc_ui_core::i18n::loc;
use std::collections::HashSet;
use std::sync::Arc;

pub fn render_track_detail(
    app: &mut NimbusGpuiApp,
    snap: &PlaybackSnapshot,
    pal: &GpuiPalette,
    cx: &mut Context<NimbusGpuiApp>,
) -> AnyElement {
    let Some(track_arc) = app.hub.current_track_detail.clone() else {
        return div()
            .pt(px(88.0))
            .px(px(28.0))
            .text_sm()
            .text_color(pal.text_secondary)
            .child(loc("Select a track to view details.", "Выбери трек для просмотра."))
            .into_any_element();
    };
    let tr = (*track_arc).clone();
    if !app.hub.waveforms.contains_key(&tr.id) {
        app.hub.request_waveform(&tr);
    }
    let art = app
        .images
        .get_or_load(tr.best_artwork_url().as_deref().unwrap_or(""));
    let comments = app.hub.comments.get(&tr.id).cloned().unwrap_or_default();
    let peaks = app.hub.waveforms.get(&tr.id).cloned();
    let comment_focused = app.active_field == ActiveTextField::CommentDraft;
    let tid = tr.id;
    let artist_id = tr.user.id;
    let liked = app.hub.liked_ids.contains(&tr.id);
    let reposted = app.hub.reposted_ids.contains(&tr.id);
    let is_this = snap.current_track.as_ref().is_some_and(|c| c.id == tr.id);
    let prog = if is_this && snap.duration_secs > 0.1 {
        (snap.position_secs / snap.duration_secs).clamp(0.0, 1.0) as f32
    } else {
        0.0
    };
    let tr_play = tr.clone();
    let tr_seek = tr.clone();
    let tr_radio = tr.clone();
    let tr_like = tr.clone();
    let tr_rep = tr.clone();
    let tr_pl = tr.clone();
    let tr_dl = tr.clone();
    let pos_ms = (snap.position_secs * 1000.0) as u64;
    let td_scroll_h = app.smooth_scroll.handle("td_scroll");

    let wave_el = interactive_waveform(
        ("td_wv", 0),
        tr.id,
        peaks.as_deref(),
        prog,
        is_this,
        app.theme.studio.wave_style,
        if is_this { Some(&snap.spectrum[..]) } else { None },
        64.0,
        84,
        pal,
        cx,
        move |this, frac, cx| {
            if this.audio.current_track().is_some_and(|c| c.id == tr_seek.id) {
                this.player_seek_fraction(frac);
            } else {
                this.player_play_at_offset(
                    vec![tr_seek.clone()],
                    0,
                    (tr_seek.duration_ms() as f64 / 1000.0) * frac as f64,
                );
            }
            cx.notify();
        },
    );

    let hero_tint = rgba_u8(
        pal.accent_rgb[0],
        pal.accent_rgb[1],
        pal.accent_rgb[2],
        if pal.is_light { 26 } else { 36 },
    );

    let stage_w = (app.viewport_size[0] - app.stage_insets[0] - app.stage_insets[1]).max(320.0);
    let pad_x = if stage_w < 860.0 { 16.0 } else { 28.0 };
    let hero_art_sz = if stage_w < 820.0 { 136.0 } else { 176.0 };

    let mut body = div()
        .id("td_scroll")
        .track_scroll(&td_scroll_h)
        .on_scroll(cx.listener(|this, ev: &gpui::ScrollEvent, _, cx| {
            let dy = f32::from(ev.delta.pixel_delta(px(52.0)).y);
            this.smooth_scroll.push_wheel_y("td_scroll", dy, None);
            cx.notify();
        }))
        .size_full()
        .min_w_0()
        .overflow_y_scroll()
        .overflow_x_hidden()
        .px(px(pad_x))
        .pt(px(78.0))
        .pb(px(118.0))
        .flex()
        .flex_col()
        .gap(px(16.0))
        .child(
            section_card(pal)
                .bg(hero_tint)
                .p(px(22.0))
                .gap(px(16.0))
                .child(
                    div()
                        .w_full()
                        .min_w_0()
                        .flex()
                        .flex_wrap()
                        .gap(px(20.0))
                        .child(div().flex_shrink_0().child(artwork_box(art, hero_art_sz, 16.0, pal)))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .justify_between()
                                .gap(px(10.0))
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap(px(6.0))
                                        .child(
                                            div()
                                                .text_2xl()
                                                .font_weight(FontWeight::BOLD)
                                                .text_color(pal.text_primary)
                                                .child(tr.title.clone()),
                                        )
                                        .child(
                                            div()
                                                .w_full()
                                                .min_w_0()
                                                .flex()
                                                .items_center()
                                                .child(artist_name_link(
                                                    "td_artist_link",
                                                    crate::views::hover_key_str("td_artist_link"),
                                                    tr.user.display_name().to_string(),
                                                    artist_id,
                                                    14.0,
                                                    FontWeight::MEDIUM,
                                                    readable_accent(pal),
                                                    pal.text_primary,
                                                    pal,
                                                    app.hub.prefs.animations_enabled
                                                        && !app.hub.prefs.performance_profile.is_lite(),
                                                    cx,
                                                )),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(pal.text_secondary)
                                                .child(format!(
                                                    "▶ {}  ·  ♥ {}  ·  {}",
                                                    format_compact_num(tr.playback_count.unwrap_or(0)),
                                                    format_compact_num(tr.likes_count.unwrap_or(0)),
                                                    format_time_ms(tr.duration_ms())
                                                )),
                                        ),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .flex_wrap()
                                        .gap(px(8.0))
                                        .child(
                                            action_pill(
                                                "td_play",
                                                if is_this && snap.state.is_active() {
                                                    loc("Pause", "Пауза")
                                                } else {
                                                    loc("Play", "Слушать")
                                                },
                                                pal.pill_active_bg,
                                                pal.pill_active_fg,
                                                pal,
                                            )
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                if is_this {
                                                    this.player_toggle_play_pause();
                                                } else {
                                                    this.player_play_single(tr_play.clone());
                                                }
                                                cx.notify();
                                            })),
                                        )
                                        .child(
                                            action_pill(
                                                "td_radio",
                                                loc("Radio", "Радио"),
                                                pal.glass,
                                                pal.text_primary,
                                                pal,
                                            )
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.player_start_track_radio(tr_radio.clone());
                                                cx.notify();
                                            })),
                                        )
                                        .child(
                                            action_pill(
                                                "td_like",
                                                if liked {
                                                    loc("♥ Liked", "♥ Лайкнуто")
                                                } else {
                                                    loc("♡ Like", "♡ Лайк")
                                                },
                                                if liked { pal.accent_soft } else { pal.glass },
                                                if liked { pal.heart_red } else { pal.text_primary },
                                                pal,
                                            )
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.trigger_like(&tr_like);
                                                cx.notify();
                                            })),
                                        )
                                        .child(
                                            action_pill(
                                                "td_rep",
                                                if reposted {
                                                    loc("↻ Reposted", "↻ Репостнуто")
                                                } else {
                                                    loc("↻ Repost", "↻ Репост")
                                                },
                                                if reposted { pal.accent_soft } else { pal.glass },
                                                pal.text_primary,
                                                pal,
                                            )
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.hub.toggle_repost(&tr_rep);
                                                cx.notify();
                                            })),
                                        )
                                        .child(
                                            action_pill("td_pl", loc("+ Playlist", "+ Плейлист"), pal.glass, pal.text_primary, pal)
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.hub.add_to_playlist_track = Some(tr_pl.clone());
                                                    cx.notify();
                                                })),
                                        )
                                        .child(
                                            action_pill("td_dl", loc("⬇ Offline", "⬇ Оффлайн"), pal.glass, pal.text_primary, pal)
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.audio.download_offline(tr_dl.clone(), None, |_| {});
                                                    this.hub.push_toast(loc("Offline download started", "Скачивание в оффлайн запущено"));
                                                    cx.notify();
                                                })),
                                        ),
                                ),
                        ),
                )
                .child(wave_el),
        );

    let mut c_sec = section_card(pal)
        .child(
            div()
                .text_base()
                .font_weight(FontWeight::BOLD)
                .text_color(pal.text_primary)
                .child(format!("{} ({})", loc("Comments", "Комментарии"), comments.len())),
        )
        .child(
            div()
                .w_full()
                .min_w_0()
                .flex()
                .gap(px(8.0))
                .child(
                    text_box_display_with_state(
                        "td_comment_box",
                        &app.hub.comment_draft,
                        loc("Write a timed comment…", "Напиши комментарий с таймкодом…"),
                        comment_focused,
                        false,
                        app.text_edits.get(ActiveTextField::CommentDraft),
                        pal,
                    )
                    .flex_1()
                    .min_w_0()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.focus_text_field(ActiveTextField::CommentDraft);
                        cx.notify();
                    })),
                )
                .child(
                    action_pill(
                        "td_post_c",
                        loc("Send", "Отправить"),
                        pal.pill_active_bg,
                        pal.pill_active_fg,
                        pal,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let body = std::mem::take(&mut this.hub.comment_draft);
                        this.hub.post_comment(tid, body, pos_ms);
                        cx.notify();
                    })),
                ),
        );
    for (ci, c) in comments.iter().take(60).enumerate() {
        let seek_s = c.timestamp_ms as f64 / 1000.0;
        let tr_for_c = tr.clone();
        let av_img = c
            .user_avatar
            .as_deref()
            .and_then(|u| app.images.get_or_load(u));
        let initial = c
            .user_name
            .trim()
            .chars()
            .next()
            .map(|ch| ch.to_uppercase().to_string())
            .unwrap_or_else(|| "♪".to_string());
        let acc = pal.accent_rgb;
        c_sec = c_sec.child(
            div()
                .id(("td_cmt", ci))
                .px(px(12.0))
                .py(px(10.0))
                .rounded(px(14.0))
                .bg(pal.surface)
                .border_1()
                .border_color(if pal.is_light {
                    rgba_u8(15, 23, 42, 16)
                } else {
                    rgba_u8(255, 255, 255, 16)
                })
                .cursor_pointer()
                .hover(|s| s.bg(pal.surface_hover))
                .flex()
                .items_start()
                .gap(px(10.0))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if this.audio.current_track().is_some_and(|cur| cur.id == tr_for_c.id) {
                        this.player_seek_seconds(seek_s);
                    } else {
                        this.player_play_at_offset(vec![tr_for_c.clone()], 0, seek_s);
                    }
                    cx.notify();
                }))
                .child({
                    let mut av_box = div()
                        .relative()
                        .w(px(30.0))
                        .h(px(30.0))
                        .flex_shrink_0()
                        .rounded(px(15.0))
                        .overflow_hidden()
                        .bg(rgba_u8(acc[0], acc[1], acc[2], if pal.is_light { 36 } else { 54 }))
                        .border_1()
                        .border_color(rgba_u8(255, 255, 255, if pal.is_light { 40 } else { 26 }))
                        .flex()
                        .items_center()
                        .justify_center()
                        .font_family("Golos Text")
                        .text_xs()
                        .font_weight(FontWeight::BOLD)
                        .text_color(pal.text_primary)
                        .child(initial);
                    if let Some(img) = av_img {
                        av_box = av_box.child(
                            gpui::img(img)
                                .absolute()
                                .inset_0()
                                .w(px(30.0))
                                .h(px(30.0))
                                .rounded(px(15.0)),
                        );
                    }
                    av_box
                })
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(3.0))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .child(
                                    div()
                                        .min_w_0()
                                        .font_family("Golos Text")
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
                                        .px(px(6.0))
                                        .py(px(1.5))
                                        .rounded(px(99.0))
                                        .bg(pal.accent_soft)
                                        .font_family("Golos Text")
                                        .text_size(px(10.5))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(pal.accent)
                                        .child(format_time_ms(c.timestamp_ms)),
                                ),
                        )
                        .child(
                            div()
                                .font_family("Golos Text")
                                .text_size(px(13.0))
                                .font_weight(FontWeight::NORMAL)
                                .line_height(px(18.0))
                                .text_color(pal.text_primary)
                                .child(c.body.clone()),
                        ),
                ),
        );
    }
    body = body.child(c_sec);
    body.into_any_element()
}

pub fn render_artist(
    app: &mut NimbusGpuiApp,
    snap: &PlaybackSnapshot,
    pal: &GpuiPalette,
    cx: &mut Context<NimbusGpuiApp>,
) -> AnyElement {
    if app.hub.loading_artist && app.hub.current_artist.is_none() {
        return div()
            .pt(px(88.0))
            .px(px(28.0))
            .text_sm()
            .text_color(pal.text_secondary)
            .child(loc("Loading profile…", "Загрузка профиля…"))
            .into_any_element();
    }
    let Some(artist) = app.hub.current_artist.clone() else {
        return div()
            .pt(px(88.0))
            .px(px(28.0))
            .text_sm()
            .text_color(pal.text_secondary)
            .child(loc("No profile selected", "Профиль не выбран"))
            .into_any_element();
    };
    let is_me = matches!(
        &app.hub.auth,
        rc_ui_core::hub::AuthPhase::Authenticated(m) if m.id == artist.profile.id
    );
    let avatar = app
        .images
        .get_or_load(artist.profile.avatar_hq().as_deref().unwrap_or(""));

    let mut uploaded = artist.top_tracks.clone();
    let seen: HashSet<u64> = uploaded.iter().map(|t| t.id).collect();
    for tr in &artist.recent_tracks {
        if !seen.contains(&tr.id) {
            uploaded.push(tr.clone());
        }
    }

    let tabs: Vec<SharedString> = if is_me {
        vec![
            SharedString::from(loc("Uploaded", "Выложено")),
            SharedString::from(loc("Playlists", "Плейлисты")),
            SharedString::from(loc("Likes", "Лайки")),
            SharedString::from(loc("Reposts", "Репосты")),
            SharedString::from(loc("Friends", "Друзья")),
        ]
    } else {
        vec![
            SharedString::from(loc("Uploaded", "Выложено")),
            SharedString::from(loc("Playlists", "Плейлисты")),
        ]
    };
    let cur_tab = (app.profile_tab as usize).min(tabs.len().saturating_sub(1));
    let tab_bar = sliding_pill_bar(
        app,
        "prof_tabs_seg",
        &tabs,
        Some(cur_tab),
        14.0,
        6.0,
        pal.glass,
        pal.glass_elevated,
        pal,
        true,
        cx,
        |this, idx, cx| {
            this.profile_tab = idx as u8;
            cx.notify();
        },
    );

    let tab_body: AnyElement = match cur_tab {
        1 => {
            let pls = if is_me {
                app.hub.playlists.clone()
            } else {
                artist.playlists.clone()
            };
            let pls_h = app.smooth_scroll.handle("prof_pls_scroll");
            let mut row = div()
                .id("prof_pls_scroll")
                .track_scroll(&pls_h)
                .on_scroll(cx.listener(|this, ev: &gpui::ScrollEvent, _, cx| {
                    let dy = f32::from(ev.delta.pixel_delta(px(52.0)).y);
                    this.smooth_scroll.push_wheel_y("prof_pls_scroll", dy, None);
                    cx.notify();
                }))
                .size_full()
                .min_w_0()
                .overflow_y_scroll()
                .overflow_x_hidden()
                .px(px(16.0))
                .pt(px(6.0))
                .pb(px(116.0));
            let mut grid = div()
                .w_full()
                .flex()
                .flex_wrap()
                .items_start()
                .content_start()
                .gap(px(16.0));
            for (i, pl) in pls.into_iter().enumerate() {
                let sub = format!("{} {}", pl.track_count, loc("tracks", "тр."));
                grid = grid.child(borderless_playlist_tile(
                    app,
                    "prof_pl",
                    i,
                    &pl,
                    sub,
                    152.0,
                    pal,
                    cx,
                ));
            }
            row = row.child(grid);
            row.into_any_element()
        }
        2 if is_me => {
            let likes = app.hub.likes_arc();
            div()
                .size_full()
                .min_w_0()
                .px(px(16.0))
                .pt(px(4.0))
                .child(render_virtualized_track_list(
                    app,
                    "prof_likes_vlist",
                    likes,
                    None,
                    false,
                    snap,
                    *pal,
                    cx,
                ))
                .into_any_element()
        }
        3 if is_me => {
            if app.hub.archive.is_none() && !app.hub.archive_loading {
                app.hub.load_archive();
            }
            let mut seen = std::collections::HashSet::new();
            let mut combined = Vec::new();
            if let Some(ref arch) = app.hub.archive {
                for t in arch {
                    if seen.insert(t.id) {
                        combined.push(t.clone());
                    }
                }
            }
            for t in &app.hub.likes {
                if app.hub.reposted_ids.contains(&t.id) && seen.insert(t.id) {
                    combined.push(t.clone());
                }
            }
            render_reposts_showcase(
                app,
                "prof_reposts",
                combined,
                app.hub.archive_loading && app.hub.archive.is_none(),
                snap,
                pal,
                cx,
            )
        }
        4 if is_me => {
            let fr_h = app.smooth_scroll.handle("prof_friends_scroll");
            let friends = app.hub.social.followings.clone();
            if friends.is_empty() {
                div()
                    .text_sm()
                    .text_color(pal.text_secondary)
                    .child(loc(
                        "Following will appear after loading the Friends section",
                        "Подписки появятся после загрузки раздела «Друзья»",
                    ))
                    .into_any_element()
            } else {
        let mut row = div()
            .id("prof_friends_scroll")
            .track_scroll(&fr_h)
            .on_scroll(cx.listener(|this, ev: &gpui::ScrollEvent, _, cx| {
                let dy = f32::from(ev.delta.pixel_delta(px(52.0)).y);
                this.smooth_scroll.push_wheel_y("prof_friends_scroll", dy, None);
                cx.notify();
            }))
            .size_full()
            .min_w_0()
            .overflow_y_scroll()
            .overflow_x_hidden()
            .px(px(16.0))
            .pt(px(6.0))
            .pb(px(116.0));
        let mut grid = div()
            .w_full()
            .flex()
            .flex_wrap()
            .items_start()
            .content_start()
            .gap(px(12.0));
        let anim_on = app.hub.prefs.animations_enabled && !app.hub.prefs.performance_profile.is_lite();
        let acc = pal.accent_rgb;
        for (i, u) in friends.into_iter().take(48).enumerate() {
            let av = app.images.get_or_load(u.avatar_url.as_deref().unwrap_or(""));
            let uid = u.id;
            let hkey = crate::views::hover_key("prof_fr_card", i);
            let ht = crate::views::hover_progress(hkey, 130.0, anim_on);
            let card_bg = if pal.is_legacy {
                crate::views::lerp_rgba(pal.card, pal.card_hover, ht)
            } else {
                crate::views::lerp_rgba(pal.glass, pal.glass_elevated, ht * 0.55)
            };
            let rim = crate::views::lerp_rgba(
                pal.glass_rim,
                rgba_u8(acc[0], acc[1], acc[2], if pal.is_light { 96 } else { 112 }),
                ht * 0.65,
            );
            let handle_txt = u.username.trim();
            let sub_line = if u.followers_count > 0 {
                format!(
                    "{} {}",
                    format_compact_num(u.followers_count),
                    loc("followers", "подп.")
                )
            } else if !handle_txt.is_empty() && handle_txt != u.display_name() {
                format!("@{handle_txt}")
            } else {
                loc("Artist", "Исполнитель").to_string()
            };
            grid = grid.child(
                div()
                    .id(("prof_fr", i))
                    .w(px(236.0))
                    .h(px(64.0))
                    .px(px(12.0))
                    .flex_shrink_0()
                    .rounded(px(16.0))
                    .bg(card_bg)
                    .border_1()
                    .border_color(rim)
                    .cursor_pointer()
                    .active(|s| s.opacity(0.80))
                    .flex()
                    .items_center()
                    .gap(px(11.0))
                    .on_hover(cx.listener(move |_, hovered: &bool, _, cx| {
                        crate::views::set_hover_state(hkey, *hovered);
                        cx.notify();
                    }))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.hub.open_artist(uid);
                        cx.notify();
                    }))
                    .child(artwork_box(av, 42.0, 21.0, pal))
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
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.text_primary)
                                    .whitespace_nowrap()
                                    .overflow_hidden()
                                    .truncate()
                                    .child(u.display_name().to_string()),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .text_size(px(10.5))
                                    .text_color(pal.text_secondary)
                                    .whitespace_nowrap()
                                    .overflow_hidden()
                                    .truncate()
                                    .child(sub_line),
                            ),
                    )
                    .child(
                        crate::assets::icon_svg("icons/forward.svg")
                            .size(px(13.0))
                            .flex_shrink_0()
                            .text_color(crate::views::lerp_rgba(
                                pal.text_muted,
                                pal.text_primary,
                                ht,
                            )),
                    ),
            );
        }
        row = row.child(grid);
        row.into_any_element()
            }
        }
        _ => div()
            .size_full()
            .min_w_0()
            .px(px(16.0))
            .pt(px(4.0))
            .child(render_virtualized_track_list(
                app,
                "artist_vlist",
                Arc::new(uploaded.clone()),
                None,
                false,
                snap,
                *pal,
                cx,
            ))
            .into_any_element(),
    };

    let prof_id = artist.profile.id;
    let prof_name = artist.profile.display_name().to_string();
    let following = app.hub.followed_ids.contains(&prof_id);
    let anim_on = app.hub.prefs.animations_enabled && !app.hub.prefs.performance_profile.is_lite();
    let artist_enter_t = crate::views::tab_transition_progress("artist_profile_enter", prof_id, anim_on);
    let tab_enter_t = crate::views::tab_transition_progress("artist_tab_enter", cur_tab as u64, anim_on);
    let enter_slide = (1.0 - artist_enter_t) * 14.0;
    let enter_op = 0.20 + 0.80 * artist_enter_t;
    let tab_slide = (1.0 - tab_enter_t) * 10.0;
    let tab_op = 0.25 + 0.75 * tab_enter_t;

    let stage_w = (app.viewport_size[0] - app.stage_insets[0] - app.stage_insets[1]).max(320.0);
    let pad_x = if stage_w < 860.0 { 16.0 } else { 32.0 };
    let is_wide = stage_w >= 960.0;
    let is_creator = artist.profile.verified || !uploaded.is_empty();
    let av_sz = if is_wide { 156.0 } else { 96.0 };
    let av_r = if is_creator { 36.0 } else { av_sz * 0.5 };
    let acc = pal.accent_rgb;
    let av_url_for_acc = artist.profile.avatar_hq().unwrap_or_default();
    let hero_acc = if !av_url_for_acc.is_empty() {
        app.images
            .accent_for_url(&av_url_for_acc)
            .map(|a| [a[0], a[1], a[2]])
            .unwrap_or(acc)
    } else {
        acc
    };
    let accent_solid = rgba_u8(hero_acc[0], hero_acc[1], hero_acc[2], 255);
    let accent_ink = readable_accent(pal);

    let handle_clean = artist.profile.username.trim();
    let show_handle = !handle_clean.is_empty() && !handle_clean.eq_ignore_ascii_case(&prof_name);
    let loc_str = match (
        artist.profile.city.as_deref().map(str::trim).filter(|s| !s.is_empty()),
        artist.profile.country_code.as_deref().map(str::trim).filter(|s| !s.is_empty()),
    ) {
        (Some(c), Some(cc)) => Some(format!("{c}, {cc}")),
        (Some(c), None) => Some(c.to_string()),
        (None, Some(cc)) => Some(cc.to_string()),
        (None, None) => None,
    };
    let bio_snippet = artist
        .profile
        .description
        .as_deref()
        .map(|s| s.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|s| !s.is_empty())
        .map(|s| {
            if s.chars().count() > 160 {
                let cut: String = s.chars().take(158).collect();
                format!("{cut}…")
            } else {
                s
            }
        });

    let role_badge = if is_me {
        loc("Your profile", "Ваш профиль")
    } else if artist.profile.verified {
        loc("Verified artist", "Подтверждённый артист")
    } else if !uploaded.is_empty() {
        loc("Creator", "Исполнитель")
    } else {
        loc("Listener", "Слушатель")
    };

    // If viewing own profile with 0 uploaded tracks on the first tab, replace the dead void with a rich Overview mosaic!
    let effective_stage_body: AnyElement = if cur_tab == 0 && is_me && uploaded.is_empty() {
        let ov_scroll_h = app.smooth_scroll.handle("prof_ov_scroll");
        let top_likes: Vec<Track> = app.hub.likes.iter().take(4).cloned().collect();
        let top_likes_q = app.hub.likes_arc();
        let top_reps: Vec<Track> = app
            .hub
            .archive
            .as_ref()
            .map(|a| a.iter().take(4).cloned().collect())
            .unwrap_or_default();
        let top_reps_q = Arc::new(app.hub.archive.clone().unwrap_or_default());
        let top_pls: Vec<rc_core::Playlist> = app.hub.playlists.iter().take(4).cloned().collect();

        let mut ov = div()
            .id("prof_ov_scroll")
            .track_scroll(&ov_scroll_h)
            .on_scroll(cx.listener(|this, ev: &gpui::ScrollEvent, _, cx| {
                let dy = f32::from(ev.delta.pixel_delta(px(52.0)).y);
                this.smooth_scroll.push_wheel_y("prof_ov_scroll", dy, None);
                cx.notify();
            }))
            .size_full()
            .min_w_0()
            .overflow_y_scroll()
            .overflow_x_hidden()
            .px(px(16.0))
            .pt(px(6.0))
            .pb(px(124.0))
            .flex()
            .flex_col()
            .gap(px(22.0));

        // 1. Recent Favorites ranked magazine block
        if !top_likes.is_empty() {
            let mut rows = div().flex_1().min_w_0().flex().flex_col().gap(px(6.0));
            for (li, tr) in top_likes.iter().enumerate() {
                let l_art = app
                    .images
                    .get_or_load(tr.small_artwork_url().as_deref().unwrap_or(""));
                let q_play = Arc::clone(&top_likes_q);
                let is_playing = snap.current_track.as_ref().is_some_and(|c| c.id == tr.id);
                let rk_hkey = crate::views::hover_key("prof_ov_lk", li);
                let rk_ht = crate::views::hover_progress(rk_hkey, 130.0, anim_on);
                rows = rows.child(
                    div()
                        .id(("prof_ov_lk", li))
                        .h(px(56.0))
                        .px(px(12.0))
                        .rounded(px(14.0))
                        .bg(if is_playing {
                            rgba_u8(acc[0], acc[1], acc[2], if pal.is_light { 34 } else { 44 })
                        } else {
                            crate::views::lerp_rgba(pal.glass, pal.glass_elevated, rk_ht * 0.65)
                        })
                        .border_1()
                        .border_color(if is_playing {
                            rgba_u8(acc[0], acc[1], acc[2], 120)
                        } else {
                            crate::views::lerp_rgba(pal.glass_rim, rgba_u8(255, 255, 255, 72), rk_ht * 0.6)
                        })
                        .cursor_pointer()
                        .active(|s| s.opacity(0.82))
                        .on_hover(cx.listener(move |_, hovered: &bool, _, cx| {
                            crate::views::set_hover_state(rk_hkey, *hovered);
                            cx.notify();
                        }))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.player_play_queue((*q_play).clone(), li);
                            cx.notify();
                        }))
                        .flex()
                        .items_center()
                        .gap(px(12.0))
                        .child(
                            div()
                                .w(px(26.0))
                                .text_size(px(16.0))
                                .font_weight(FontWeight::BOLD)
                                .text_color(if is_playing {
                                    accent_ink
                                } else {
                                    pal.text_muted
                                })
                                .child(format!("{:02}", li + 1)),
                        )
                        .child(artwork_box(l_art, 38.0, 9.0, pal))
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
                                        .text_xs()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(if is_playing { accent_ink } else { pal.text_primary })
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
                        )
                        .child(
                            div()
                                .text_size(px(11.0))
                                .text_color(pal.text_muted)
                                .child(format_time_ms(tr.duration_ms())),
                        ),
                );
            }

            // 2x2 Mosaic Collage card on the left of Favorites.
            // Each quadrant image gets the exact matching outer corner radius so nothing ever
            // pokes out past the rounded frame (GPUI overflow_hidden clips rects, not rounded SDF).
            let mosaic_arts: Vec<Option<Arc<gpui::Image>>> = (0..4)
                .map(|i| {
                    top_likes
                        .get(i)
                        .and_then(|t| t.best_artwork_url().or_else(|| t.small_artwork_url()))
                        .and_then(|u| app.images.get_or_load(&u))
                })
                .collect();
            let q_mosaic = Arc::clone(&top_likes_q);
            let mosaic_r = 20.0_f32;
            let mosaic_cell = |art: Option<Arc<gpui::Image>>,
                               tl: f32,
                               tr: f32,
                               bl: f32,
                               br: f32|
             -> AnyElement {
                let mut cell = div()
                    .w(px(118.0))
                    .h(px(118.0))
                    .flex_shrink_0()
                    .overflow_hidden()
                    .rounded_tl(px(tl))
                    .rounded_tr(px(tr))
                    .rounded_bl(px(bl))
                    .rounded_br(px(br));
                if let Some(image) = art {
                    cell.child(
                        gpui::img(image)
                            .w(px(118.0))
                            .h(px(118.0))
                            .object_fit(gpui::ObjectFit::Cover)
                            .rounded_tl(px(tl))
                            .rounded_tr(px(tr))
                            .rounded_bl(px(bl))
                            .rounded_br(px(br)),
                    )
                    .into_any_element()
                } else {
                    cell = cell
                        .bg(pal.surface)
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            icon_svg("icons/nimbus.svg")
                                .size(px(28.0))
                                .text_color(pal.text_muted),
                        );
                    cell.into_any_element()
                }
            };
            let mosaic_card = div()
                .id("prof_ov_mosaic")
                .relative()
                .w(px(236.0))
                .h(px(236.0))
                .flex_shrink_0()
                .rounded(px(mosaic_r))
                .shadow(vec![gpui::BoxShadow {
                    color: rgba_u8(0, 0, 0, if pal.is_light { 22 } else { 78 }).into(),
                    offset: gpui::point(px(0.0), px(8.0)),
                    blur_radius: px(22.0),
                    spread_radius: px(-4.0),
                    inset: false,
                }])
                .cursor_pointer()
                .active(|s| s.opacity(0.86))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if !q_mosaic.is_empty() {
                        this.player_play_queue((*q_mosaic).clone(), 0);
                    }
                    cx.notify();
                }))
                .flex()
                .flex_col()
                .child(
                    div()
                        .flex()
                        .w(px(236.0))
                        .h(px(118.0))
                        .child(mosaic_cell(mosaic_arts[0].clone(), mosaic_r, 0.0, 0.0, 0.0))
                        .child(mosaic_cell(mosaic_arts[1].clone(), 0.0, mosaic_r, 0.0, 0.0)),
                )
                .child(
                    div()
                        .flex()
                        .w(px(236.0))
                        .h(px(118.0))
                        .child(mosaic_cell(mosaic_arts[2].clone(), 0.0, 0.0, mosaic_r, 0.0))
                        .child(mosaic_cell(mosaic_arts[3].clone(), 0.0, 0.0, 0.0, mosaic_r)),
                )
                .child(
                    div()
                        .absolute()
                        .inset_0()
                        .rounded(px(mosaic_r))
                        .border_1()
                        .border_color(pal.glass_rim),
                );

            ov = ov.child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(px(12.0))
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
                                    .child(loc("Recent rotation", "Недавно в лайках")),
                            )
                            .child(
                                div()
                                    .id("prof_ov_to_likes")
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(accent_ink)
                                    .cursor_pointer()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.profile_tab = 2;
                                        cx.notify();
                                    }))
                                    .child(format!("{} {}", loc("All", "Все"), app.hub.likes.len())),
                            ),
                    )
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .flex_wrap()
                            .items_start()
                            .gap(px(16.0))
                            .child(mosaic_card)
                            .child(rows),
                    ),
            );
        }

        // 2. Reposts highlight strip
        if !top_reps.is_empty() {
            let mut rep_row = div().w_full().flex().flex_wrap().gap(px(12.0));
            for (ri, tr) in top_reps.iter().enumerate() {
                let r_art = app
                    .images
                    .get_or_load(tr.best_artwork_url().or_else(|| tr.small_artwork_url()).as_deref().unwrap_or(""));
                let q_r = Arc::clone(&top_reps_q);
                let rhkey = crate::views::hover_key("prof_ov_rep", ri);
                let rht = crate::views::hover_progress(rhkey, 135.0, anim_on);
                rep_row = rep_row.child(
                    div()
                        .id(("prof_ov_rep", ri))
                        .w(px(210.0))
                        .p(px(10.0))
                        .rounded(px(16.0))
                        .bg(crate::views::lerp_rgba(pal.glass, pal.glass_elevated, rht * 0.65))
                        .border_1()
                        .border_color(crate::views::lerp_rgba(
                            pal.glass_rim,
                            rgba_u8(hero_acc[0], hero_acc[1], hero_acc[2], 128),
                            rht * 0.7,
                        ))
                        .cursor_pointer()
                        .on_hover(cx.listener(move |_, hovered: &bool, _, cx| {
                            crate::views::set_hover_state(rhkey, *hovered);
                            cx.notify();
                        }))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.player_play_queue((*q_r).clone(), ri);
                            cx.notify();
                        }))
                        .flex()
                        .items_center()
                        .gap(px(10.0))
                        .child(artwork_box(r_art, 44.0, 10.0, pal))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(2.0))
                                .child(
                                    div()
                                        .w_full()
                                        .text_xs()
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
                                        .text_size(px(10.5))
                                        .text_color(pal.text_secondary)
                                        .whitespace_nowrap()
                                        .overflow_hidden()
                                        .truncate()
                                        .child(tr.user.display_name().to_string()),
                                ),
                        ),
                );
            }
            ov = ov.child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(px(12.0))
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
                                    .child(loc("On the crate", "На полке репостов")),
                            )
                            .child(
                                div()
                                    .id("prof_ov_to_reps")
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(accent_ink)
                                    .cursor_pointer()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.profile_tab = 3;
                                        cx.notify();
                                    }))
                                    .child(loc("Open crate", "Открыть полку")),
                            ),
                    )
                    .child(rep_row),
            );
        }

        // 3. Playlists quick shelf
        if !top_pls.is_empty() {
            let mut pl_row = div().w_full().flex().flex_wrap().gap(px(14.0));
            for (pi, pl) in top_pls.iter().enumerate() {
                let sub = format!("{} {}", pl.track_count, loc("tracks", "тр."));
                pl_row = pl_row.child(borderless_playlist_tile(
                    app,
                    "prof_ov_pl",
                    pi,
                    pl,
                    sub,
                    148.0,
                    pal,
                    cx,
                ));
            }
            ov = ov.child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(px(12.0))
                    .child(
                        div()
                            .text_base()
                            .font_weight(FontWeight::BOLD)
                            .text_color(pal.text_primary)
                            .child(loc("Playlists", "Плейлисты")),
                    )
                    .child(pl_row),
            );
        }

        ov.into_any_element()
    } else {
        tab_body
    };

    // Action buttons for the left identity rail
    let primary_queue: Arc<Vec<Track>> = if !uploaded.is_empty() {
        Arc::new(uploaded.clone())
    } else if is_me {
        app.hub.likes_arc()
    } else {
        Arc::new(Vec::new())
    };
    let primary_play_lbl = if !uploaded.is_empty() {
        loc("Play top", "Слушать топ")
    } else {
        loc("Play likes", "Слушать лайки")
    };
    let prof_name_follow = prof_name.clone();
    let mut rail_actions = div().w_full().flex().flex_col().gap(px(8.0));
    if !primary_queue.is_empty() {
        let q_main = Arc::clone(&primary_queue);
        let q_shuf = Arc::clone(&primary_queue);
        let pm_hkey = crate::views::hover_key_str("prof_rail_play");
        let pm_ht = crate::views::hover_progress(pm_hkey, 130.0, anim_on);
        let (pm_dip, pm_flash) = crate::views::btn_press_envelope(pm_hkey, anim_on);
        rail_actions = rail_actions.child(
            div()
                .w_full()
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(
                    div()
                        .id("prof_rail_play")
                        .flex_1()
                        .h(px((40.0 + pm_dip * 2.5).clamp(35.0, 43.0)))
                        .px(px(14.0))
                        .rounded(px(14.0))
                        .bg(crate::views::lerp_rgba(
                            pal.pill_active_bg,
                            accent_solid,
                            pm_ht * 0.45 + pm_flash * 0.35,
                        ))
                        .border_1()
                        .border_color(rgba_u8(255, 255, 255, if pal.is_light { 44 } else { 66 }))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .justify_center()
                        .gap(px(7.0))
                        .on_hover(cx.listener(move |_, hovered: &bool, _, cx| {
                            crate::views::set_hover_state(pm_hkey, *hovered);
                            cx.notify();
                        }))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            crate::views::trigger_btn_press(pm_hkey);
                            this.player_play_queue((*q_main).clone(), 0);
                            cx.notify();
                        }))
                        .child(
                            icon_svg("icons/play.svg")
                                .size(px(13.0))
                                .text_color(pal.pill_active_fg),
                        )
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::BOLD)
                                .text_color(pal.pill_active_fg)
                                .child(primary_play_lbl),
                        ),
                )
                .child(
                    crate::views::icon_btn_smooth(
                        "prof_rail_shuf",
                        "prof_rail_shuf",
                        "icons/shuffle.svg",
                        40.0,
                        16.0,
                        pal.text_secondary,
                        pal.text_primary,
                        pal.glass,
                        pal.glass_elevated,
                        0.10,
                        anim_on,
                        cx,
                    )
                    .rounded(px(14.0))
                    .border_1()
                    .border_color(pal.glass_rim)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !q_shuf.is_empty() {
                            if !this.audio.snapshot().shuffle {
                                this.audio.toggle_shuffle();
                            }
                            let seed = std::time::SystemTime::now()
                                .duration_since(std::time::UNIX_EPOCH)
                                .map(|d| d.subsec_nanos() as usize)
                                .unwrap_or(0);
                            this.player_play_queue((*q_shuf).clone(), seed % q_shuf.len());
                        }
                        cx.notify();
                    })),
                ),
        );
    }
    if !is_me {
        rail_actions = rail_actions.child(
            crate::views::action_pill_smooth(
                "art_follow_btn",
                "art_follow_btn",
                if following {
                    loc("Following", "Вы подписаны")
                } else {
                    loc("Follow", "Подписаться")
                },
                if following { pal.glass_elevated } else { pal.glass },
                pal.glass_elevated,
                if following { accent_ink } else { pal.text_primary },
                pal.text_primary,
                pal,
                anim_on,
                cx,
            )
            .w_full()
            .h(px(38.0))
            .rounded(px(14.0))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.hub.toggle_follow(prof_id, &prof_name_follow);
                cx.notify();
            })),
        );
    }

    // Typographic 3-column stat ledger separated by subtle vertical hairlines (zero pill clutter!)
    let metric_col = |num: String, lbl: &'static str| {
        div()
            .flex_1()
            .flex()
            .flex_col()
            .gap(px(1.5))
            .child(
                div()
                    .text_size(px(20.0))
                    .font_weight(FontWeight::BOLD)
                    .text_color(pal.text_primary)
                    .child(num),
            )
            .child(
                div()
                    .text_size(px(10.5))
                    .text_color(pal.text_muted)
                    .child(lbl),
            )
    };
    let stat_ledger = div()
        .w_full()
        .py(px(12.0))
        .border_t_1()
        .border_b_1()
        .border_color(pal.border)
        .flex()
        .items_center()
        .gap(px(12.0))
        .child(metric_col(
            format_compact_num(artist.profile.followers_count),
            loc("followers", "подп."),
        ))
        .child(div().w(px(1.0)).h(px(28.0)).bg(pal.border))
        .child(metric_col(
            format_compact_num(uploaded.len() as u64),
            loc("tracks", "треков"),
        ))
        .child(div().w(px(1.0)).h(px(28.0)).bg(pal.border))
        .child(metric_col(
            format_compact_num(if is_me {
                app.hub.likes.len() as u64
            } else {
                artist.profile.likes_count
            }),
            loc("likes", "лайков"),
        ));

    let identity_rail = div()
        .w(px(if is_wide { 268.0 } else { stage_w - pad_x * 2.0 }))
        .flex_shrink_0()
        .flex()
        .flex_col()
        .gap(px(16.0))
        .child(
            div()
                .flex()
                .flex_col()
                .items_start()
                .gap(px(14.0))
                // Architectural portrait with clean centered shadow — zero thick white border or red box!
                .child(
                    div()
                        .rounded(px(av_r))
                        .shadow(vec![gpui::BoxShadow {
                            color: rgba_u8(0, 0, 0, if pal.is_light { 28 } else { 112 }).into(),
                            offset: gpui::point(px(0.0), px(12.0)),
                            blur_radius: px(32.0),
                            spread_radius: px(-8.0),
                            inset: false,
                        }])
                        .child(artwork_box(avatar, av_sz, av_r, pal)),
                )
                .child(
                    div()
                        .w_full()
                        .flex()
                        .flex_col()
                        .gap(px(5.0))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .children(artist.profile.verified.then(|| {
                                    icon_svg("icons/check.svg")
                                        .size(px(12.0))
                                        .text_color(accent_ink)
                                }))
                                .child(
                                    div()
                                        .text_size(px(11.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(accent_ink)
                                        .child(role_badge),
                                ),
                        )
                        .child(
                            div()
                                .w_full()
                                .text_size(px(if is_wide { 32.0 } else { 28.0 }))
                                .line_height(px(if is_wide { 36.0 } else { 32.0 }))
                                .font_weight(FontWeight::BOLD)
                                .text_color(pal.text_primary)
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .truncate()
                                .child(prof_name.clone()),
                        )
                        .children((show_handle || loc_str.is_some()).then(|| {
                            let meta = match (show_handle, loc_str) {
                                (true, Some(ls)) => format!("@{handle_clean} · {ls}"),
                                (true, None) => format!("@{handle_clean}"),
                                (false, Some(ls)) => ls,
                                (false, None) => String::new(),
                            };
                            div()
                                .text_xs()
                                .text_color(pal.text_muted)
                                .child(meta)
                        }))
                        .children(app.hub.artist_nimbus_status.get(&prof_id).filter(|s| s.registered).map(|st| {
                            let now_secs = std::time::SystemTime::now()
                                .duration_since(std::time::UNIX_EPOCH)
                                .map(|d| d.as_secs() as i64)
                                .unwrap_or(0);
                            let online = st.share_presence && st.is_online;
                            let playing_title = if online && st.is_playing {
                                st.track_title
                                    .as_deref()
                                    .map(str::trim)
                                    .filter(|s| !s.is_empty())
                                    .map(str::to_owned)
                            } else {
                                None
                            };
                            let status_suffix = if !st.share_presence {
                                None
                            } else if st.is_online {
                                Some(loc("online", "онлайн").to_string())
                            } else if let Some(ts) = st.last_active_at {
                                let diff = (now_secs - ts).max(0);
                                let ago = if diff < 60 {
                                    loc("just now", "только что").to_string()
                                } else if diff < 3600 {
                                    format!("{} {}", diff / 60, loc("min ago", "мин назад"))
                                } else if diff < 86_400 {
                                    format!("{} {}", diff / 3600, loc("h ago", "ч назад"))
                                } else if diff < 86_400 * 2 {
                                    loc("yesterday", "вчера").to_string()
                                } else {
                                    format!("{} {}", diff / 86_400, loc("d ago", "дн назад"))
                                };
                                Some(ago)
                            } else {
                                None
                            };
                            let dot_col = if online {
                                rgba_u8(74, 222, 128, 255)
                            } else {
                                pal.text_muted
                            };
                            let dot_ring = rgba_u8(74, 222, 128, if pal.is_light { 42 } else { 52 });
                            let acc = pal.accent_rgb;
                            let shell_bg = if pal.is_light {
                                let c = rc_ui_core::theme::adaptive_tint_rgb(245, acc, 0.22, None);
                                rgba_u8(c[0], c[1], c[2], 188)
                            } else {
                                let c = rc_ui_core::theme::adaptive_tint_rgb(26, acc, 0.34, None);
                                rgba_u8(c[0], c[1], c[2], 152)
                            };
                            let shell_rim = if pal.is_light {
                                rgba_u8(acc[0], acc[1], acc[2], 78)
                            } else {
                                rgba_u8(acc[0], acc[1], acc[2], 96)
                            };
                            let has_second_line = playing_title.is_some();
                            let mut card = div()
                                .mt(px(6.0))
                                .w_full()
                                .max_w(px(236.0))
                                .px(px(11.0))
                                .py(px(if has_second_line { 8.0 } else { 6.0 }))
                                .rounded(px(if has_second_line { 14.0 } else { 999.0 }))
                                .bg(shell_bg)
                                .border_1()
                                .border_color(shell_rim)
                                .shadow(vec![gpui::BoxShadow {
                                    color: rgba_u8(0, 0, 0, if pal.is_light { 12 } else { 42 }).into(),
                                    offset: gpui::point(px(0.0), px(4.0)),
                                    blur_radius: px(14.0),
                                    spread_radius: px(0.0),
                                    inset: false,
                                }])
                                .flex()
                                .flex_col()
                                .gap(px(4.0))
                                .child(
                                    div()
                                        .w_full()
                                        .min_w_0()
                                        .flex()
                                        .items_center()
                                        .gap(px(7.0))
                                        .child(
                                            div()
                                                .w(px(12.0))
                                                .h(px(12.0))
                                                .flex_shrink_0()
                                                .rounded(px(999.0))
                                                .bg(if online {
                                                    dot_ring
                                                } else {
                                                    rgba_u8(0, 0, 0, 0)
                                                })
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .child(
                                                    div()
                                                        .w(px(6.0))
                                                        .h(px(6.0))
                                                        .rounded(px(999.0))
                                                        .bg(dot_col),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .flex_shrink_0()
                                                .font_family("Golos Text")
                                                .text_size(px(11.5))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(pal.text_primary)
                                                .child("Nimbus"),
                                        )
                                        .children(status_suffix.map(|s| {
                                            div()
                                                .min_w_0()
                                                .font_family("Golos Text")
                                                .text_size(px(11.0))
                                                .font_weight(FontWeight::NORMAL)
                                                .text_color(if online {
                                                    if pal.is_light {
                                                        rgba_u8(22, 163, 74, 255)
                                                    } else {
                                                        rgba_u8(134, 239, 172, 230)
                                                    }
                                                } else {
                                                    pal.text_muted
                                                })
                                                .whitespace_nowrap()
                                                .overflow_hidden()
                                                .truncate()
                                                .child(s)
                                        })),
                                );
                            if let Some(title) = playing_title {
                                card = card.child(
                                    div()
                                        .w_full()
                                        .min_w_0()
                                        .pl(px(19.0))
                                        .flex()
                                        .items_center()
                                        .gap(px(5.0))
                                        .child(
                                            icon_svg("icons/wave.svg")
                                                .size(px(10.5))
                                                .flex_shrink_0()
                                                .text_color(readable_accent(pal)),
                                        )
                                        .child(
                                            div()
                                                .min_w_0()
                                                .font_family("Golos Text")
                                                .text_size(px(11.0))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(pal.text_secondary)
                                                .whitespace_nowrap()
                                                .overflow_hidden()
                                                .truncate()
                                                .child(title),
                                        ),
                                );
                            }
                            card
                        })),
                ),
        )
        .child(stat_ledger)
        .children(bio_snippet.map(|bio| {
            div()
                .text_xs()
                .line_height(px(17.5))
                .text_color(pal.text_secondary)
                .child(bio)
        }))
        .child(rail_actions);

    let right_stage = div()
        .flex_1()
        .min_w_0()
        .h_full()
        .overflow_hidden()
        .flex()
        .flex_col()
        .gap(px(16.0))
        .child(
            div()
                .w_full()
                .px(px(16.0))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_between()
                .child(tab_bar),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .pt(px(tab_slide))
                .opacity(tab_op)
                .overflow_hidden()
                .child(effective_stage_body),
        );

    let layout = if is_wide {
        div()
            .size_full()
            .min_w_0()
            .overflow_hidden()
            .flex()
            .flex_row()
            .items_start()
            .gap(px(18.0))
            .child(identity_rail)
            .child(right_stage)
    } else {
        div()
            .size_full()
            .min_w_0()
            .overflow_hidden()
            .flex()
            .flex_col()
            .gap(px(20.0))
            .child(identity_rail)
            .child(right_stage)
    };

    div()
        .size_full()
        .min_w_0()
        .overflow_hidden()
        .px(px(pad_x))
        .pt(px(80.0 + enter_slide))
        .pb(px(10.0))
        .opacity(enter_op)
        .child(layout)
        .into_any_element()
}

pub fn render_playlist_detail(
    app: &mut NimbusGpuiApp,
    snap: &PlaybackSnapshot,
    pal: &GpuiPalette,
    cx: &mut Context<NimbusGpuiApp>,
) -> AnyElement {
    if app.hub.loading_playlist_detail && app.hub.current_playlist.is_none() {
        return div()
            .pt(px(88.0))
            .px(px(28.0))
            .text_sm()
            .text_color(pal.text_secondary)
            .child(loc("Loading collection…", "Загрузка подборки…"))
            .into_any_element();
    }
    let Some(pl) = app.hub.current_playlist.clone() else {
        return div()
            .pt(px(88.0))
            .px(px(28.0))
            .text_sm()
            .text_color(pal.text_secondary)
            .child(loc("Nothing selected", "Ничего не выбрано"))
            .into_any_element();
    };
    let is_album = pl.is_album_or_release();
    let kind_lbl = loc(pl.release_kind_en(), pl.release_kind_ru());
    let q_norm = app.hub.playlist_filter_query.trim().to_lowercase();
    let filtered: Vec<Track> = if q_norm.is_empty() {
        pl.tracks.clone()
    } else {
        pl.tracks
            .iter()
            .filter(|t| {
                t.title.to_lowercase().contains(&q_norm)
                    || t.user.display_name().to_lowercase().contains(&q_norm)
            })
            .cloned()
            .collect()
    };
    let total_ms: u64 = pl.tracks.iter().map(|t| t.duration_ms()).sum();
    let total_dur = format_total_duration(total_ms);
    let track_count_lbl = format!(
        "{} {}",
        pl.tracks.len(),
        loc("tracks", "тр.")
    );
    let tracks_arc = Arc::new(filtered);
    let play_all = Arc::clone(&tracks_arc);
    let shuffle_q = Arc::clone(&tracks_arc);
    let pl_id = pl.id;
    let owner_id = pl.user.id;
    let owner_name = pl.user.display_name().to_string();
    let is_mine = app.hub.api.current_profile().is_some_and(|u| u.id == pl.user.id);
    let focused = app.active_field == ActiveTextField::PlaylistFilter;

    let pl_title_clean = crate::views::clean_playlist_title(&pl.title).to_string();
    let pl_title_all = pl_title_clean.clone();
    let pl_title_shuf = pl_title_clean.clone();
    let anim_on = app.hub.prefs.animations_enabled && !app.hub.prefs.performance_profile.is_lite();
    let acc = pal.accent_rgb;

    let stage_w = (app.viewport_size[0] - app.stage_insets[0] - app.stage_insets[1]).max(320.0);
    let pad_x = if stage_w < 860.0 { 16.0 } else { 32.0 };
    let is_compact = stage_w < 780.0;
    let cover_sz = if is_compact { 132.0 } else { 184.0 };
    let title_sz = if is_compact { 26.0 } else { 38.0 };
    let title_lh = if is_compact { 30.0 } else { 42.0 };

    let play_hkey = crate::views::hover_key_str("pld_play_all");
    let play_ht = crate::views::hover_progress(play_hkey, 130.0, anim_on);
    let play_bg = crate::views::lerp_rgba(
        pal.pill_active_bg,
        if pal.is_light {
            rgba_u8(36, 36, 40, 255)
        } else {
            rgba_u8(255, 255, 255, 255)
        },
        play_ht * 0.45,
    );

    let mut header_btns = div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(10.0))
        .child(
            div()
                .id("pld_play_all")
                .h(px(40.0))
                .px(px(20.0))
                .rounded(px(999.0))
                .bg(play_bg)
                .cursor_pointer()
                .active(|s| s.opacity(0.78))
                .shadow(vec![gpui::BoxShadow {
                    color: rgba_u8(0, 0, 0, if pal.is_light { 24 } else { 68 }).into(),
                    offset: gpui::point(px(0.0), px(6.0)),
                    blur_radius: px(16.0),
                    spread_radius: px(0.0),
                    inset: false,
                }])
                .flex()
                .items_center()
                .gap(px(8.0))
                .on_hover(cx.listener(move |_, hovered: &bool, _, cx| {
                    crate::views::set_hover_state(play_hkey, *hovered);
                    cx.notify();
                }))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if !this.hub.jam_is_guest() {
                        this.audio
                            .set_discord_context_title(Some(pl_title_all.clone()));
                    }
                    this.player_play_queue((*play_all).clone(), 0);
                    cx.notify();
                }))
                .child(
                    icon_svg("icons/play.svg")
                        .size(px(14.0))
                        .text_color(pal.pill_active_fg),
                )
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(pal.pill_active_fg)
                        .child(loc("Play all", "Слушать всё")),
                ),
        )
        .child(
            crate::views::action_pill_smooth(
                "pld_shuffle",
                "pld_shuffle",
                loc("Shuffle", "Вперемешку"),
                if pal.is_legacy { pal.surface } else { pal.glass },
                if pal.is_legacy {
                    pal.surface_hover
                } else {
                    pal.glass_elevated
                },
                pal.text_primary,
                pal.text_primary,
                pal,
                anim_on,
                cx,
            )
            .h(px(40.0))
            .px(px(16.0))
            .on_click(cx.listener(move |this, _, _, cx| {
                if !shuffle_q.is_empty() {
                    let seed = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.subsec_nanos() as usize)
                        .unwrap_or(1);
                    let start = seed % shuffle_q.len();
                    if !this.hub.jam_is_guest() {
                        this.audio
                            .set_discord_context_title(Some(pl_title_shuf.clone()));
                    }
                    if !this.audio.snapshot().shuffle {
                        this.audio.toggle_shuffle();
                    }
                    this.player_play_queue((*shuffle_q).clone(), start);
                }
                cx.notify();
            })),
        );

    if is_mine {
        let del_lbl = if is_album {
            loc("Delete album", "Удалить альбом")
        } else {
            loc("Delete playlist", "Удалить плейлист")
        };
        header_btns = header_btns.child(
            crate::views::action_pill_smooth(
                "pld_del",
                "pld_del",
                del_lbl,
                rgba_u8(0, 0, 0, 0),
                rgba_u8(239, 68, 68, if pal.is_light { 24 } else { 32 }),
                pal.err_red,
                pal.err_red,
                pal,
                anim_on,
                cx,
            )
            .h(px(40.0))
            .px(px(15.0))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.hub.delete_playlist_by_id(pl_id);
                cx.notify();
            })),
        );
    }

    let art_pl = app
        .images
        .get_or_load(pl.best_artwork_url().as_deref().unwrap_or(""));

    let ambient_wash = gpui::linear_gradient(
        180.0,
        gpui::linear_color_stop(
            rgba_u8(acc[0], acc[1], acc[2], if pal.is_light { 24 } else { 32 }),
            0.0,
        ),
        gpui::linear_color_stop(rgba_u8(acc[0], acc[1], acc[2], 0), 1.0),
    );

    // Open, airy editorial hero directly on the canvas — clean single soft shadow, zero hard gradient band!
    let hero = div()
        .w_full()
        .flex_shrink_0()
        .pt(px(if is_compact { 6.0 } else { 14.0 }))
        .pb(px(if is_compact { 14.0 } else { 24.0 }))
        .flex()
        .items_end()
        .gap(px(if is_compact { 18.0 } else { 28.0 }))
        .child(
            div()
                .flex_shrink_0()
                .rounded(px(18.0))
                .shadow(vec![gpui::BoxShadow {
                    color: rgba_u8(0, 0, 0, if pal.is_light { 24 } else { 84 }).into(),
                    offset: gpui::point(px(0.0), px(8.0)),
                    blur_radius: px(24.0),
                    spread_radius: px(-4.0),
                    inset: false,
                }])
                .child(artwork_box(art_pl, cover_sz, 18.0, pal)),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .pb(px(4.0))
                .flex()
                .flex_col()
                .gap(px(10.0))
                .child(
                    div()
                        .text_size(px(13.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(pal.text_secondary)
                        .child(kind_lbl),
                )
                .child(
                    div()
                        .w_full()
                        .text_size(px(title_sz))
                        .line_height(px(title_lh))
                        .font_weight(FontWeight::BOLD)
                        .text_color(pal.text_primary)
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .truncate()
                        .child(pl_title_clean),
                )
                .child(
                    div()
                        .w_full()
                        .min_w_0()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap(px(7.0))
                        .child(artist_name_link(
                            "pld_owner_artist",
                            crate::views::hover_key_str("pld_owner_artist"),
                            owner_name,
                            owner_id,
                            13.0,
                            FontWeight::SEMIBOLD,
                            pal.text_primary,
                            readable_accent(pal),
                            pal,
                            anim_on,
                            cx,
                        ))
                        .child(
                            div()
                                .text_xs()
                                .text_color(pal.text_muted)
                                .child("·"),
                        )
                        .child(
                            div()
                                .text_size(px(13.0))
                                .text_color(pal.text_secondary)
                                .child(track_count_lbl),
                        )
                        .children((total_ms > 0).then(|| {
                            div()
                                .flex()
                                .items_center()
                                .gap(px(7.0))
                                .child(div().text_xs().text_color(pal.text_muted).child("·"))
                                .child(
                                    div()
                                        .text_size(px(13.0))
                                        .text_color(pal.text_secondary)
                                        .child(total_dur),
                                )
                        })),
                )
                .child(
                    div()
                        .pt(px(8.0))
                        .w_full()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .justify_between()
                        .gap(px(12.0))
                        .child(header_btns)
                        .child(
                            text_box_display_with_state(
                                "pld_filter",
                                &app.hub.playlist_filter_query,
                                loc("Filter tracks…", "Фильтр треков…"),
                                focused,
                                false,
                                app.text_edits.get(ActiveTextField::PlaylistFilter),
                                pal,
                            )
                            .w(px(if is_compact { 176.0 } else { 220.0 }))
                            .flex_shrink_0()
                            .rounded(px(999.0))
                            .bg(pal.glass)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.focus_text_field(ActiveTextField::PlaylistFilter);
                                cx.notify();
                            })),
                        ),
                ),
        );

    // Aligned table header matching the exact column geometry of `Editorial` rows below:
    // px(14) + w(28) index + gap(14) + optional (w(40) art + gap(14)) + title ... + w(44) time
    let mut left_hdr = div()
        .flex()
        .items_center()
        .gap(px(14.0))
        .child(div().w(px(28.0)).text_center().child("#"));
    if !is_album {
        left_hdr = left_hdr.child(div().w(px(40.0)).flex_shrink_0());
    }
    left_hdr = left_hdr.child(loc("Title", "Название"));

    let list_header = div()
        .w_full()
        .flex_shrink_0()
        .h(px(34.0))
        .px(px(14.0))
        .mb(px(6.0))
        .border_b_1()
        .border_color(pal.border)
        .flex()
        .items_center()
        .justify_between()
        .text_size(px(11.5))
        .font_weight(FontWeight::MEDIUM)
        .text_color(pal.text_muted)
        .child(left_hdr)
        .child(
            div()
                .w(px(44.0))
                .text_right()
                .child(loc("Time", "Время")),
        );

    // Also ensure recommendations kick off if the playlist was already open (e.g. after back navigation).
    if !is_album
        && is_mine
        && app.hub.playlist_recs_for_id != Some(pl_id)
        && !app.hub.playlist_recs_loading
    {
        app.hub.request_playlist_recommendations(false);
    }

    let _ = ambient_wash;

    if !is_album && is_mine {
        // Unified scrollable layout: hero + editorial track list + vibe-matched recommendations
        // seamlessly flowing in one scroll container (no empty void on short playlists, no nested scrollbars).
        let scroll_id = "pld_scroll";
        let scroll_h = app.smooth_scroll.handle(scroll_id);
        let scroll_y = (-app.smooth_scroll.current_y(scroll_id)).max(0.0);
        let est_view_h = app.viewport_size[1].max(720.0);
        let cur_id = snap.current_track.as_ref().map(|t| t.id);
        let is_active = snap.state.is_active();
        let active_accent = readable_accent(pal);
        let transp = rgba_u8(0, 0, 0, 0);
        let active_row_bg = rgba_u8(acc[0], acc[1], acc[2], if pal.is_light { 24 } else { 32 });
        let active_row_rim = rgba_u8(acc[0], acc[1], acc[2], if pal.is_light { 86 } else { 98 });
        let ed_hov_bg = if pal.is_light {
            rgba_u8(255, 255, 255, 92)
        } else {
            rgba_u8(255, 255, 255, 28)
        };
        let ed_active_hov_bg = rgba_u8(acc[0], acc[1], acc[2], if pal.is_light { 42 } else { 54 });
        let row_h: f32 = 60.0;
        let track_count = tracks_arc.len();
        let hero_est_h = if is_compact { 224.0 } else { 286.0 };
        let use_windowing = track_count > 60;
        let (first_idx, last_idx, top_pad, bot_pad) = if use_windowing {
            const OVERSCAN: usize = 8;
            let list_scroll_y = (scroll_y - hero_est_h).max(0.0);
            let first = ((list_scroll_y / row_h).floor() as usize)
                .saturating_sub(OVERSCAN)
                .min(track_count);
            let last = (((list_scroll_y + est_view_h) / row_h).ceil() as usize + OVERSCAN)
                .min(track_count);
            (
                first,
                last,
                first as f32 * row_h,
                track_count.saturating_sub(last) as f32 * row_h,
            )
        } else {
            (0, track_count, 0.0, 0.0)
        };

        let mut track_rows_col = div().w_full().flex_shrink_0().flex().flex_col();
        if track_count == 0 {
            track_rows_col = track_rows_col.child(
                div()
                    .w_full()
                    .py(px(34.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_sm()
                    .text_color(pal.text_secondary)
                    .child(if q_norm.is_empty() {
                        loc(
                            "This playlist is empty — add tracks from recommendations below",
                            "Плейлист пока пуст — добавь треки из рекомендаций ниже",
                        )
                    } else {
                        loc("No matching tracks", "Ничего не найдено")
                    }),
            );
        } else {
            if top_pad > 0.0 {
                track_rows_col = track_rows_col.child(div().w_full().h(px(top_pad)));
            }
            let art_hkey_base = crate::views::hover_key("pld_tr", 777_777);
            for idx in first_idx..last_idx {
                let tr = &tracks_arc[idx];
                let this_playing = cur_id == Some(tr.id);
                let unavailable = snap.is_track_unavailable(tr.id);
                let liked = app.hub.liked_ids.contains(&tr.id);
                let art = app
                    .images
                    .get_or_load(tr.small_artwork_url().as_deref().unwrap_or(""));
                let q_play = Arc::clone(&tracks_arc);
                let q_next = Arc::clone(&tracks_arc);
                let tr_like = tr.clone();
                let tr_pl = tr.clone();
                let tr_ctx = tr.clone();
                let artist_id = tr.user.id;
                let row_hkey = crate::views::hover_key("pld_tr", idx);
                let ht = crate::views::hover_progress(row_hkey, 130.0, anim_on);
                let row_bg = if this_playing {
                    crate::views::lerp_rgba(active_row_bg, ed_active_hov_bg, ht)
                } else {
                    crate::views::lerp_rgba(transp, ed_hov_bg, ht)
                };
                let action_op = if !this_playing { ht } else { 1.0 };
                let like_op = if liked { 1.0 } else { action_op };
                let like_tag = format!("pld_tr_lk_{idx}");
                let q_tag = format!("pld_tr_q_{idx}");
                let pl_tag = format!("pld_tr_pl_{idx}");

                let index_cell: AnyElement = if this_playing && is_active {
                    icon_svg("icons/wave.svg")
                        .size(px(15.0))
                        .text_color(active_accent)
                        .into_any_element()
                } else if this_playing || ht > 0.55 {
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

                let artist_hkey =
                    art_hkey_base.wrapping_add((idx as u64).wrapping_mul(0x9e3779b97f4a7c15));
                let title_for_ctx = pl.title.clone();
                let mut row = div()
                    .id(("pld_tr", idx * 7))
                    .h(px(row_h - 4.0))
                    .mb(px(4.0))
                    .w_full()
                    .px(px(14.0))
                    .rounded(px(12.0))
                    .bg(row_bg)
                    .border_1()
                    .border_color(crate::views::lerp_rgba(
                        transp,
                        if this_playing {
                            active_row_rim
                        } else {
                            pal.glass_rim
                        },
                        if this_playing { 0.85 } else { ht * 0.72 },
                    ))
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
                            if !this.hub.jam_is_guest() && !title_for_ctx.is_empty() {
                                this.audio
                                    .set_discord_context_title(Some(title_for_ctx.clone()));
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
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(px(14.0))
                            .overflow_hidden()
                            .child(
                                div()
                                    .w(px(28.0))
                                    .flex_shrink_0()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(index_cell),
                            )
                            .child(artwork_box(art, 40.0, 9.0, pal))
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
                                                Some(crate::views::unavailable_badge(pal))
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
                                                ("pld_tr", idx * 7 + 6),
                                                artist_hkey,
                                                tr.user.display_name().to_string(),
                                                artist_id,
                                                12.0,
                                                FontWeight::NORMAL,
                                                pal.text_secondary,
                                                pal.text_primary,
                                                pal,
                                                anim_on,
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
                            .child(
                                div().opacity(like_op).child(
                                    crate::views::icon_btn_smooth(
                                        ("pld_tr", idx * 7 + 1),
                                        &like_tag,
                                        if liked {
                                            "icons/heart_filled.svg"
                                        } else {
                                            "icons/heart.svg"
                                        },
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
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation()
                                    })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.trigger_like(&tr_like);
                                        cx.notify();
                                    })),
                                ),
                            )
                            .child(
                                div().opacity(action_op).child(
                                    crate::views::icon_btn_smooth(
                                        ("pld_tr", idx * 7 + 2),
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
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation()
                                    })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.player_enqueue_next(q_next[idx].clone());
                                        cx.notify();
                                    })),
                                ),
                            )
                            .child(
                                div().opacity(action_op).child(
                                    crate::views::icon_btn_smooth(
                                        ("pld_tr", idx * 7 + 3),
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
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation()
                                    })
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
                            ),
                    );
                if unavailable {
                    row = row.opacity(0.48);
                }
                track_rows_col = track_rows_col.child(row);
            }
            if bot_pad > 0.0 {
                track_rows_col = track_rows_col.child(div().w_full().h(px(bot_pad)));
            }
        }

        // ---- Vibe / Mood / Taste Recommendations Section ----
        let recs_loading = app.hub.playlist_recs_loading;
        let recs_err = app.hub.playlist_recs_error.clone();
        let recs: Vec<Track> = if app.hub.playlist_recs_for_id == Some(pl_id) {
            app.hub.playlist_recs.clone()
        } else {
            Vec::new()
        };
        let recs_arc = Arc::new(recs.clone());

        let ref_hkey = crate::views::hover_key_str("pld_recs_refresh");
        let ref_ht = crate::views::hover_progress(ref_hkey, 130.0, anim_on);
        let refresh_btn = div()
            .id("pld_recs_refresh")
            .h(px(34.0))
            .px(px(14.0))
            .rounded(px(999.0))
            .bg(crate::views::lerp_rgba(
                if pal.is_legacy {
                    pal.surface
                } else {
                    pal.glass
                },
                if pal.is_legacy {
                    pal.surface_hover
                } else {
                    pal.glass_elevated
                },
                ref_ht,
            ))
            .border_1()
            .border_color(crate::views::lerp_rgba(pal.border, pal.glass_rim, ref_ht))
            .flex()
            .items_center()
            .gap(px(7.0))
            .cursor_pointer()
            .active(|s| s.opacity(0.75))
            .on_hover(cx.listener(move |_, hovered: &bool, _, cx| {
                crate::views::set_hover_state(ref_hkey, *hovered);
                cx.notify();
            }))
            .on_click(cx.listener(move |this, _, _, cx| {
                if !this.hub.playlist_recs_loading {
                    this.hub.request_playlist_recommendations(true);
                    cx.notify();
                }
            }))
            .child(
                icon_svg("icons/refresh.svg")
                    .size(px(13.0))
                    .text_color(if recs_loading {
                        pal.text_muted
                    } else {
                        pal.text_primary
                    }),
            )
            .child(
                div()
                    .text_xs()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(if recs_loading {
                        pal.text_muted
                    } else {
                        pal.text_primary
                    })
                    .child(if recs_loading {
                        loc("Finding…", "Подбираем…")
                    } else {
                        loc("Refresh", "Обновить")
                    }),
            );

        let mut recs_section = div()
            .w_full()
            .flex_shrink_0()
            .mt(px(34.0))
            .pt(px(24.0))
            .border_t_1()
            .border_color(pal.border)
            .flex()
            .flex_col()
            .gap(px(14.0))
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(px(12.0))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(3.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.0))
                                    .child(
                                        icon_svg("icons/sparkle.svg")
                                            .size(px(17.0))
                                            .text_color(active_accent),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(19.0))
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(pal.text_primary)
                                            .child(loc("Recommended", "Рекомендации")),
                                    ),
                            )
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .text_color(pal.text_secondary)
                                    .child(loc(
                                        "Similar tracks based on taste, vibe, and mood",
                                        "Похожие треки по вкусу, вайбу и настроению",
                                    )),
                            ),
                    )
                    .child(refresh_btn),
            );

        if recs_loading && recs.is_empty() {
            let skel_bg = if pal.is_light {
                rgba_u8(0, 0, 0, 14)
            } else {
                rgba_u8(255, 255, 255, 14)
            };
            let mut skels = div().w_full().flex().flex_col().gap(px(4.0));
            for i in 0..5usize {
                let w_title = 150.0 + ((i * 53) % 120) as f32;
                let w_art = 90.0 + ((i * 37) % 60) as f32;
                skels = skels.child(
                    div()
                        .w_full()
                        .h(px(56.0))
                        .px(px(14.0))
                        .rounded(px(12.0))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(12.0))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(14.0))
                                .child(div().w(px(40.0)).h(px(40.0)).rounded(px(9.0)).bg(skel_bg))
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap(px(7.0))
                                        .child(
                                            div()
                                                .w(px(w_title))
                                                .h(px(12.0))
                                                .rounded(px(6.0))
                                                .bg(skel_bg),
                                        )
                                        .child(
                                            div()
                                                .w(px(w_art))
                                                .h(px(10.0))
                                                .rounded(px(5.0))
                                                .bg(skel_bg),
                                        ),
                                ),
                        )
                        .child(div().w(px(92.0)).h(px(30.0)).rounded(px(999.0)).bg(skel_bg)),
                );
            }
            recs_section = recs_section.child(skels);
        } else if recs.is_empty() {
            recs_section = recs_section.child(
                div()
                    .w_full()
                    .py(px(28.0))
                    .px(px(18.0))
                    .rounded(px(16.0))
                    .bg(if pal.is_legacy {
                        pal.surface
                    } else {
                        pal.glass
                    })
                    .border_1()
                    .border_color(pal.border)
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(px(10.0))
                    .child(
                        div()
                            .text_sm()
                            .text_color(pal.text_secondary)
                            .child(if recs_err.is_some() {
                                loc(
                                    "Could not load recommendations right now",
                                    "Не удалось подобрать похожие треки",
                                )
                            } else {
                                loc(
                                    "No suggestions yet — try refreshing or add a track",
                                    "Пока нет предложений — попробуй обновить или добавь трек",
                                )
                            }),
                    )
                    .child(
                        crate::views::action_pill_smooth(
                            "pld_recs_retry",
                            "pld_recs_retry",
                            loc("Try again", "Попробовать снова"),
                            pal.surface_hover,
                            pal.glass_elevated,
                            pal.text_primary,
                            pal.text_primary,
                            pal,
                            anim_on,
                            cx,
                        )
                        .h(px(34.0))
                        .px(px(14.0))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.hub.request_playlist_recommendations(true);
                            cx.notify();
                        })),
                    ),
            );
        } else {
            let mut recs_col = div().w_full().flex().flex_col();
            let rec_art_hkey_base = crate::views::hover_key("pld_rec", 888_888);
            for (i, rtr) in recs.iter().enumerate() {
                let this_playing = cur_id == Some(rtr.id);
                let is_adding = app.hub.playlist_recs_adding.contains(&(pl_id, rtr.id));
                let r_art = app
                    .images
                    .get_or_load(rtr.small_artwork_url().as_deref().unwrap_or(""));
                let r_hkey = crate::views::hover_key("pld_rec", i);
                let r_ht = crate::views::hover_progress(r_hkey, 130.0, anim_on);
                let row_bg = if this_playing {
                    crate::views::lerp_rgba(active_row_bg, ed_active_hov_bg, r_ht)
                } else {
                    crate::views::lerp_rgba(transp, ed_hov_bg, r_ht)
                };
                let add_hkey = crate::views::hover_key("pld_rec_add", i);
                let add_ht = crate::views::hover_progress(add_hkey, 130.0, anim_on);
                let add_bg = crate::views::lerp_rgba(
                    if pal.is_legacy {
                        pal.surface
                    } else {
                        pal.glass
                    },
                    pal.accent_soft,
                    add_ht,
                );
                let add_border = crate::views::lerp_rgba(
                    pal.border,
                    rgba_u8(acc[0], acc[1], acc[2], 140),
                    add_ht,
                );
                let add_fg =
                    crate::views::lerp_rgba(pal.text_primary, active_accent, add_ht);

                let q_play = Arc::clone(&recs_arc);
                let tr_add = rtr.clone();
                let tr_ctx = rtr.clone();
                let dismiss_tid = rtr.id;
                let artist_id = rtr.user.id;
                let artist_hkey =
                    rec_art_hkey_base.wrapping_add((i as u64).wrapping_mul(0x9e3779b97f4a7c15));
                let dis_tag = format!("pld_rec_dis_{i}");

                let mut row = div()
                    .id(("pld_rec_row", i))
                    .h(px(58.0))
                    .mb(px(4.0))
                    .w_full()
                    .px(px(14.0))
                    .rounded(px(12.0))
                    .bg(row_bg)
                    .border_1()
                    .border_color(crate::views::lerp_rgba(
                        transp,
                        if this_playing {
                            active_row_rim
                        } else {
                            pal.glass_rim
                        },
                        if this_playing { 0.85 } else { r_ht * 0.72 },
                    ))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.0))
                    .cursor_pointer()
                    .on_hover(cx.listener(move |_, hovered: &bool, _, cx| {
                        crate::views::set_hover_state(r_hkey, *hovered);
                        cx.notify();
                    }))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if this_playing {
                            this.player_toggle_play_pause();
                        } else {
                            if !this.hub.jam_is_guest() {
                                this.audio.set_discord_context_title(Some(
                                    loc("Recommendations", "Рекомендации").to_string(),
                                ));
                            }
                            this.player_play_queue((*q_play).clone(), i);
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
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(px(14.0))
                            .overflow_hidden()
                            .child(
                                div()
                                    .relative()
                                    .flex_shrink_0()
                                    .child(artwork_box(r_art, 40.0, 9.0, pal))
                                    .children((this_playing || r_ht > 0.45).then(|| {
                                        div()
                                            .absolute()
                                            .inset_0()
                                            .rounded(px(9.0))
                                            .bg(rgba_u8(0, 0, 0, 128))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .child(
                                                icon_svg(if this_playing && is_active {
                                                    "icons/wave.svg"
                                                } else {
                                                    "icons/play.svg"
                                                })
                                                .size(px(14.0))
                                                .text_color(rgba_u8(255, 255, 255, 240)),
                                            )
                                    })),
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
                                            .child(rtr.title.clone()),
                                    )
                                    .child(
                                        div()
                                            .w_full()
                                            .min_w_0()
                                            .flex()
                                            .items_center()
                                            .child(artist_name_link(
                                                ("pld_rec_art", i),
                                                artist_hkey,
                                                rtr.user.display_name().to_string(),
                                                artist_id,
                                                12.0,
                                                FontWeight::NORMAL,
                                                pal.text_secondary,
                                                pal.text_primary,
                                                pal,
                                                anim_on,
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
                            .gap(px(8.0))
                            .child(
                                div().opacity(r_ht).child(
                                    crate::views::icon_btn_smooth(
                                        ("pld_rec_dis_btn", i),
                                        &dis_tag,
                                        "icons/close.svg",
                                        26.0,
                                        12.0,
                                        pal.text_muted,
                                        pal.text_primary,
                                        transp,
                                        pal.surface_hover,
                                        0.06,
                                        anim_on,
                                        cx,
                                    )
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation()
                                    })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.hub
                                            .dismiss_playlist_recommendation(pl_id, dismiss_tid);
                                        cx.notify();
                                    })),
                                ),
                            )
                            .child(
                                div()
                                    .w(px(40.0))
                                    .flex_shrink_0()
                                    .whitespace_nowrap()
                                    .text_right()
                                    .text_xs()
                                    .text_color(pal.text_muted)
                                    .child(format_time_ms(rtr.duration_ms())),
                            )
                            .child(
                                div()
                                    .id(("pld_rec_add_btn", i))
                                    .h(px(30.0))
                                    .px(px(12.0))
                                    .rounded(px(999.0))
                                    .bg(add_bg)
                                    .border_1()
                                    .border_color(add_border)
                                    .flex()
                                    .items_center()
                                    .gap(px(5.0))
                                    .cursor_pointer()
                                    .active(|s| s.opacity(0.75))
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation()
                                    })
                                    .on_hover(cx.listener(move |_, hovered: &bool, _, cx| {
                                        crate::views::set_hover_state(add_hkey, *hovered);
                                        cx.notify();
                                    }))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        if !is_adding {
                                            this.hub.add_recommended_track_to_playlist(
                                                pl_id,
                                                tr_add.clone(),
                                            );
                                            cx.notify();
                                        }
                                    }))
                                    .children((!is_adding).then(|| {
                                        icon_svg("icons/plus.svg")
                                            .size(px(12.0))
                                            .text_color(add_fg)
                                    }))
                                    .child(
                                        div()
                                            .text_size(px(11.5))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(if is_adding {
                                                pal.text_muted
                                            } else {
                                                add_fg
                                            })
                                            .child(if is_adding {
                                                loc("Adding…", "Добавляем…")
                                            } else {
                                                loc("Add", "Добавить")
                                            }),
                                    ),
                            ),
                    );
                if recs_loading || is_adding {
                    row = row.opacity(0.58);
                }
                recs_col = recs_col.child(row);
            }
            recs_section = recs_section.child(recs_col);
        }

        let scroll_inner = div()
            .w_full()
            .min_w_0()
            .min_h_full()
            .flex_shrink_0()
            .overflow_x_hidden()
            .px(px(pad_x))
            .pt(px(82.0))
            .pb(px(128.0))
            .flex()
            .flex_col()
            .items_center()
            .on_scroll(cx.listener(move |this, ev: &gpui::ScrollEvent, _, cx| {
                let dy = f32::from(ev.delta.pixel_delta(px(52.0)).y);
                this.smooth_scroll
                    .push_scroll_y(scroll_id, dy, ev.delta.precise(), None);
                cx.stop_propagation();
                cx.notify();
            }))
            .child(
                div()
                    .w_full()
                    .max_w(px(1240.0))
                    .min_w_0()
                    .flex_shrink_0()
                    .flex()
                    .flex_col()
                    .child(hero)
                    .child(list_header)
                    .child(track_rows_col)
                    .child(recs_section),
            );

        return div()
            .id(scroll_id)
            .track_scroll(&scroll_h)
            .size_full()
            .min_w_0()
            .min_h_0()
            .overflow_y_scroll()
            .overflow_x_hidden()
            .child(scroll_inner)
            .into_any_element();
    }

    let list_el = render_virtualized_track_list_styled(
        app,
        "pld_vlist",
        tracks_arc,
        None,
        false,
        TrackListStyle::Editorial {
            show_art: !is_album,
        },
        snap,
        *pal,
        cx,
    );

    div()
        .relative()
        .size_full()
        .min_w_0()
        .overflow_hidden()
        .child(
            div()
                .relative()
                .size_full()
                .min_w_0()
                .overflow_hidden()
                .px(px(pad_x))
                .pt(px(82.0))
                .pb(px(10.0))
                .flex()
                .justify_center()
                .child(
                    div()
                        .w_full()
                        .max_w(px(1240.0))
                        .h_full()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(hero)
                        .child(list_header)
                        .child(div().flex_1().min_w_0().overflow_hidden().child(list_el)),
                ),
        )
        .into_any_element()
}

#[derive(Default)]
struct RepostsUiState {
    /// 0 = Crate Grid («Полка»), 1 = Compact List («Список»)
    view_mode: usize,
    artist_filter: Option<String>,
    enter_anim: f32,
    last_tick: Option<std::time::Instant>,
    last_sig: u64,
}

fn reposts_ui() -> &'static parking_lot::Mutex<RepostsUiState> {
    static STATE: std::sync::OnceLock<parking_lot::Mutex<RepostsUiState>> =
        std::sync::OnceLock::new();
    STATE.get_or_init(|| parking_lot::Mutex::new(RepostsUiState::default()))
}

fn format_total_duration(total_ms: u64) -> String {
    let mins = total_ms / 60_000;
    if mins >= 60 {
        format!(
            "{} {} {} {}",
            mins / 60,
            loc("h", "ч"),
            mins % 60,
            loc("min", "мин")
        )
    } else if mins > 0 {
        format!("{mins} {}", loc("min", "мин"))
    } else {
        format!("{} {}", total_ms / 1_000, loc("sec", "сек"))
    }
}

/// Completely reimagined Reposts curation showcase («Винил-полка» / Editorial Crate Wall),
/// shared between Profile → Репосты and Library → Мои репосты.
pub(crate) fn render_reposts_showcase(
    app: &mut NimbusGpuiApp,
    id_prefix: &'static str,
    tracks: Vec<rc_core::Track>,
    loading: bool,
    snap: &PlaybackSnapshot,
    pal: &GpuiPalette,
    cx: &mut Context<NimbusGpuiApp>,
) -> AnyElement {
    let acc = pal.accent_rgb;
    let anim_on = app.hub.prefs.animations_enabled && !app.hub.prefs.performance_profile.is_lite();
    if loading && tracks.is_empty() {
        return div()
            .flex_1()
            .flex()
            .items_center()
            .justify_center()
            .pb(px(96.0))
            .font_family("Golos Text")
            .text_sm()
            .text_color(pal.text_secondary)
            .child(loc("Loading reposts…", "Загрузка репостов…"))
            .into_any_element();
    }
    if tracks.is_empty() {
        return div()
            .flex_1()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(12.0))
            .pb(px(96.0))
            .child(
                div()
                    .w(px(58.0))
                    .h(px(58.0))
                    .rounded(px(29.0))
                    .bg(rgba_u8(acc[0], acc[1], acc[2], if pal.is_light { 34 } else { 42 }))
                    .border_1()
                    .border_color(rgba_u8(acc[0], acc[1], acc[2], 90))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        icon_svg("icons/repeat.svg")
                            .size(px(24.0))
                            .text_color(pal.accent),
                    ),
            )
            .child(
                div()
                    .font_family("Golos Text")
                    .text_lg()
                    .font_weight(FontWeight::BOLD)
                    .text_color(pal.text_primary)
                    .child(loc("Your crate is empty", "На полке пока пусто")),
            )
            .child(
                div()
                    .max_w(px(360.0))
                    .font_family("Golos Text")
                    .text_sm()
                    .text_center()
                    .text_color(pal.text_secondary)
                    .child(loc(
                        "Repost tracks you want to keep on display and they will appear here as sleeves.",
                        "Репость треки, которые хочешь оставить на виду - они соберутся здесь в виниловую полку.",
                    )),
            )
            .into_any_element();
    }

    let (view_mode, active_artist) = {
        let st = reposts_ui().lock();
        (st.view_mode, st.artist_filter.clone())
    };
    let anim_sig = {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        id_prefix.hash(&mut h);
        view_mode.hash(&mut h);
        active_artist.hash(&mut h);
        tracks.len().hash(&mut h);
        h.finish()
    };
    let enter_t = {
        let mut st = reposts_ui().lock();
        let now = std::time::Instant::now();
        if !anim_on {
            st.last_sig = anim_sig;
            st.enter_anim = 1.0;
            st.last_tick = Some(now);
            1.0_f32
        } else {
            if st.last_sig != anim_sig {
                st.last_sig = anim_sig;
                st.enter_anim = 0.0;
                st.last_tick = Some(now);
            } else if st.enter_anim < 1.0 {
                let dt = st
                    .last_tick
                    .map(|t| now.saturating_duration_since(t).as_secs_f32())
                    .unwrap_or(0.016)
                    .clamp(0.001, 0.05);
                st.last_tick = Some(now);
                st.enter_anim = (st.enter_anim + dt / 0.36).min(1.0);
            }
            if st.enter_anim < 1.0 {
                cx.notify();
            }
            st.enter_anim
        }
    };
    let hero_ease = 1.0 - (1.0 - enter_t.clamp(0.0, 1.0)).powi(3);

    // Build top artist filter chips from real repost counts
    let mut artist_counts: std::collections::HashMap<String, usize> =
        std::collections::HashMap::new();
    let mut total_ms = 0u64;
    for t in &tracks {
        total_ms += t.duration_ms();
        let name = t.user.display_name().trim();
        if !name.is_empty() {
            *artist_counts.entry(name.to_string()).or_default() += 1;
        }
    }
    let unique_artists = artist_counts.len();
    let mut top_artists: Vec<(String, usize)> = artist_counts.into_iter().collect();
    top_artists.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.to_lowercase().cmp(&b.0.to_lowercase())));
    top_artists.truncate(7);

    // Ensure selected artist filter still matches something
    let effective_artist = active_artist.filter(|name| {
        tracks
            .iter()
            .any(|t| t.user.display_name().eq_ignore_ascii_case(name))
    });
    let filtered: Vec<rc_core::Track> = if let Some(ref artist_name) = effective_artist {
        tracks
            .iter()
            .filter(|t| t.user.display_name().eq_ignore_ascii_case(artist_name))
            .cloned()
            .collect()
    } else {
        tracks.clone()
    };

    let cur_id = snap.current_track.as_ref().map(|t| t.id);
    // Hero spotlight: currently playing repost if present, otherwise the newest repost.
    let spotlight = filtered
        .iter()
        .position(|t| cur_id == Some(t.id))
        .unwrap_or(0);
    let hero_tr = filtered[spotlight].clone();
    let hero_art = app
        .images
        .get_or_load(hero_tr.best_artwork_url().as_deref().unwrap_or(""));
    let hero_artist = hero_tr.user.display_name().to_string();
    let hero_artist_id = hero_tr.user.id;
    let hero_liked = app.hub.liked_ids.contains(&hero_tr.id);
    let hero_like_tr = hero_tr.clone();
    let hero_play_q = filtered.clone();
    let hero_ctx = hero_tr.clone();
    let play_all_q = filtered.clone();
    let shuffle_q = filtered.clone();
    let total_count = tracks.len();

    let stage_w = (app.viewport_size[0] - app.stage_insets[0] - app.stage_insets[1]).max(360.0);
    let compact_hero = stage_w < 780.0;
    let _hero_cover_sz = if compact_hero { 96.0 } else { 136.0 };

    // View mode toggle («Полка» / «Список»)
    let mode_labels = [
        SharedString::from(loc("Crate", "Полка")),
        SharedString::from(loc("List", "Список")),
    ];
    let mode_seg = sliding_pill_bar(
        app,
        "rep_view_mode_seg",
        &mode_labels,
        Some(view_mode.min(1)),
        12.0,
        5.0,
        if pal.is_light {
            rgba_u8(15, 23, 42, 16)
        } else {
            rgba_u8(255, 255, 255, 16)
        },
        pal.glass_elevated,
        pal,
        false,
        cx,
        |_this, idx, cx| {
            reposts_ui().lock().view_mode = idx;
            cx.notify();
        },
    );

    // Open Asymmetric Split Header: Left Sleeve Feature + Right Taste Breakdown Bar-Meters (zero dull flat banner!)
    let max_artist_cnt = top_artists.iter().map(|(_, c)| *c).max().unwrap_or(1).max(1) as f32;
    let breakdown_bars = {
        let mut col = div()
            .flex_1()
            .min_w(px(210.0))
            .max_w(px(340.0))
            .flex_shrink_0()
            .p(px(16.0))
            .rounded(px(20.0))
            .bg(pal.glass)
            .border_1()
            .border_color(pal.glass_rim)
            .flex()
            .flex_col()
            .gap(px(9.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::BOLD)
                            .text_color(pal.text_primary)
                            .child(loc("Top curators", "Вкус полки")),
                    )
                    .children(effective_artist.is_some().then(|| {
                        div()
                            .id("rep_flt_clear")
                            .text_size(px(11.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(readable_accent(pal))
                            .cursor_pointer()
                            .on_click(cx.listener(|_, _, _, cx| {
                                reposts_ui().lock().artist_filter = None;
                                cx.notify();
                            }))
                            .child(loc("Reset", "Сбросить"))
                    })),
            );
        for (ai, (aname, cnt)) in top_artists.iter().take(5).enumerate() {
            let is_sel = effective_artist
                .as_deref()
                .is_some_and(|cur| cur.eq_ignore_ascii_case(aname));
            let frac = (*cnt as f32 / max_artist_cnt).clamp(0.10, 1.0);
            let click_name = aname.clone();
            let bhkey = crate::views::hover_key("rep_bar", ai);
            let bht = crate::views::hover_progress(bhkey, 125.0, anim_on);
            col = col.child(
                div()
                    .id(("rep_flt_a", ai))
                    .flex()
                    .flex_col()
                    .gap(px(3.5))
                    .cursor_pointer()
                    .on_hover(cx.listener(move |_, hovered: &bool, _, cx| {
                        crate::views::set_hover_state(bhkey, *hovered);
                        cx.notify();
                    }))
                    .on_click(cx.listener(move |_, _, _, cx| {
                        let mut st = reposts_ui().lock();
                        if st
                            .artist_filter
                            .as_deref()
                            .is_some_and(|cur| cur.eq_ignore_ascii_case(&click_name))
                        {
                            st.artist_filter = None;
                        } else {
                            st.artist_filter = Some(click_name.clone());
                        }
                        cx.notify();
                    }))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .min_w_0()
                                    .text_size(px(11.5))
                                    .font_weight(if is_sel {
                                        FontWeight::BOLD
                                    } else {
                                        FontWeight::MEDIUM
                                    })
                                    .text_color(if is_sel {
                                        readable_accent(pal)
                                    } else {
                                        crate::views::lerp_rgba(pal.text_secondary, pal.text_primary, bht)
                                    })
                                    .whitespace_nowrap()
                                    .overflow_hidden()
                                    .truncate()
                                    .child(aname.clone()),
                            )
                            .child(
                                div()
                                    .text_size(px(10.5))
                                    .text_color(pal.text_muted)
                                    .child(format!("{cnt}")),
                            ),
                    )
                    .child(
                        div()
                            .w_full()
                            .h(px(4.0))
                            .rounded(px(2.0))
                            .bg(pal.surface)
                            .overflow_hidden()
                            .child(
                                div()
                                    .h_full()
                                    .w(gpui::relative((frac * hero_ease).max(0.02)))
                                    .rounded(px(2.0))
                                    .bg(if is_sel {
                                        readable_accent(pal)
                                    } else {
                                        crate::views::lerp_rgba(
                                            rgba_u8(acc[0], acc[1], acc[2], 145),
                                            pal.text_primary,
                                            bht * 0.45,
                                        )
                                    }),
                            ),
                    ),
            );
        }
        col
    };

    let hero_cov_hkey = crate::views::hover_key_str("rep_hero_cover");
    let hero_cov_ht = crate::views::hover_progress(hero_cov_hkey, 175.0, anim_on);
    let hero_cov_sz = if compact_hero { 108.0 } else { 156.0 };
    let spotlight_card = div()
        .id((id_prefix, 9999usize))
        .relative()
        .top(px((1.0 - hero_ease) * 10.0))
        .opacity(0.25 + 0.75 * hero_ease)
        .w_full()
        .flex_shrink_0()
        .flex()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(px(20.0))
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(move |this, ev: &gpui::MouseDownEvent, _, cx| {
                this.open_track_context_menu(hero_ctx.clone(), ev.position);
                cx.stop_propagation();
                cx.notify();
            }),
        )
        .child(
            div()
                .flex_1()
                .min_w(px(320.0))
                .flex()
                .items_center()
                .gap(px(if compact_hero { 16.0 } else { 22.0 }))
                .child(
                    div()
                        .id("rep_hero_cover")
                        .relative()
                        .top(px(-hero_cov_ht * 3.0))
                        .flex_shrink_0()
                        .rounded(px(20.0))
                        .overflow_hidden()
                        .shadow(vec![gpui::BoxShadow {
                            color: rgba_u8(0, 0, 0, if pal.is_light { 26 } else { 104 + (hero_cov_ht * 32.0) as u8 }).into(),
                            offset: gpui::point(px(0.0), px(12.0 + hero_cov_ht * 4.0)),
                            blur_radius: px(32.0 + hero_cov_ht * 8.0),
                            spread_radius: px(-8.0),
                            inset: false,
                        }])
                        .cursor_pointer()
                        .on_hover(cx.listener(move |_, hovered: &bool, _, cx| {
                            crate::views::set_hover_state(hero_cov_hkey, *hovered);
                            cx.notify();
                        }))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.player_play_queue(hero_play_q.clone(), spotlight);
                            cx.notify();
                        }))
                        .child(artwork_box(hero_art, hero_cov_sz, 20.0, pal))
                        .child(
                            div()
                                .absolute()
                                .right(px(10.0))
                                .bottom(px(10.0 + (1.0 - hero_cov_ht) * 6.0))
                                .w(px(40.0))
                                .h(px(40.0))
                                .rounded(px(20.0))
                                .bg(rgba_u8(12, 14, 20, 224))
                                .border_1()
                                .border_color(rgba_u8(255, 255, 255, 68))
                                .opacity(hero_cov_ht)
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(
                                    icon_svg(if cur_id == Some(hero_tr.id) && snap.state.is_active() {
                                        "icons/pause.svg"
                                    } else {
                                        "icons/play.svg"
                                    })
                                    .size(px(15.0))
                                    .text_color(rgba_u8(255, 255, 255, 248)),
                                ),
                        ),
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
                                .gap(px(10.0))
                                .child(
                                    div()
                                        .text_size(px(11.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(readable_accent(pal))
                                        .child(format!(
                                            "{} {:02} / {total_count}",
                                            loc("Crate", "Полка"),
                                            spotlight + 1
                                        )),
                                )
                                .child(
                                    div()
                                        .text_size(px(11.0))
                                        .text_color(pal.text_muted)
                                        .child(format!(
                                            "{} · {unique_artists} {}",
                                            format_total_duration(total_ms),
                                            loc("artists", "артистов"),
                                        )),
                                ),
                        )
                        .child(
                            div()
                                .w_full()
                                .font_family("Golos Text")
                                .text_size(px(if compact_hero { 22.0 } else { 30.0 }))
                                .font_weight(FontWeight::BOLD)
                                .line_height(px(if compact_hero { 26.0 } else { 34.0 }))
                                .text_color(pal.text_primary)
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .truncate()
                                .child(hero_tr.title.clone()),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .child(artist_name_link(
                                    "rep_hero_artist",
                                    crate::views::hover_key_str("rep_hero_artist"),
                                    hero_artist,
                                    hero_artist_id,
                                    14.0,
                                    FontWeight::MEDIUM,
                                    pal.text_secondary,
                                    pal.text_primary,
                                    pal,
                                    anim_on,
                                    cx,
                                ))
                                .child(
                                    div()
                                        .font_family("Golos Text")
                                        .text_xs()
                                        .text_color(pal.text_muted)
                                        .child(format_time_ms(hero_tr.duration_ms())),
                                ),
                        )
                        .child(
                            div()
                                .pt(px(4.0))
                                .flex()
                                .flex_wrap()
                                .items_center()
                                .gap(px(8.0))
                                .child(
                                    crate::views::action_pill_smooth(
                                        "rep_play_all",
                                        "rep_play_all",
                                        loc("Play crate", "Слушать полку"),
                                        pal.pill_active_bg,
                                        pal.pill_active_bg,
                                        pal.pill_active_fg,
                                        pal.pill_active_fg,
                                        pal,
                                        anim_on,
                                        cx,
                                    )
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if !play_all_q.is_empty() {
                                            this.player_play_queue(play_all_q.clone(), 0);
                                        }
                                        cx.notify();
                                    })),
                                )
                                .child(
                                    crate::views::action_pill_smooth(
                                        "rep_shuffle",
                                        "rep_shuffle",
                                        loc("Shuffle", "Вперемешку"),
                                        pal.glass,
                                        pal.glass_elevated,
                                        pal.text_primary,
                                        pal.text_primary,
                                        pal,
                                        anim_on,
                                        cx,
                                    )
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if !shuffle_q.is_empty() {
                                            let seed = std::time::SystemTime::now()
                                                .duration_since(std::time::UNIX_EPOCH)
                                                .map(|d| d.subsec_nanos() as usize)
                                                .unwrap_or(1);
                                            let start = seed % shuffle_q.len();
                                            if !this.audio.snapshot().shuffle {
                                                this.audio.toggle_shuffle();
                                            }
                                            this.player_play_queue(shuffle_q.clone(), start);
                                        }
                                        cx.notify();
                                    })),
                                )
                                .child(
                                    crate::views::action_pill_smooth(
                                        "rep_hero_like",
                                        "rep_hero_like",
                                        if hero_liked {
                                            loc("Liked", "В лайках")
                                        } else {
                                            loc("Like", "Нравится")
                                        },
                                        if hero_liked {
                                            rgba_u8(239, 68, 68, 42)
                                        } else {
                                            pal.glass
                                        },
                                        pal.glass_elevated,
                                        if hero_liked {
                                            pal.heart_red
                                        } else {
                                            pal.text_primary
                                        },
                                        if hero_liked {
                                            pal.heart_red
                                        } else {
                                            pal.text_primary
                                        },
                                        pal,
                                        anim_on,
                                        cx,
                                    )
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.trigger_like(&hero_like_tr);
                                        cx.notify();
                                    })),
                                )
                                .child(
                                    crate::views::action_pill_smooth(
                                        "rep_refresh",
                                        "rep_refresh",
                                        if app.hub.archive_loading {
                                            loc("Updating…", "Обновляем…")
                                        } else {
                                            loc("Refresh", "Обновить")
                                        },
                                        rgba_u8(0, 0, 0, 0),
                                        pal.glass,
                                        pal.text_secondary,
                                        pal.text_primary,
                                        pal,
                                        anim_on,
                                        cx,
                                    )
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.hub.load_archive();
                                        cx.notify();
                                    })),
                                ),
                        ),
                ),
        )
        .children((!compact_hero).then_some(breakdown_bars));

    // Compact status + view mode bar (replaces cluttered pill strip!)
    let chips = div()
        .w_full()
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(12.0))
        .pb(px(6.0))
        .border_b_1()
        .border_color(pal.border)
        .child(
            div()
                .text_xs()
                .font_weight(FontWeight::MEDIUM)
                .text_color(pal.text_secondary)
                .child(if let Some(ref af) = effective_artist {
                    format!("{af} · {} {}", filtered.len(), loc("tracks", "тр."))
                } else {
                    format!("{} {}", total_count, loc("reposted sleeves", "репостов на полке"))
                }),
        )
        .child(mode_seg);

    if view_mode == 1 {
        let list_el = render_virtualized_track_list(
            app,
            "rep_compact_vlist",
            Arc::new(filtered),
            None,
            false,
            snap,
            *pal,
            cx,
        );
        return div()
            .size_full()
            .min_w_0()
            .overflow_hidden()
            .flex()
            .flex_col()
            .gap(px(14.0))
            .child(spotlight_card)
            .child(chips)
            .child(div().flex_1().min_w_0().overflow_hidden().child(list_el))
            .into_any_element();
    }

    // Crate Wall Grid («Полка»)
    let cols: usize = if stage_w >= 1120.0 {
        5
    } else if stage_w >= 860.0 {
        4
    } else if stage_w >= 620.0 {
        3
    } else {
        2
    };
    let gap = 16.0_f32;
    let card_w = ((stage_w - 56.0 - gap * ((cols - 1) as f32)) / cols as f32).clamp(138.0, 224.0);
    let art_sz = card_w - 20.0;
    let scroll_id: &'static str = if id_prefix == "lib_reposts" {
        "lib_rep_crate_scroll"
    } else {
        "prof_rep_crate_scroll"
    };
    let scroll_h = app.smooth_scroll.handle(scroll_id);
    let q_arc = Arc::new(filtered);

    let mut grid = div().w_full().flex().flex_col().gap(px(gap));
    let mut row_start = 0usize;
    while row_start < q_arc.len() {
        let row_end = (row_start + cols).min(q_arc.len());
        let mut row = div().w_full().flex().gap(px(gap));
        for idx in row_start..row_end {
            let tr = &q_arc[idx];
            let tr_ctx = tr.clone();
            let tr_like = tr.clone();
            let q_play = Arc::clone(&q_arc);
            let is_cur = cur_id == Some(tr.id);
            let is_liked = app.hub.liked_ids.contains(&tr.id);
            let artist_id = tr.user.id;
            let art_url = tr.best_artwork_url().unwrap_or_default();
            let art = app.images.get_or_load(&art_url);
            let hkey = crate::views::hover_key("rep_sleeve", idx);
            let ht = crate::views::hover_progress(hkey, 150.0, anim_on);
            let card_bg = if is_cur {
                rgba_u8(acc[0], acc[1], acc[2], if pal.is_light { 34 } else { 44 })
            } else {
                crate::views::lerp_rgba(pal.glass, pal.glass_elevated, ht * 0.72)
            };
            let rim = if is_cur {
                rgba_u8(acc[0], acc[1], acc[2], 130)
            } else {
                crate::views::lerp_rgba(
                    pal.glass_rim,
                    rgba_u8(acc[0], acc[1], acc[2], if pal.is_light { 86 } else { 104 }),
                    ht * 0.65,
                )
            };

            let stagger = ((idx.min(12) as f32) * 0.045).min(0.45);
            let local_t = ((enter_t - stagger) / (1.0 - stagger)).clamp(0.0, 1.0);
            let card_ease = 1.0 - (1.0 - local_t).powi(3);
            let sleeve = div()
                .id(("rep_card", idx))
                .relative()
                .top(px(-ht * 4.0 + (1.0 - card_ease) * 14.0))
                .opacity(0.18 + 0.82 * card_ease)
                .flex_1()
                .min_w_0()
                .p(px(10.0))
                .rounded(px(18.0))
                .bg(card_bg)
                .border_1()
                .border_color(rim)
                .shadow(vec![gpui::BoxShadow {
                    color: rgba_u8(0, 0, 0, if pal.is_light { (ht * 24.0) as u8 } else { (16.0 + ht * 68.0) as u8 }).into(),
                    offset: gpui::point(px(0.0), px(4.0 + ht * 8.0)),
                    blur_radius: px(10.0 + ht * 16.0),
                    spread_radius: px(-4.0),
                    inset: false,
                }])
                .cursor_pointer()
                .active(|s| s.opacity(0.84))
                .flex()
                .flex_col()
                .gap(px(9.0))
                .on_hover(cx.listener(move |_, hovered: &bool, _, cx| {
                    crate::views::set_hover_state(hkey, *hovered);
                    cx.notify();
                }))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.player_play_queue((*q_play).clone(), idx);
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
                        .relative()
                        .w_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(12.0))
                        .overflow_hidden()
                        .child(artwork_box(art, art_sz, 12.0, pal))
                        .child(
                            div()
                                .absolute()
                                .right(px(8.0))
                                .bottom(px(8.0 + if is_cur { 0.0 } else { (1.0 - ht) * 8.0 }))
                                .w(px(36.0))
                                .h(px(36.0))
                                .rounded(px(18.0))
                                .bg(if is_cur {
                                    pal.accent
                                } else {
                                    rgba_u8(12, 14, 20, 224)
                                })
                                .border_1()
                                .border_color(rgba_u8(255, 255, 255, 56))
                                .opacity(if is_cur { 1.0 } else { ht })
                                .shadow(vec![gpui::BoxShadow {
                                    color: rgba_u8(0, 0, 0, 96).into(),
                                    offset: gpui::point(px(0.0), px(4.0)),
                                    blur_radius: px(12.0),
                                    spread_radius: px(0.0),
                                    inset: false,
                                }])
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(
                                    icon_svg(if is_cur && snap.state.is_active() {
                                        "icons/pause.svg"
                                    } else {
                                        "icons/play.svg"
                                    })
                                    .size(px(14.0))
                                    .text_color(rgba_u8(255, 255, 255, 248)),
                                ),
                        ),
                )
                .child(
                    div()
                        .w_full()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .child(
                            div()
                                .w_full()
                                .font_family("Golos Text")
                                .text_size(px(13.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(if is_cur {
                                    pal.accent
                                } else {
                                    pal.text_primary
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
                                .justify_between()
                                .gap(px(6.0))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .flex()
                                        .items_center()
                                        .child(artist_name_link(
                                            ("rep_c_art", idx),
                                            crate::views::hover_key("rep_c_art", idx),
                                            tr.user.display_name().to_string(),
                                            artist_id,
                                            12.0,
                                            FontWeight::NORMAL,
                                            pal.text_secondary,
                                            pal.text_primary,
                                            pal,
                                            anim_on,
                                            cx,
                                        )),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(4.0))
                                        .child(
                                            div()
                                                .id(("rep_c_lk", idx))
                                                .w(px(20.0))
                                                .h(px(20.0))
                                                .rounded(px(10.0))
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .opacity(if is_liked { 1.0 } else { ht.max(0.28) })
                                                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                                    cx.stop_propagation();
                                                })
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    cx.stop_propagation();
                                                    this.trigger_like(&tr_like);
                                                    cx.notify();
                                                }))
                                                .child(
                                                    icon_svg(if is_liked {
                                                        "icons/heart_filled.svg"
                                                    } else {
                                                        "icons/heart.svg"
                                                    })
                                                    .size(px(12.0))
                                                    .text_color(if is_liked {
                                                        pal.heart_red
                                                    } else {
                                                        pal.text_muted
                                                    }),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .font_family("Golos Text")
                                                .text_size(px(11.0))
                                                .text_color(pal.text_muted)
                                                .child(format_time_ms(tr.duration_ms())),
                                        ),
                                ),
                        ),
                );
            row = row.child(sleeve);
        }
        for _ in (row_end - row_start)..cols {
            row = row.child(div().flex_1().min_w_0());
        }
        grid = grid.child(row);
        row_start = row_end;
    }

    div()
        .id(scroll_id)
        .track_scroll(&scroll_h)
        .on_scroll(cx.listener(move |this, ev: &gpui::ScrollEvent, _, cx| {
            let dy = f32::from(ev.delta.pixel_delta(px(52.0)).y);
            this.smooth_scroll.push_wheel_y(scroll_id, dy, None);
            cx.notify();
        }))
        .size_full()
        .min_w_0()
        .overflow_y_scroll()
        .overflow_x_hidden()
        .px(px(if id_prefix == "lib_reposts" { 4.0 } else { 16.0 }))
        .pt(px(6.0))
        .pb(px(120.0))
        .flex()
        .flex_col()
        .gap(px(16.0))
        .child(spotlight_card)
        .child(chips)
        .child(grid)
        .into_any_element()
}
