use crate::app::RustsoundGpuiApp;
use crate::assets::icon_svg;
use crate::text_input::ActiveTextField;
use crate::theme::{GpuiPalette, rgba_u8};
use crate::views::{artwork_box, format_time_secs, glass_capsule, icon_btn};
use gpui::{AnyElement, Context, FontWeight, MouseButton, div, prelude::*, px};
use rc_audio::{PlaybackSnapshot, RepeatMode};
use rc_ui_core::i18n::loc;
use rc_ui_core::prefs::{NavPage, NowPlayingSide};

/// Borderless Nimbus top bar with floating Liquid Glass capsules:
/// Left: Nimbus mark + back/forward + Search pill · Center: pill navigation · Right: utilities + window controls.
pub fn render_topbar(
    app: &mut RustsoundGpuiApp,
    pal: &GpuiPalette,
    cx: &mut Context<RustsoundGpuiApp>,
) -> AnyElement {
    let cur_page = app.hub.page;
    let can_back = app.hub.can_go_back();
    let can_fwd = app.hub.can_go_forward();
    let transp = rgba_u8(0, 0, 0, 0);

    let nav_items = [
        (NavPage::Home, loc("Home", "Главная")),
        (NavPage::Feed, loc("Feed", "Лента")),
        (NavPage::Reels, loc("Reels", "Рилсы")),
        (NavPage::Friends, loc("Friends", "Друзья")),
        (NavPage::Library, loc("Library", "Медиатека")),
        (NavPage::Stats, loc("Stats", "Итоги")),
    ];

    // Left cluster wrapped in flex_1 so center_nav stays dead-center!
    let left = div()
        .flex_1()
        .min_w_0()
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
                .cursor_pointer()
                .on_click(cx.listener(|this, _, _, cx| {
                    this.hub.navigate_to(NavPage::Home);
                    cx.notify();
                }))
                .child(icon_svg("icons/nimbus.svg").w(px(26.0)).h(px(18.0)).text_color(pal.text_primary))
                .child(
                    div()
                        .text_base()
                        .font_weight(FontWeight::BOLD)
                        .text_color(pal.text_primary)
                        .child("Nimbus"),
                ),
        )
        .child(
            glass_capsule(pal, 999.0)
                .px(px(4.0))
                .py(px(3.0))
                .gap(px(2.0))
                .child(
                    icon_btn(
                        "tb_back",
                        "icons/back.svg",
                        26.0,
                        14.0,
                        if can_back { pal.text_primary } else { pal.text_muted },
                        transp,
                        pal.surface_hover,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.hub.go_back();
                        cx.notify();
                    })),
                )
                .child(
                    icon_btn(
                        "tb_fwd",
                        "icons/forward.svg",
                        26.0,
                        14.0,
                        if can_fwd { pal.text_primary } else { pal.text_muted },
                        transp,
                        pal.surface_hover,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.hub.go_forward();
                        cx.notify();
                    })),
                ),
        )
        .child(
            glass_capsule(pal, 999.0)
                .id("tb_search_pill")
                .w(px(196.0))
                .h(px(34.0))
                .px(px(12.0))
                .justify_between()
                .gap(px(8.0))
                .cursor_pointer()
                .hover(|s| s.bg(pal.glass_elevated))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.command_palette_open = true;
                    this.active_field = ActiveTextField::CommandPalette;
                    cx.notify();
                }))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(7.0))
                        .child(icon_svg("icons/search.svg").size(px(14.0)).text_color(pal.text_secondary))
                        .child(
                            div()
                                .text_xs()
                                .text_color(pal.text_secondary)
                                .child(loc("Search…", "Поиск…")),
                        ),
                )
                .child(
                    div()
                        .px(px(6.0))
                        .py(px(2.0))
                        .rounded(px(6.0))
                        .bg(pal.surface)
                        .text_xs()
                        .text_color(pal.text_muted)
                        .child("Ctrl+K"),
                ),
        );

    // Center cluster: floating Liquid Glass pill navigation bar
    let mut center_nav = glass_capsule(pal, 999.0)
        .px(px(5.0))
        .py(px(4.0))
        .gap(px(2.0));
    for (page, label) in nav_items {
        let active = cur_page == page;
        center_nav = center_nav.child(
            div()
                .id(("top_nav", page as usize))
                .px(px(14.0))
                .py(px(6.0))
                .rounded(px(999.0))
                .bg(if active { pal.glass_elevated } else { transp })
                .text_xs()
                .font_weight(if active { FontWeight::SEMIBOLD } else { FontWeight::MEDIUM })
                .text_color(if active { pal.text_primary } else { pal.text_secondary })
                .cursor_pointer()
                .hover(move |s| {
                    if !active {
                        s.bg(pal.surface).text_color(pal.text_primary)
                    } else {
                        s
                    }
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.images.cancel_stale_fetches();
                    this.hub.navigate_to(page);
                    cx.notify();
                }))
                .child(label),
        );
    }

    // Right cluster wrapped in matching flex_1 so center_nav is strictly centered!
    let settings_active = cur_page == NavPage::Settings;
    let island_on = app.island_enabled;
    let right = div()
        .flex_1()
        .min_w_0()
        .flex()
        .items_center()
        .justify_end()
        .gap(px(8.0))
        .child(
            glass_capsule(pal, 999.0)
                .px(px(5.0))
                .py(px(3.0))
                .gap(px(3.0))
                .child(
                    icon_btn(
                        "tb_island",
                        "icons/island.svg",
                        28.0,
                        15.0,
                        if island_on { pal.accent } else { pal.text_secondary },
                        if island_on { pal.accent_soft } else { transp },
                        pal.surface_hover,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.toggle_dynamic_island(cx);
                        cx.notify();
                    })),
                )
                .child(
                    icon_btn(
                        "tb_settings",
                        "icons/settings.svg",
                        28.0,
                        15.0,
                        if settings_active { pal.text_primary } else { pal.text_secondary },
                        if settings_active { pal.surface_hover } else { transp },
                        pal.surface_hover,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.hub.navigate_to(NavPage::Settings);
                        cx.notify();
                    })),
                )
                .child(
                    icon_btn(
                        "tb_profile",
                        "icons/user.svg",
                        28.0,
                        15.0,
                        pal.text_secondary,
                        transp,
                        pal.surface_hover,
                    )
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
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(2.0))
                .child(
                    icon_btn(
                        "win_min",
                        "icons/minimize.svg",
                        28.0,
                        14.0,
                        pal.text_secondary,
                        transp,
                        pal.surface_hover,
                    )
                    .on_click(|_, window, _| window.minimize_window()),
                )
                .child(
                    icon_btn(
                        "win_max",
                        "icons/maximize.svg",
                        28.0,
                        12.0,
                        pal.text_secondary,
                        transp,
                        pal.surface_hover,
                    )
                    .on_click(|_, window, _| window.zoom_window()),
                )
                .child(
                    icon_btn(
                        "win_close",
                        "icons/close.svg",
                        28.0,
                        14.0,
                        pal.text_secondary,
                        transp,
                        rgba_u8(232, 17, 35, 220),
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.handle_close_request(window, cx);
                    })),
                ),
        );

    div()
        .h(px(62.0))
        .w_full()
        .px(px(16.0))
        .bg(pal.topbar_bg)
        .flex()
        .items_center()
        .justify_between()
        .gap(px(12.0))
        .on_mouse_down(MouseButton::Left, |_, window, _| {
            window.start_window_move();
        })
        .child(left)
        .child(center_nav)
        .child(right)
        .into_any_element()
}

