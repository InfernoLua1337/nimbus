use crate::app::NimbusGpuiApp;
use crate::text_input::ActiveTextField;
use crate::theme::GpuiPalette;
use crate::views::pages::render_virtualized_track_list;
use crate::views::{
    action_pill, borderless_playlist_tile, borderless_track_tile, section_card, sliding_pill_bar,
    text_box_display_with_state,
};
use gpui::{AnyElement, Context, FontWeight, MouseButton, SharedString, div, prelude::*, px};
use rc_audio::PlaybackSnapshot;
use rc_ui_core::i18n::{loc, tr};
use rc_ui_core::prefs::{LibraryTab, TrackSortMode};
use std::sync::Arc;

pub fn render_library(
    app: &mut NimbusGpuiApp,
    snap: &PlaybackSnapshot,
    pal: &GpuiPalette,
    cx: &mut Context<NimbusGpuiApp>,
) -> AnyElement {
    let tab_labels = [
        SharedString::from(LibraryTab::Likes.title()),
        SharedString::from(LibraryTab::Playlists.title()),
        SharedString::from(LibraryTab::History.title()),
        SharedString::from(LibraryTab::Offline.title()),
        SharedString::from(LibraryTab::Local.title()),
        SharedString::from(loc("My reposts", "Мои репосты")),
    ];
    let active_tab_idx = if app.hub.archive_open {
        Some(5)
    } else {
        Some(match app.hub.library_tab {
            LibraryTab::Likes => 0,
            LibraryTab::Playlists => 1,
            LibraryTab::History => 2,
            LibraryTab::Offline => 3,
            LibraryTab::Local => 4,
        })
    };
    let tabs_seg = sliding_pill_bar(
        app,
        "lib_tabs_seg",
        &tab_labels,
        active_tab_idx,
        13.0,
        6.0,
        pal.glass,
        pal.glass_elevated,
        pal,
        true,
        cx,
        |this, idx, cx| {
            if idx == 5 {
                this.hub.archive_open = true;
                if this.hub.archive.is_none() {
                    this.hub.load_archive();
                }
            } else {
                this.hub.archive_open = false;
                let next_tab = match idx {
                    0 => LibraryTab::Likes,
                    1 => LibraryTab::Playlists,
                    2 => LibraryTab::History,
                    3 => LibraryTab::Offline,
                    _ => LibraryTab::Local,
                };
                this.hub.library_tab = next_tab;
                match next_tab {
                    LibraryTab::History if this.hub.history.is_empty() => this.hub.load_history(),
                    LibraryTab::Offline => this.hub.reload_offline_list(),
                    LibraryTab::Local => this.hub.rescan_local_tracks(),
                    _ => {}
                }
            }
            cx.notify();
        },
    );

    let stage_w = (app.viewport_size[0] - app.stage_insets[0] - app.stage_insets[1]).max(320.0);
    let pad_x = if stage_w < 860.0 { 16.0 } else { 28.0 };
    let anim_on = app.hub.prefs.animations_enabled && !app.hub.prefs.performance_profile.is_lite();
    let lib_tab_anim_key = active_tab_idx.unwrap_or(0) as u64;
    let tab_t = crate::views::tab_transition_progress("lib_tab_content", lib_tab_anim_key, anim_on);
    let tab_slide_y = (1.0 - tab_t) * 10.0;
    let tab_opacity = 0.25 + 0.75 * tab_t;

    // Clean two-row Library header: title + item badge on top, full-width left-aligned segmented bar below.
    let header_count = match (app.hub.archive_open, app.hub.library_tab) {
        (true, _) => app.hub.archive.as_ref().map(|v| v.len()).unwrap_or(0),
        (false, LibraryTab::Likes) => app.hub.likes.len(),
        (false, LibraryTab::Playlists) => app.hub.playlists.len(),
        (false, LibraryTab::History) => app.hub.history.len(),
        (false, LibraryTab::Offline) => app.hub.offline.len(),
        (false, LibraryTab::Local) => app.hub.local_tracks.len(),
    };
    let mut root = div()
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
                .flex_col()
                .gap(px(12.0))
                .child(
                    div()
                        .w_full()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(12.0))
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_2xl()
                                .font_weight(FontWeight::BOLD)
                                .text_color(pal.text_primary)
                                .child(tr("nav.library")),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .px(px(10.0))
                                .py(px(4.0))
                                .rounded(px(999.0))
                                .bg(pal.glass)
                                .border_1()
                                .border_color(pal.glass_rim)
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(pal.text_secondary)
                                .child(format!("{header_count}")),
                        ),
                )
                .child(
                    div()
                        .w_full()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .child(tabs_seg),
                ),
        );

    if app.hub.archive_open {
        let rep_tracks = app.hub.archive.clone().unwrap_or_default();
        return root
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .pt(px(tab_slide_y))
                    .opacity(tab_opacity)
                    .overflow_hidden()
                    .child(crate::views::pages::details::render_reposts_showcase(
                        app,
                        "lib_reposts",
                        rep_tracks,
                        app.hub.archive_loading,
                        snap,
                        pal,
                        cx,
                    )),
            )
            .into_any_element();
    }

    match app.hub.library_tab {
        LibraryTab::Likes => {
            let filter_focused = app.active_field == ActiveTextField::LikesFilter;
            let likes_arc = app.hub.filtered_likes_arc();
            let cur_sort = app.hub.likes_sort;
            let sort_opts = [
                (TrackSortMode::Newest, loc("Newest", "Новые")),
                (TrackSortMode::Oldest, loc("Oldest", "Старые")),
                (TrackSortMode::Title, loc("A-Z", "А-Я")),
                (TrackSortMode::Artist, loc("Artist", "Артист")),
                (TrackSortMode::Duration, loc("Duration", "Длительность")),
            ];
            let sort_labels: Vec<SharedString> =
                sort_opts.iter().map(|(_, l)| SharedString::from(*l)).collect();
            let sort_idx = sort_opts.iter().position(|(s, _)| *s == cur_sort);
            let sort_seg = sliding_pill_bar(
                app,
                "lk_sort_seg",
                &sort_labels,
                sort_idx,
                11.0,
                5.0,
                pal.glass,
                pal.glass_elevated,
                pal,
                true,
                cx,
                move |this, idx, cx| {
                    this.hub.likes_sort = sort_opts[idx].0;
                    cx.notify();
                },
            );

            let likes_count = likes_arc.len();
            let cards_mode = app.lib_cards_view;
            let view_labels = [
                SharedString::from(loc("Cards", "Карточки")),
                SharedString::from(loc("List", "Список")),
            ];
            let view_seg = sliding_pill_bar(
                app,
                "lib_view_seg",
                &view_labels,
                Some(if cards_mode { 0 } else { 1 }),
                11.0,
                5.0,
                pal.glass,
                pal.glass_elevated,
                pal,
                true,
                cx,
                |this, idx, cx| {
                    this.set_lib_cards_view(idx == 0);
                    cx.notify();
                },
            );
            let play_all_q = Arc::clone(&likes_arc);

            let sort_row = div()
                .w_full()
                .min_w_0()
                .flex()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(px(10.0))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap(px(8.0))
                        .child(
                            text_box_display_with_state(
                                "likes_filter_input",
                                &app.hub.likes_filter_query,
                                loc("Filter likes…", "Фильтр лайков…"),
                                filter_focused,
                                false,
                                app.text_edits.get(ActiveTextField::LikesFilter),
                                pal,
                            )
                            .w(px(if stage_w < 920.0 { 168.0 } else { 216.0 }))
                            .flex_shrink_0()
                            .rounded(px(999.0))
                            .bg(pal.glass)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.focus_text_field(ActiveTextField::LikesFilter);
                                cx.notify();
                            })),
                        )
                        .child(div().flex_shrink_0().child(sort_seg))
                        .child(
                            action_pill(
                                "likes_play_all",
                                loc("Play all", "Слушать всё"),
                                pal.pill_active_bg,
                                pal.pill_active_fg,
                                pal,
                            )
                            .flex_shrink_0()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if !play_all_q.is_empty() {
                                    this.player_play_queue((*play_all_q).clone(), 0);
                                }
                                cx.notify();
                            })),
                        ),
                )
                .child(
                    div()
                        .ml_auto()
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .gap(px(10.0))
                        .child(view_seg)
                        .child(
                            div()
                                .flex_shrink_0()
                                .whitespace_nowrap()
                                .text_xs()
                                .text_color(pal.text_secondary)
                                .child(format!("{likes_count} {}", loc("tracks", "тр."))),
                        ),
                );

            let body_el: AnyElement = if cards_mode {
                let grid_h = app.smooth_scroll.handle("likes_grid_scroll");
                let cur_id = snap.current_track.as_ref().map(|t| t.id);
                // Virtualized row grid so 1000+ likes scroll smoothly at 144Hz+ with zero frame drop!
                let avail_w = (stage_w - pad_x * 2.0 - 4.0).max(300.0);
                let tile_w = 156.0_f32;
                let gap_x = 18.0_f32;
                let cols = ((avail_w + gap_x) / (tile_w + gap_x)).floor().max(2.0) as usize;
                let row_count = likes_count.div_ceil(cols);
                const TILE_ROW_H: f32 = 212.0;
                const OVERSCAN: usize = 1;
                const DOCK_PAD: f32 = 122.0;
                let total_h = row_count as f32 * TILE_ROW_H + DOCK_PAD;
                let scroll_y = (-app.smooth_scroll.current_y("likes_grid_scroll")).max(0.0);
                let est_h = app.viewport_size[1].max(720.0);
                let first_r = ((scroll_y / TILE_ROW_H).floor() as usize)
                    .saturating_sub(OVERSCAN)
                    .min(row_count);
                let last_r =
                    (((scroll_y + est_h) / TILE_ROW_H).ceil() as usize + OVERSCAN).min(row_count);
                let top_pad = first_r as f32 * TILE_ROW_H;
                let bot_pad = (row_count.saturating_sub(last_r)) as f32 * TILE_ROW_H + DOCK_PAD;

                let mut rows_col = div()
                    .w_full()
                    .h(px(total_h))
                    .pt(px(top_pad))
                    .pb(px(bot_pad))
                    .flex()
                    .flex_col()
                    .gap(px(16.0));
                for r in first_r..last_r {
                    let s_idx = r * cols;
                    let e_idx = (s_idx + cols).min(likes_count);
                    let mut row_el = div().w_full().flex().justify_between().gap(px(gap_x));
                    for idx in s_idx..e_idx {
                        let tr = &likes_arc[idx];
                        let is_playing_t = cur_id == Some(tr.id);
                        let unavail = snap.is_track_unavailable(tr.id);
                        row_el = row_el.child(borderless_track_tile(
                            app,
                            "lk_card",
                            idx,
                            tr,
                            Arc::clone(&likes_arc),
                            tile_w,
                            is_playing_t,
                            unavail,
                            pal,
                            cx,
                        ));
                    }
                    for _ in (e_idx - s_idx)..cols {
                        row_el = row_el.child(div().w(px(tile_w)).flex_shrink_0());
                    }
                    rows_col = rows_col.child(row_el);
                }

                let max_h_hint = (total_h - est_h * 0.65).max(0.0);
                let inner_scroll = div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .on_scroll(cx.listener(move |this, ev: &gpui::ScrollEvent, _, cx| {
                        let dy = f32::from(ev.delta.pixel_delta(px(56.0)).y);
                        this.smooth_scroll.push_scroll_y(
                            "likes_grid_scroll",
                            dy,
                            ev.delta.precise(),
                            Some(max_h_hint),
                        );
                        cx.stop_propagation();
                        cx.notify();
                    }))
                    .child(rows_col);
                let mut inner_scroll = inner_scroll;
                if app.hub.likes_next_href.is_some() {
                    inner_scroll = inner_scroll.child(
                        div().flex().justify_center().pb(px(116.0)).child(
                            action_pill(
                                "likes_more",
                                loc("Load more likes", "Загрузить ещё лайки"),
                                pal.glass,
                                pal.text_primary,
                                pal,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.hub.load_more_likes();
                                cx.notify();
                            })),
                        ),
                    );
                }
                div()
                    .id("likes_grid_scroll")
                    .size_full()
                    .min_w_0()
                    .overflow_y_scroll()
                    .overflow_x_hidden()
                    .track_scroll(&grid_h)
                    .child(inner_scroll)
                    .into_any_element()
            } else {
                let mut col = div().size_full().flex().flex_col().gap(px(8.0));
                col = col.child(
                    div()
                        .flex_1()
                        .overflow_hidden()
                        .child(render_virtualized_track_list(
                            app,
                            "likes_vlist",
                            likes_arc,
                            None,
                            false,
                            snap,
                            *pal,
                            cx,
                        )),
                );
                if app.hub.likes_next_href.is_some() {
                    col = col.child(
                        div().flex().justify_center().pb(px(96.0)).child(
                            action_pill(
                                "likes_more_list",
                                loc("Load more likes", "Загрузить ещё лайки"),
                                pal.glass,
                                pal.text_primary,
                                pal,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.hub.load_more_likes();
                                cx.notify();
                            })),
                        ),
                    );
                }
                col.into_any_element()
            };
            root = root
                .child(
                    div()
                        .pt(px(tab_slide_y))
                        .opacity(tab_opacity)
                        .child(sort_row),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .pt(px(tab_slide_y))
                        .opacity(tab_opacity)
                        .overflow_hidden()
                        .child(body_el),
                );
        }
        LibraryTab::Playlists => {
            let focused = app.active_field == ActiveTextField::NewPlaylistTitle;
            let pl_scroll_h = app.smooth_scroll.handle("pl_scroll");
            let mut body = div()
                .id("pl_scroll")
                .track_scroll(&pl_scroll_h)
                .on_scroll(cx.listener(|this, ev: &gpui::ScrollEvent, _, cx| {
                    let dy = f32::from(ev.delta.pixel_delta(px(52.0)).y);
                    this.smooth_scroll.push_wheel_y("pl_scroll", dy, None);
                    cx.notify();
                }))
                .flex_1()
                .w_full()
                .min_w_0()
                .overflow_y_scroll()
                .overflow_x_hidden()
                .pb(px(116.0))
                .flex()
                .flex_col()
                .gap(px(16.0));

            body = body.child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        text_box_display_with_state(
                            "lib_new_pl_title",
                            &app.hub.new_playlist_title,
                            loc("New playlist title…", "Название нового плейлиста…"),
                            focused,
                            false,
                            app.text_edits.get(ActiveTextField::NewPlaylistTitle),
                            pal,
                        )
                        .w(px(260.0))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.focus_text_field(ActiveTextField::NewPlaylistTitle);
                            cx.notify();
                        })),
                    )
                    .child(
                        action_pill(
                            "lib_create_pl",
                            loc("Create", "Создать"),
                            pal.pill_active_bg,
                            pal.pill_active_fg,
                            pal,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            let title = this.hub.new_playlist_title.clone();
                            this.hub.create_playlist_with_tracks(
                                title,
                                vec![],
                                this.hub.new_playlist_public,
                            );
                            cx.notify();
                        })),
                    )
                    .child(
                        action_pill(
                            "lib_create_local_pl",
                            loc("Local", "Локальный"),
                            pal.surface,
                            pal.text_primary,
                            pal,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            let title = this.hub.new_playlist_title.clone();
                            this.hub.create_local_playlist(title, vec![]);
                            cx.notify();
                        })),
                    )
                    .child(
                        action_pill(
                            "lib_refresh_pls",
                            loc("Refresh", "Обновить"),
                            pal.surface,
                            pal.text_primary,
                            pal,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.hub.load_playlists();
                            cx.notify();
                        })),
                    ),
            );

            if let Some(ref err) = app.hub.local_playlists_corrupt_error {
                body = body.child(
                    section_card(pal)
                        .child(
                            div()
                                .text_xs()
                                .text_color(pal.err_red)
                                .child(format!(
                                    "{}: {err}",
                                    loc(
                                        "Local playlists are corrupted (backup saved)",
                                        "Локальные плейлисты повреждены (бэкап сохранён)",
                                    )
                                )),
                        )
                        .child(
                            action_pill(
                                "reset_corrupt_lp",
                                loc("Reset corrupted list", "Сбросить повреждённый список"),
                                pal.err_red,
                                crate::theme::rgba_u8(255, 255, 255, 255),
                                pal,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.hub.reset_corrupt_local_playlists();
                                cx.notify();
                            })),
                        ),
                );
            }

            let pls = app.hub.playlists.clone();
            let mut grid = div()
                .w_full()
                .flex()
                .flex_wrap()
                .items_start()
                .content_start()
                .gap(px(18.0));
            for (i, pl) in pls.into_iter().enumerate() {
                let kind = loc(pl.release_kind_en(), pl.release_kind_ru());
                let sub = format!("{kind} · {} {}", pl.track_count.max(pl.tracks.len() as u64), loc("tracks", "тр."));
                grid = grid.child(borderless_playlist_tile(
                    app,
                    "lib_pl_card",
                    i,
                    &pl,
                    sub,
                    156.0,
                    pal,
                    cx,
                ));
            }
            body = body.child(grid);

            let local_pls = app.hub.local_playlists.clone();
            if !local_pls.is_empty() {
                body = body.child(
                    div()
                        .text_base()
                        .font_weight(FontWeight::BOLD)
                        .text_color(pal.text_primary)
                        .child(loc("Local playlists (offline)", "Локальные плейлисты (офлайн)")),
                );
                for (i, lp) in local_pls.into_iter().enumerate() {
                    let tracks = lp.tracks.clone();
                    let lpid = lp.id;
                    body = body.child(
                        section_card(pal)
                            .p(px(12.0))
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap(px(10.0))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_sm()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pal.text_primary)
                                    .whitespace_nowrap()
                                    .overflow_hidden()
                                    .truncate()
                                    .child(format!("{} ({} {})", lp.title, tracks.len(), loc("tracks", "треков"))),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .flex()
                                    .gap(px(6.0))
                                    .child(
                                        action_pill(
                                            ("lp_play", i),
                                            "▶",
                                            pal.pill_active_bg,
                                            pal.pill_active_fg,
                                            pal,
                                        )
                                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            cx.stop_propagation();
                                            this.player_play_queue(tracks.clone(), 0);
                                            cx.notify();
                                        })),
                                    )
                                    .child(
                                        action_pill(
                                            ("lp_del", i),
                                            "✕",
                                            pal.surface,
                                            pal.err_red,
                                            pal,
                                        )
                                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            cx.stop_propagation();
                                            this.hub.delete_local_playlist(lpid);
                                            cx.notify();
                                        })),
                                    ),
                            ),
                    );
                }
            }
            root = root.child(
                div()
                    .flex_1()
                    .min_w_0()
                    .pt(px(tab_slide_y))
                    .opacity(tab_opacity)
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .child(body),
            );
        }
        LibraryTab::History => {
            let h = app.hub.history_arc();
            let play_h = Arc::clone(&h);
            let list_el =
                render_virtualized_track_list(app, "history_vlist", h, None, false, snap, *pal, cx);
            root = root
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(
                            action_pill(
                                "hist_play_all",
                                loc("Play all", "Слушать всё"),
                                pal.pill_active_bg,
                                pal.pill_active_fg,
                                pal,
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if !play_h.is_empty() {
                                    this.player_play_queue((*play_h).clone(), 0);
                                }
                                cx.notify();
                            })),
                        )
                        .child(
                            action_pill(
                                "hist_refresh",
                                loc("Refresh", "Обновить"),
                                pal.glass,
                                pal.text_primary,
                                pal,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.hub.load_history();
                                cx.notify();
                            })),
                        ),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .pt(px(tab_slide_y))
                        .opacity(tab_opacity)
                        .overflow_hidden()
                        .child(list_el),
                );
        }
        LibraryTab::Offline => {
            let total_mb = app.hub.offline.iter().map(|e| e.file_size_bytes).sum::<u64>() as f64
                / (1024.0 * 1024.0);
            let sizes = Arc::new(
                app.hub
                    .offline
                    .iter()
                    .map(|e| e.file_size_bytes)
                    .collect::<Vec<_>>(),
            );
            let q = app.hub.offline_queue_arc();
            let q_play = Arc::clone(&q);
            let offline_dir = app.hub.api.storage().paths().downloads_dir.clone();
            let list_el = render_virtualized_track_list(
                app,
                "offline_vlist",
                q.clone(),
                Some(sizes),
                true,
                snap,
                *pal,
                cx,
            );
            root = root
                .child(
                    div()
                        .w_full()
                        .min_w_0()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .justify_between()
                        .gap(px(10.0))
                        .child(div().text_xs().text_color(pal.text_secondary).child(format!(
                            "{}: {} · {} {:.1} MB",
                            loc("Offline tracks", "Оффлайн треков"),
                            q.len(),
                            loc("Used", "Занято"),
                            total_mb
                        )))
                        .child(
                            div()
                                .flex()
                                .gap(px(8.0))
                                .child(
                                    action_pill(
                                        "off_play_all",
                                        loc("Play all", "Слушать всё"),
                                        pal.pill_active_bg,
                                        pal.pill_active_fg,
                                        pal,
                                    )
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if !q_play.is_empty() {
                                            this.player_play_queue((*q_play).clone(), 0);
                                        }
                                        cx.notify();
                                    })),
                                )
                                .child(
                                    action_pill(
                                        "off_open_dir",
                                        loc("Open folder", "Открыть папку"),
                                        pal.glass,
                                        pal.text_primary,
                                        pal,
                                    )
                                    .on_click(cx.listener(move |_, _, _, _| {
                                        let _ = std::process::Command::new("explorer")
                                            .arg(&offline_dir)
                                            .spawn();
                                    })),
                                ),
                        ),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .pt(px(tab_slide_y))
                        .opacity(tab_opacity)
                        .overflow_hidden()
                        .child(list_el),
                );
        }
        LibraryTab::Local => {
            let list = app.hub.local_tracks_arc();
            let list_play = Arc::clone(&list);
            let list_el =
                render_virtualized_track_list(app, "local_vlist", list, None, false, snap, *pal, cx);
            root = root
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap(px(8.0))
                        .child(
                            action_pill(
                                "local_play_all",
                                loc("Play all", "Слушать всё"),
                                pal.pill_active_bg,
                                pal.pill_active_fg,
                                pal,
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if !list_play.is_empty() {
                                    this.player_play_queue((*list_play).clone(), 0);
                                }
                                cx.notify();
                            })),
                        )
                        .child(
                            action_pill(
                                "local_add_dir",
                                loc("Add Music Folder…", "Добавить папку с музыкой…"),
                                pal.glass_elevated,
                                pal.text_primary,
                                pal,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(dir) = rfd::FileDialog::new().pick_folder() {
                                    let p = dir.to_string_lossy().to_string();
                                    if !this.hub.prefs.local_music_folders.contains(&p) {
                                        this.hub.prefs.local_music_folders.push(p);
                                        this.hub.save_prefs();
                                        this.hub.rescan_local_tracks();
                                    }
                                }
                                cx.notify();
                            })),
                        )
                        .child(
                            action_pill(
                                "local_rescan",
                                loc("Rescan", "Пересканировать"),
                                pal.glass,
                                pal.text_primary,
                                pal,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.hub.rescan_local_tracks();
                                cx.notify();
                            })),
                        ),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .pt(px(tab_slide_y))
                        .opacity(tab_opacity)
                        .overflow_hidden()
                        .child(list_el),
                );
        }
    }
    root.into_any_element()
}