/// Spotify-style Liquid Glass «Сейчас играет» side panel (Right default / Left / Hidden).
pub fn render_now_playing_panel(
    app: &mut RustsoundGpuiApp,
    snap: &PlaybackSnapshot,
    pal: &GpuiPalette,
    cx: &mut Context<RustsoundGpuiApp>,
) -> AnyElement {
    let cur = snap.current_track.clone();
    let art = app
        .images
        .get_or_load_current_track(cur.as_ref().and_then(|t| t.best_artwork_url()).as_deref());
    let transp = rgba_u8(0, 0, 0, 0);
    let acc = pal.accent_rgb;

    let mut panel = div()
        .w(px(292.0))
        .h_full()
        .flex_shrink_0()
        .mx(px(10.0))
        // Right Now Playing card sits gracefully beside main content (zero dead margin!)
        .mt(px(62.0))
        .mb(px(12.0))
        .mr(px(12.0))
        .p(px(16.0))
        .rounded(px(22.0))
        .bg(pal.glass)
        .border_1()
        .border_color(pal.glass_rim)
        .shadow(vec![
            gpui::BoxShadow {
                color: rgba_u8(0, 0, 0, if pal.is_light { 24 } else { 96 }).into(),
                offset: gpui::point(px(0.0), px(14.0)),
                blur_radius: px(36.0),
                spread_radius: px(0.0),
                inset: false,
            },
            gpui::BoxShadow {
                color: rgba_u8(255, 255, 255, if pal.is_light { 185 } else { 44 }).into(),
                offset: gpui::point(px(0.0), px(1.0)),
                blur_radius: px(1.5),
                spread_radius: px(0.0),
                inset: true,
            },
        ])
        .flex()
        .flex_col()
        .gap(px(14.0))
        .overflow_hidden();

    // Header
    panel = panel.child(
        div()
            .flex()
            .items_center()
            .justify_between()
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(pal.text_primary)
                    .child(loc("Now playing", "Сейчас играет")),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(2.0))
                    .child(
                        icon_btn(
                            "np_zen",
                            "icons/zen.svg",
                            26.0,
                            13.0,
                            pal.text_secondary,
                            transp,
                            pal.surface_hover,
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.set_zen_mode(true, window);
                            cx.notify();
                        })),
                    )
                    .child(
                        icon_btn(
                            "np_close",
                            "icons/close.svg",
                            26.0,
                            13.0,
                            pal.text_secondary,
                            transp,
                            pal.surface_hover,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.hub.prefs.now_playing_side = NowPlayingSide::Hidden;
                            this.hub.save_prefs();
                            cx.notify();
                        })),
                    ),
            ),
    );

    if let Some(ref tr) = cur {
        let liked = app.hub.liked_ids.contains(&tr.id);
        let tr_like = tr.clone();
        let tr_hero = tr.clone();
        let tr_vibe = tr.clone();
        let artist_id = tr.user.id;
        let artist_name = tr.user.display_name().to_string();

        // Large cover + title/artist/heart
        panel = panel
            .child(
                div()
                    .id("np_cover")
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.set_zen_mode(true, window);
                        cx.notify();
                    }))
                    .child(artwork_box(art, 258.0, 16.0, pal)),
            )
            .child(
                div()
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
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.hub.open_track_hero(tr_hero.clone());
                                cx.notify();
                            }))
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
                    .child(
                        icon_btn(
                            "np_heart",
                            if liked { "icons/heart_filled.svg" } else { "icons/heart.svg" },
                            32.0,
                            18.0,
                            if liked { pal.heart_red } else { pal.text_secondary },
                            transp,
                            pal.surface_hover,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.hub.toggle_like(&tr_like);
                            cx.notify();
                        })),
                    ),
            );

        // Cover-accented Lyrics preview card
        let lyrics_bg = if pal.is_light {
            rgba_u8(acc[0], acc[1], acc[2], 36)
        } else {
            rgba_u8(acc[0], acc[1], acc[2], 44)
        };
        let mut lyr_body = div().flex().flex_col().gap(px(5.0));
        if let Some(ref lyr) = app.hub.current_lyrics {
            if !lyr.synced.is_empty() {
                let active_idx = lyr
                    .synced
                    .iter()
                    .rposition(|l| snap.position_secs + lyr.offset_secs >= l.time_secs)
                    .unwrap_or(0);
                let start = active_idx.saturating_sub(1);
                let end = (active_idx + 3).min(lyr.synced.len());
                for idx in start..end {
                    let is_cur = idx == active_idx;
                    lyr_body = lyr_body.child(
                        div()
                            .text_sm()
                            .font_weight(if is_cur { FontWeight::BOLD } else { FontWeight::NORMAL })
                            .text_color(if is_cur { pal.text_primary } else { pal.text_secondary })
                            .child(lyr.synced[idx].text.clone()),
                    );
                }
            } else if let Some(ref plain) = lyr.plain {
                let snippet: String = plain.lines().take(3).collect::<Vec<_>>().join("\n");
                lyr_body = lyr_body.child(div().text_xs().text_color(pal.text_secondary).child(snippet));
            } else {
                lyr_body = lyr_body.child(
                    div()
                        .text_xs()
                        .text_color(pal.text_secondary)
                        .child(loc("Lyrics not found", "Текст не найден")),
                );
            }
        } else {
            lyr_body = lyr_body.child(
                div()
                    .text_xs()
                    .text_color(pal.text_secondary)
                    .child(if app.hub.lyrics_loading {
                        loc("Searching lyrics…", "Поиск текста…")
                    } else {
                        loc("Open lyrics", "Нажми, чтобы загрузить текст")
                    }),
            );
        }

        panel = panel.child(
            div()
                .id("np_lyrics_card")
                .p(px(14.0))
                .rounded(px(16.0))
                .bg(lyrics_bg)
                .border_1()
                .border_color(rgba_u8(acc[0], acc[1], acc[2], 62))
                .cursor_pointer()
                .flex()
                .flex_col()
                .gap(px(8.0))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.lyrics_open = true;
                    if let Some(t) = this.audio.current_track() {
                        this.hub.ensure_lyrics_for_track(&t);
                    }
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
                                .child(loc("Lyrics preview", "Предпросмотр текста")),
                        )
                        .child(icon_svg("icons/zen.svg").size(px(12.0)).text_color(pal.text_secondary)),
                )
                .child(lyr_body),
        );

        // About artist card
        panel = panel.child(
            div()
                .id("np_artist_card")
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
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.hub.open_artist(artist_id);
                    cx.notify();
                }))
                .child(
                    div()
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
                                .text_sm()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(pal.text_primary)
                                .child(artist_name),
                        ),
                )
                .child(icon_svg("icons/forward.svg").size(px(14.0)).text_color(pal.text_secondary)),
        );

        // Similar vibe button
        panel = panel.child(
            div()
                .id("np_similar_vibe")
                .h(px(36.0))
                .rounded(px(999.0))
                .bg(pal.surface)
                .border_1()
                .border_color(pal.border)
                .cursor_pointer()
                .hover(|s| s.bg(pal.surface_hover))
                .flex()
                .items_center()
                .justify_center()
                .gap(px(7.0))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.audio.start_personal_wave(Some(tr_vibe.id));
                    this.hub.push_toast(loc("Wave tuned to this vibe", "Волна настроена на этот вайб"));
                    cx.notify();
                }))
                .child(icon_svg("icons/sparkle.svg").size(px(14.0)).text_color(pal.accent))
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(pal.text_primary)
                        .child(loc("Similar vibe next", "Похожий вайб далее")),
                ),
        );
    } else {
        panel = panel.child(
            div()
                .flex_1()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(10.0))
                .child(icon_svg("icons/nimbus.svg").w(px(56.0)).h(px(38.0)).text_color(pal.text_muted))
                .child(
                    div()
                        .text_sm()
                        .text_color(pal.text_secondary)
                        .child(loc("Start playing a track", "Включи любой трек")),
                ),
        );
    }

    panel.into_any_element()
}

/// Centered floating Liquid Glass bottom player dock (stays visible even with Dynamic Island ON).
pub fn render_bottom_player(
    app: &mut RustsoundGpuiApp,
    snap: &PlaybackSnapshot,
    pal: &GpuiPalette,
    cx: &mut Context<RustsoundGpuiApp>,
) -> AnyElement {
    let cur = snap.current_track.clone();
    let art = app
        .images
        .get_or_load_current_track(cur.as_ref().and_then(|t| t.small_artwork_url()).as_deref());
    let playing = snap.state.is_active();
    let transp = rgba_u8(0, 0, 0, 0);
    let prog = if snap.duration_secs > 0.1 {
        (snap.position_secs / snap.duration_secs).clamp(0.0, 1.0) as f32
    } else {
        0.0
    };

    // Left: cover (click -> Zen Fullscreen) + Title/Artist + red Heart
    let mut left = div()
        .w(px(270.0))
        .flex_shrink_0()
        .flex()
        .items_center()
        .gap(px(10.0))
        .overflow_hidden()
        .child(
            div()
                .id("pl_cover_zen")
                .cursor_pointer()
                .on_click(cx.listener(|this, _, window, cx| {
                    this.set_zen_mode(true, window);
                    cx.notify();
                }))
                .child(artwork_box(art, 44.0, 10.0, pal)),
        );

    if let Some(ref tr) = cur {
        let tr_open = tr.clone();
        let tr_like = tr.clone();
        let artist_id = tr.user.id;
        let liked = app.hub.liked_ids.contains(&tr.id);
        left = left
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .id("pl_open_track")
                            .w_full()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(pal.text_primary)
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .truncate()
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.hub.open_track_hero(tr_open.clone());
                                cx.notify();
                            }))
                            .child(tr.title.clone()),
                    )
                    .child(
                        div()
                            .id("pl_open_artist")
                            .w_full()
                            .text_xs()
                            .text_color(pal.text_secondary)
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .truncate()
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.hub.open_artist(artist_id);
                                cx.notify();
                            }))
                            .child(tr.user.display_name().to_string()),
                    ),
            )
            .child(
                icon_btn(
                    "pl_like_btn",
                    if liked { "icons/heart_filled.svg" } else { "icons/heart.svg" },
                    30.0,
                    16.0,
                    if liked { pal.heart_red } else { pal.text_secondary },
                    transp,
                    pal.surface_hover,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.hub.toggle_like(&tr_like);
                    cx.notify();
                })),
            );
    } else {
        left = left.child(
            div()
                .text_xs()
                .text_color(pal.text_secondary)
                .child(loc("Nothing playing", "Ничего не играет")),
        );
    }

    // Center: crisp transport controls + waveform scrubber with timestamps
    let play_fg = if pal.is_light {
        rgba_u8(255, 255, 255, 255)
    } else {
        rgba_u8(12, 14, 20, 255)
    };
    let transport = div()
        .flex()
        .items_center()
        .gap(px(8.0))
        .child(
            icon_btn(
                "pl_shuffle",
                "icons/shuffle.svg",
                28.0,
                14.0,
                if snap.shuffle { pal.accent } else { pal.text_secondary },
                if snap.shuffle { pal.accent_soft } else { transp },
                pal.surface_hover,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.audio.toggle_shuffle();
                cx.notify();
            })),
        )
        .child(
            icon_btn(
                "pl_prev",
                "icons/prev.svg",
                30.0,
                15.0,
                pal.text_primary,
                transp,
                pal.surface_hover,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.audio.prev_track();
                cx.notify();
            })),
        )
        .child(
            icon_btn(
                "pl_toggle",
                if playing { "icons/pause.svg" } else { "icons/play.svg" },
                38.0,
                16.0,
                play_fg,
                pal.text_primary,
                pal.text_primary,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.audio.toggle_play_pause();
                cx.notify();
            })),
        )
        .child(
            icon_btn(
                "pl_next",
                "icons/next.svg",
                30.0,
                15.0,
                pal.text_primary,
                transp,
                pal.surface_hover,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.audio.next_track();
                cx.notify();
            })),
        )
        .child(
            icon_btn(
                "pl_repeat",
                if snap.repeat == RepeatMode::One {
                    "icons/repeat_one.svg"
                } else {
                    "icons/repeat.svg"
                },
                28.0,
                14.0,
                if snap.repeat != RepeatMode::Off { pal.accent } else { pal.text_secondary },
                if snap.repeat != RepeatMode::Off { pal.accent_soft } else { transp },
                pal.surface_hover,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.audio.cycle_repeat();
                cx.notify();
            })),
        );

    let peaks_opt = cur.as_ref().and_then(|t| app.hub.waveforms.get(&t.id).cloned());
    let mut bars = div().flex_1().h(px(14.0)).flex().items_center().gap(px(2.0));
    let segs = 40usize;
    for i in 0..segs {
        let frac = (i as f32 + 0.5) / segs as f32;
        let amp = peaks_opt
            .as_ref()
            .and_then(|p| p.get((i * p.len()) / segs).copied())
            .unwrap_or(0.55)
            .clamp(0.2, 1.0);
        let h_px = if peaks_opt.is_some() {
            (amp * 13.0).max(3.0)
        } else {
            4.0
        };
        let col = if frac <= prog {
            pal.text_primary
        } else if frac <= snap.buffered_fraction {
            pal.text_muted
        } else {
            pal.surface_hover
        };
        let seek_frac = (i as f32) / segs as f32;
        bars = bars.child(
            div()
                .id(("scrub_bar", i))
                .flex_1()
                .h(px(h_px))
                .rounded(px(2.0))
                .bg(col)
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.audio.seek_fraction(seek_frac);
                    cx.notify();
                })),
        );
    }

    let center = div()
        .flex_1()
        .max_w(px(500.0))
        .flex()
        .flex_col()
        .items_center()
        .gap(px(4.0))
        .child(transport)
        .child(
            div()
                .w_full()
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(div().text_xs().text_color(pal.text_secondary).child(format_time_secs(snap.position_secs)))
                .child(bars)
                .child(div().text_xs().text_color(pal.text_secondary).child(format_time_secs(snap.duration_secs))),
        );

    // Right: compact SVG action row + mute/volume
    let vol_pct = (snap.volume * 100.0).round() as u32;
    let right = div()
        .w(px(240.0))
        .flex()
        .items_center()
        .justify_end()
        .gap(px(3.0))
        .child(
            icon_btn(
                "pl_lyrics",
                "icons/lyrics.svg",
                28.0,
                15.0,
                if app.lyrics_open { pal.accent } else { pal.text_secondary },
                if app.lyrics_open { pal.accent_soft } else { transp },
                pal.surface_hover,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.lyrics_open = !this.lyrics_open;
                if this.lyrics_open
                    && let Some(tr) = this.audio.current_track()
                {
                    this.hub.ensure_lyrics_for_track(&tr);
                }
                cx.notify();
            })),
        )
        .child(
            icon_btn(
                "pl_eq",
                "icons/eq.svg",
                28.0,
                15.0,
                if app.dsp_open { pal.accent } else { pal.text_secondary },
                if app.dsp_open { pal.accent_soft } else { transp },
                pal.surface_hover,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.dsp_open = !this.dsp_open;
                cx.notify();
            })),
        )
        .child(
            icon_btn(
                "pl_sleep",
                "icons/sleep.svg",
                28.0,
                14.0,
                if app.sleep_open || snap.sleep_mode != rc_audio::SleepTimerMode::Off {
                    pal.accent
                } else {
                    pal.text_secondary
                },
                if app.sleep_open { pal.accent_soft } else { transp },
                pal.surface_hover,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.sleep_open = !this.sleep_open;
                cx.notify();
            })),
        )
        .child(
            icon_btn(
                "pl_queue",
                "icons/queue.svg",
                28.0,
                15.0,
                if app.queue_open { pal.accent } else { pal.text_secondary },
                if app.queue_open { pal.accent_soft } else { transp },
                pal.surface_hover,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.queue_open = !this.queue_open;
                cx.notify();
            })),
        )
        .child(
            icon_btn(
                "pl_mute",
                if snap.muted { "icons/mute.svg" } else { "icons/volume.svg" },
                28.0,
                15.0,
                pal.text_secondary,
                transp,
                pal.surface_hover,
            )
            .on_click(cx.listener(|this, _, _, cx| {
                this.audio.toggle_mute();
                cx.notify();
            })),
        )
        .child(
            div()
                .id("pl_vol_step")
                .w(px(36.0))
                .text_xs()
                .text_color(pal.text_secondary)
                .cursor_pointer()
                .on_click(cx.listener(|this, _, _, cx| {
                    let cur_v = this.audio.snapshot().volume;
                    let next_v = if cur_v >= 0.95 { 0.35 } else { (cur_v + 0.15).min(1.0) };
                    this.audio.set_volume(next_v);
                    cx.notify();
                }))
                .child(format!("{vol_pct}%")),
        );

    // Floating centered Liquid Glass capsule dock!
    div()
        .w_full()
        .px(px(20.0))
        .flex()
        .items_center()
        .justify_center()
        .child(
            div()
                .w_full()
                .max_w(px(960.0))
                .h(px(68.0))
                .px(px(16.0))
                .rounded(px(22.0))
                .bg(pal.player_bg)
                .border_1()
                .border_color(pal.glass_rim)
                .shadow(vec![
                    gpui::BoxShadow {
                        color: rgba_u8(0, 0, 0, if pal.is_light { 36 } else { 128 }).into(),
                        offset: gpui::point(px(0.0), px(14.0)),
                        blur_radius: px(40.0),
                        spread_radius: px(0.0),
                        inset: false,
                    },
                    gpui::BoxShadow {
                        color: rgba_u8(255, 255, 255, if pal.is_light { 220 } else { 64 }).into(),
                        offset: gpui::point(px(0.0), px(1.0)),
                        blur_radius: px(1.5),
                        spread_radius: px(0.0),
                        inset: true,
                    },
                ])
                .flex()
                .items_center()
                .justify_between()
                .gap(px(16.0))
                .child(left)
                .child(center)
                .child(right),
        )
        .into_any_element()
}
