use crate::app::RustsoundGpuiApp;
use crate::text_input::ActiveTextField;
use crate::theme::GpuiPalette;
use crate::views::{action_pill, artwork_box, format_compact_num, format_time_ms, section_card, text_box_display};
use gpui::{AnyElement, Context, div, prelude::*, px};
use rc_audio::PlaybackSnapshot;
use rc_core::Track;
use rc_ui_core::i18n::{loc, tr};
use rc_ui_core::prefs::{FeedDurationFilter, LibraryTab, NavPage, TrackSortMode};
use std::sync::Arc;

pub fn render_active_page(
    app: &mut RustsoundGpuiApp,
    snap: &PlaybackSnapshot,
    pal: &GpuiPalette,
    cx: &mut Context<RustsoundGpuiApp>,
) -> AnyElement {
    match app.hub.page {
        NavPage::Home => render_home(app, snap, pal, cx),
        NavPage::Feed => render_feed(app, snap, pal, cx),
        NavPage::Search => render_search(app, snap, pal, cx),
        NavPage::Library => render_library(app, snap, pal, cx),
        NavPage::TrackDetail => render_track_detail(app, snap, pal, cx),
        NavPage::Artist => render_artist(app, snap, pal, cx),
        NavPage::PlaylistDetail => render_playlist_detail(app, snap, pal, cx),
        NavPage::Reels => render_reels(app, snap, pal, cx),
        NavPage::Friends => render_friends(app, snap, pal, cx),
        NavPage::Stats => render_stats(app, pal, cx),
        NavPage::Settings => crate::views::settings::render_settings(app, snap, pal, cx),
    }
}

fn render_virtualized_track_list(
    app: &mut RustsoundGpuiApp,
    id: &'static str,
    tracks: Arc<Vec<Track>>,
    file_sizes: Option<Arc<Vec<u64>>>,
    allow_offline_delete: bool,
    snap: &PlaybackSnapshot,
    pal: GpuiPalette,
    cx: &mut Context<RustsoundGpuiApp>,
) -> AnyElement {
    use crate::assets::icon_svg;
    use crate::theme::rgba_u8;
    use gpui::FontWeight;

    let count = tracks.len();
    if count == 0 {
        return div()
            .flex_1()
            .flex()
            .items_center()
            .justify_center()
            .text_sm()
            .text_color(pal.text_secondary)
            .child(loc("Nothing here yet", "Здесь пока пусто"))
            .into_any_element();
    }

    const ROW_H: f32 = 58.0;
    const OVERSCAN: usize = 6;
    let total_h = count as f32 * ROW_H;
    let scroll_h = app.smooth_scroll.handle(id);
    let scroll_y = (-app.smooth_scroll.current_y(id)).max(0.0);
    let est_view_h = 840.0;
    let first_idx = ((scroll_y / ROW_H).floor() as usize).saturating_sub(OVERSCAN).min(count);
    let last_idx = (((scroll_y + est_view_h) / ROW_H).ceil() as usize + OVERSCAN).min(count);
    let top_pad = first_idx as f32 * ROW_H;
    let bot_pad = (count.saturating_sub(last_idx)) as f32 * ROW_H + 96.0;

    let cur_id = snap.current_track.as_ref().map(|t| t.id);
    let is_active = snap.state.is_active();
    let transp = rgba_u8(0, 0, 0, 0);
    let row_hover_bg = if pal.is_light {
        rgba_u8(15, 23, 42, 12)
    } else {
        rgba_u8(255, 255, 255, 14)
    };
    let active_row_bg = if pal.is_light {
        rgba_u8(pal.accent_rgb[0], pal.accent_rgb[1], pal.accent_rgb[2], 24)
    } else {
        rgba_u8(pal.accent_rgb[0], pal.accent_rgb[1], pal.accent_rgb[2], 30)
    };

    let mut inner = div()
        .w_full()
        .h(px(total_h))
        .pt(px(top_pad))
        .pb(px(bot_pad))
        .flex()
        .flex_col();

    for idx in first_idx..last_idx {
        let tr = &tracks[idx];
        let this_playing = cur_id == Some(tr.id);
        let liked = app.hub.liked_ids.contains(&tr.id);
        let art = app
            .images
            .get_or_load(tr.small_artwork_url().as_deref().unwrap_or(""));
        let q_play = Arc::clone(&tracks);
        let q_next = Arc::clone(&tracks);
        let tr_like = tr.clone();
        let tr_pl = tr.clone();
        let tr_hero = tr.clone();
        let artist_id = tr.user.id;
        let tid = tr.id;
        let size_label = file_sizes
            .as_ref()
            .and_then(|s| s.get(idx).copied())
            .map(|b| format!("{:.1} MB", b as f64 / (1024.0 * 1024.0)));

        let mut right = div().flex_shrink_0().flex().items_center().gap(px(4.0));
        if let Some(sz) = size_label {
            right = right.child(div().mr(px(4.0)).text_xs().text_color(pal.text_muted).child(sz));
        }
        right = right
            .child(
                crate::views::icon_btn(
                    (id, idx * 7 + 1),
                    if liked { "icons/heart_filled.svg" } else { "icons/heart.svg" },
                    28.0,
                    15.0,
                    if liked { pal.heart_red } else { pal.text_muted },
                    transp,
                    pal.surface_hover,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.hub.toggle_like(&tr_like);
                    cx.notify();
                })),
            )
            .child(
                crate::views::icon_btn(
                    (id, idx * 7 + 2),
                    "icons/queue.svg",
                    28.0,
                    14.0,
                    pal.text_muted,
                    transp,
                    pal.surface_hover,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.audio.enqueue_next(q_next[idx].clone());
                    this.hub.push_toast(loc("Queued next", "Будет играть следующим"));
                    cx.notify();
                })),
            )
            .child(
                crate::views::icon_btn(
                    (id, idx * 7 + 3),
                    "icons/plus.svg",
                    28.0,
                    14.0,
                    pal.text_muted,
                    transp,
                    pal.surface_hover,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.hub.add_to_playlist_track = Some(tr_pl.clone());
                    cx.notify();
                })),
            )
            .child(
                div()
                    .w(px(40.0))
                    .text_xs()
                    .text_color(pal.text_secondary)
                    .child(format_time_ms(tr.duration_ms())),
            );

        if allow_offline_delete {
            right = right.child(
                crate::views::icon_btn(
                    (id, idx * 7 + 4),
                    "icons/trash.svg",
                    28.0,
                    14.0,
                    pal.err_red,
                    transp,
                    pal.surface_hover,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.hub.remove_offline_track(tid);
                    cx.notify();
                })),
            );
        }

        let row = div()
            .id((id, idx * 7))
            .h(px(ROW_H - 4.0))
            .mb(px(4.0))
            .w_full()
            .px(px(12.0))
            .rounded(px(14.0))
            .bg(if this_playing { active_row_bg } else { transp })
            .hover(move |s| {
                if this_playing { s } else { s.bg(row_hover_bg) }
            })
            .flex()
            .items_center()
            .justify_between()
            .gap(px(12.0))
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, _, cx| {
                if this_playing {
                    this.audio.toggle_play_pause();
                } else {
                    this.audio.play_queue((*q_play).clone(), idx);
                }
                cx.notify();
            }))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(12.0))
                    .overflow_hidden()
                    .child(
                        div()
                            .w(px(26.0))
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(if this_playing && is_active {
                                icon_svg("icons/wave.svg").size(px(15.0)).text_color(pal.accent).into_any_element()
                            } else if this_playing {
                                icon_svg("icons/play.svg").size(px(13.0)).text_color(pal.accent).into_any_element()
                            } else {
                                div().text_xs().text_color(pal.text_muted).child(format!("{}", idx + 1)).into_any_element()
                            }),
                    )
                    .child(artwork_box(art, 40.0, 9.0, &pal))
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
                                    .id((id, idx * 7 + 5))
                                    .w_full()
                                    .text_sm()
                                    .font_weight(if this_playing { FontWeight::BOLD } else { FontWeight::MEDIUM })
                                    .text_color(if this_playing { pal.accent } else { pal.text_primary })
                                    .whitespace_nowrap()
                                    .overflow_hidden()
                                    .truncate()
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.hub.open_track_hero(tr_hero.clone());
                                        cx.notify();
                                    }))
                                    .child(tr.title.clone()),
                            )
                            .child(
                                div()
                                    .id((id, idx * 7 + 6))
                                    .w_full()
                                    .text_xs()
                                    .text_color(pal.text_secondary)
                                    .whitespace_nowrap()
                                    .overflow_hidden()
                                    .truncate()
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.hub.open_artist(artist_id);
                                        cx.notify();
                                    }))
                                    .child(tr.user.display_name().to_string()),
                            ),
                    ),
            )
            .child(right);

        inner = inner.child(row);
    }

    div()
        .id((id, 999_999usize))
        .size_full()
        .overflow_y_scroll()
        .track_scroll(&scroll_h)
        .on_scroll(cx.listener(move |this, ev: &gpui::ScrollEvent, _, cx| {
            let dy = f32::from(ev.delta.pixel_delta(px(52.0)).y);
            this.smooth_scroll.push_wheel_y(id, dy, Some((total_h - 480.0).max(0.0)));
            cx.notify();
        }))
        .child(inner)
        .into_any_element()
}

fn render_home(
    app: &mut RustsoundGpuiApp,
    snap: &PlaybackSnapshot,
    pal: &GpuiPalette,
    cx: &mut Context<RustsoundGpuiApp>,
) -> AnyElement {
    use crate::assets::icon_svg;
    use crate::theme::rgba_u8;
    use gpui::FontWeight;
    use rc_core::{WaveCharacter, WaveLanguage, WaveMood};

    let transp = rgba_u8(0, 0, 0, 0);
    let wf = app.wave_filter.clone();
    let active_play_bg = pal.text_primary;
    let active_play_fg = if pal.is_light {
        rgba_u8(255, 255, 255, 255)
    } else {
        rgba_u8(12, 14, 20, 255)
    };
    let wave_playing = snap.personal_wave && snap.state.is_active();

    let home_scroll_h = app.smooth_scroll.handle("home_scroll");
    let mut body = div()
        .id("home_scroll")
        .track_scroll(&home_scroll_h)
        .on_scroll(cx.listener(|this, ev: &gpui::ScrollEvent, _, cx| {
            let dy = f32::from(ev.delta.pixel_delta(px(52.0)).y);
            this.smooth_scroll.push_wheel_y("home_scroll", dy, None);
            cx.notify();
        }))
        .size_full()
        .overflow_y_scroll()
        .px(px(28.0))
        .pt(px(76.0))
        .pb(px(108.0))
        .flex()
        .flex_col()
        .gap(px(26.0));

    // Centered «Моя волна» Hero directly over the living cover-accented aurora canvas
    let mut char_seg = div()
        .p(px(3.0))
        .rounded(px(999.0))
        .bg(pal.glass)
        .border_1()
        .border_color(pal.glass_rim)
        .flex()
        .items_center()
        .gap(px(2.0));
    for c in WaveCharacter::ALL {
        let sel = wf.character == c;
        char_seg = char_seg.child(
            div()
                .id(("wf_char", c as usize))
                .px(px(11.0))
                .py(px(5.0))
                .rounded(px(999.0))
                .bg(if sel { pal.glass_elevated } else { transp })
                .text_xs()
                .font_weight(if sel { FontWeight::SEMIBOLD } else { FontWeight::MEDIUM })
                .text_color(if sel { pal.text_primary } else { pal.text_secondary })
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.wave_filter.character = c;
                    this.save_wave_filter();
                    cx.notify();
                }))
                .child(c.label_ru()),
        );
    }

    let mut mood_seg = div()
        .p(px(3.0))
        .rounded(px(999.0))
        .bg(pal.glass)
        .border_1()
        .border_color(pal.glass_rim)
        .flex()
        .items_center()
        .gap(px(2.0));
    for m in WaveMood::ALL {
        let sel = wf.mood == m;
        mood_seg = mood_seg.child(
            div()
                .id(("wf_mood", m as usize))
                .px(px(11.0))
                .py(px(5.0))
                .rounded(px(999.0))
                .bg(if sel { pal.glass_elevated } else { transp })
                .text_xs()
                .font_weight(if sel { FontWeight::SEMIBOLD } else { FontWeight::MEDIUM })
                .text_color(if sel { pal.text_primary } else { pal.text_secondary })
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.wave_filter.mood = m;
                    this.save_wave_filter();
                    cx.notify();
                }))
                .child(m.label_ru()),
        );
    }

    let mut lang_seg = div()
        .p(px(3.0))
        .rounded(px(999.0))
        .bg(pal.glass)
        .border_1()
        .border_color(pal.glass_rim)
        .flex()
        .items_center()
        .gap(px(2.0));
    for l in WaveLanguage::ALL {
        let sel = wf.language == l;
        lang_seg = lang_seg.child(
            div()
                .id(("wf_lang", l as usize))
                .px(px(10.0))
                .py(px(5.0))
                .rounded(px(999.0))
                .bg(if sel { pal.glass_elevated } else { transp })
                .text_xs()
                .font_weight(if sel { FontWeight::SEMIBOLD } else { FontWeight::MEDIUM })
                .text_color(if sel { pal.text_primary } else { pal.text_secondary })
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.wave_filter.language = l;
                    this.save_wave_filter();
                    cx.notify();
                }))
                .child(match l {
                    WaveLanguage::All => "Все",
                    WaveLanguage::Russian => "RU",
                    WaveLanguage::English => "EN",
                }),
        );
    }

    // Vibe recipe presets
    let recipes = [
        ("Ночная трасса", WaveCharacter::Discovery, WaveMood::Calm),
        ("Фокус", WaveCharacter::Balanced, WaveMood::Calm),
        ("Бодрый драйв", WaveCharacter::Balanced, WaveMood::Energetic),
        ("Любимый вайб", WaveCharacter::Favorite, WaveMood::Happy),
    ];
    let mut recipe_row = div().flex().flex_wrap().justify_center().gap(px(8.0));
    for (idx, (label, ch, md)) in recipes.into_iter().enumerate() {
        let sel = wf.character == ch && wf.mood == md;
        recipe_row = recipe_row.child(
            div()
                .id(("wf_recipe", idx))
                .px(px(13.0))
                .py(px(6.0))
                .rounded(px(999.0))
                .bg(if sel { pal.accent_soft } else { pal.card })
                .border_1()
                .border_color(if sel { pal.accent } else { pal.glass_rim })
                .text_xs()
                .font_weight(FontWeight::MEDIUM)
                .text_color(if sel { pal.text_primary } else { pal.text_secondary })
                .cursor_pointer()
                .hover(|s| s.bg(pal.card_hover).text_color(pal.text_primary))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.wave_filter.character = ch;
                    this.wave_filter.mood = md;
                    this.save_wave_filter();
                    cx.notify();
                }))
                .child(label),
        );
    }

    let hero = div()
        .w_full()
        .relative()
        .py(px(18.0))
        .flex()
        .flex_col()
        .items_center()
        .gap(px(14.0))
        .child(
            div()
                .absolute()
                .top(px(0.0))
                .right(px(0.0))
                .child(
                    crate::views::icon_btn(
                        "home_refresh",
                        "icons/refresh.svg",
                        32.0,
                        15.0,
                        pal.text_secondary,
                        pal.glass,
                        pal.glass_elevated,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.hub.load_home();
                        cx.notify();
                    })),
                ),
        )
        .child(
            div()
                .text_3xl()
                .font_weight(FontWeight::BOLD)
                .text_color(pal.text_primary)
                .child(loc("My Wave", "Моя волна")),
        )
        .child(
            div()
                .text_sm()
                .text_color(pal.text_secondary)
                .child(loc(
                    "Endless stream tuned to your likes and playlists",
                    "Бесконечный поток из твоих лайков и плейлистов",
                )),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(12.0))
                .child(
                    div()
                        .id("home_wave_play")
                        .w(px(56.0))
                        .h(px(56.0))
                        .rounded(px(28.0))
                        .bg(active_play_bg)
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .on_click(cx.listener(|this, _, _, cx| {
                            if this.audio.snapshot().personal_wave {
                                this.audio.toggle_play_pause();
                            } else {
                                this.audio.start_personal_wave(None);
                            }
                            cx.notify();
                        }))
                        .child(
                            icon_svg(if wave_playing { "icons/pause.svg" } else { "icons/play.svg" })
                                .size(px(22.0))
                                .text_color(active_play_fg),
                        ),
                )
                .child(
                    div()
                        .id("home_wave_seed")
                        .h(px(38.0))
                        .px(px(16.0))
                        .rounded(px(999.0))
                        .bg(pal.glass)
                        .border_1()
                        .border_color(pal.glass_rim)
                        .flex()
                        .items_center()
                        .gap(px(7.0))
                        .cursor_pointer()
                        .hover(|s| s.bg(pal.glass_elevated))
                        .on_click(cx.listener(|this, _, _, cx| {
                            let seed = this.audio.current_track().map(|t| t.id);
                            this.audio.start_personal_wave(seed);
                            cx.notify();
                        }))
                        .child(icon_svg("icons/sparkle.svg").size(px(14.0)).text_color(pal.accent))
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(pal.text_primary)
                                .child(loc("From track", "От трека")),
                        ),
                ),
        )
        .child(
            div()
                .flex()
                .flex_wrap()
                .justify_center()
                .gap(px(10.0))
                .child(char_seg)
                .child(mood_seg)
                .child(lang_seg),
        )
        .child(recipe_row);

    body = body.child(hero);

    // Quick 2-row recent / liked tracks strip
    // Quick 2-row recent / liked borderless tiles (history first, else likes — 1:1 with egui Home)
    let quick_tracks: Vec<Track> = if !app.hub.history.is_empty() {
        app.hub.history.iter().take(6).cloned().collect()
    } else if !app.hub.likes.is_empty() {
        app.hub.likes.iter().take(6).cloned().collect()
    } else {
        app.hub
            .home_shelves
            .iter()
            .flat_map(|s| s.tracks.iter())
            .take(6)
            .cloned()
            .collect()
    };
    if !quick_tracks.is_empty() {
        let tile_bg = if pal.is_light {
            rgba_u8(16, 20, 30, 12)
        } else {
            rgba_u8(255, 255, 255, 12)
        };
        let tile_hover = if pal.is_light {
            rgba_u8(16, 20, 30, 26)
        } else {
            rgba_u8(255, 255, 255, 26)
        };
        let mut grid = div().w_full().flex().flex_col().gap(px(12.0));
        for row_idx in 0..2 {
            let start = row_idx * 3;
            if start >= quick_tracks.len() {
                break;
            }
            let end = (start + 3).min(quick_tracks.len());
            let mut row = div().w_full().flex().gap(px(14.0));
            for idx in start..end {
                let trk = &quick_tracks[idx];
                let art = app
                    .images
                    .get_or_load(trk.small_artwork_url().as_deref().unwrap_or(""));
                let q_play = quick_tracks.clone();
                let active = snap.current_track.as_ref().is_some_and(|c| c.id == trk.id);
                row = row.child(
                    div()
                        .id(("quick_trk", idx))
                        .flex_1()
                        .min_w_0()
                        .h(px(64.0))
                        .px(px(8.0))
                        .rounded(px(12.0))
                        .bg(if active { pal.accent_soft } else { tile_bg })
                        .cursor_pointer()
                        .hover(move |s| s.bg(tile_hover))
                        .flex()
                        .items_center()
                        .gap(px(10.0))
                        .overflow_hidden()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.audio.play_queue(q_play.clone(), idx);
                            cx.notify();
                        }))
                        .child(artwork_box(art, 48.0, 8.0, pal))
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
                                        .child(trk.title.clone()),
                                )
                                .child(
                                    div()
                                        .w_full()
                                        .text_xs()
                                        .text_color(pal.text_secondary)
                                        .whitespace_nowrap()
                                        .overflow_hidden()
                                        .truncate()
                                        .child(trk.user.display_name().to_string()),
                                ),
                        ),
                );
            }
            for _ in (end - start)..3 {
                row = row.child(div().flex_1());
            }
            grid = grid.child(row);
        }
        body = body.child(grid);
    }

    if let Some(ref err) = app.hub.home_error {
        body = body.child(div().text_xs().text_color(pal.err_red).child(err.clone()));
    }
    if app.hub.loading_home && app.hub.home_shelves.is_empty() {
        body = body.child(
            div()
                .text_sm()
                .text_color(pal.text_secondary)
                .child(loc("Loading mixes and picks…", "Загрузка миксов и подборок…")),
        );
    }

    // Helper for borderless horizontal shelf rows (1:1 with egui `draw_borderless_*_row`)
    let mut shown_mix_keys: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut seen_home_tracks: std::collections::HashSet<u64> = std::collections::HashSet::new();

    // 1. Dedicated «Миксы SoundCloud» shelf right below quick tiles
    {
        let mut mixes = Vec::new();
        for shelf in &app.hub.home_shelves {
            let sname = shelf.title.to_lowercase();
            let is_mix_shelf = sname.contains("mix") || sname.contains("микс") || sname.contains("made for");
            for pl in &shelf.playlists {
                let name = pl.title.to_lowercase();
                let is_sys = pl.kind.as_deref() == Some("system-playlist")
                    || pl.urn.as_deref().is_some_and(|u| u.contains("system-playlists"));
                if is_mix_shelf || is_sys || name.contains("mix") || name.contains("микс") {
                    let key = pl.urn.clone().unwrap_or_else(|| pl.id.to_string());
                    if shown_mix_keys.insert(key) {
                        mixes.push(pl.clone());
                    }
                }
            }
        }
        if !mixes.is_empty() {
            let mut row = div()
                .id("home_mixes_row")
                .w_full()
                .overflow_x_scroll()
                .flex()
                .gap(px(18.0))
                .pb(px(6.0));
            for (p_idx, pl) in mixes.into_iter().take(16).enumerate() {
                let art = app.images.get_or_load(pl.best_artwork_url().as_deref().unwrap_or(""));
                let pl_open = pl.clone();
                let clean = crate::views::clean_playlist_title(&pl.title).to_string();
                let owner = pl.user.display_name().to_string();
                let cnt = pl.track_count.max(pl.tracks.len() as u64);
                let sub = if cnt > 0 { format!("{owner} · {cnt} тр.") } else { owner };
                row = row.child(
                    div()
                        .id(("mix_tile", p_idx))
                        .w(px(156.0))
                        .flex_shrink_0()
                        .cursor_pointer()
                        .flex()
                        .flex_col()
                        .gap(px(7.0))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.hub.open_playlist_ref(&pl_open);
                            cx.notify();
                        }))
                        .child(artwork_box(art, 156.0, 14.0, pal))
                        .child(div().w_full().text_xs().font_weight(FontWeight::SEMIBOLD).text_color(pal.text_primary).whitespace_nowrap().overflow_hidden().truncate().child(clean))
                        .child(div().w_full().text_xs().text_color(pal.text_secondary).whitespace_nowrap().overflow_hidden().truncate().child(sub)),
                );
            }
            body = body.child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(px(12.0))
                    .child(div().text_lg().font_weight(FontWeight::BOLD).text_color(pal.text_primary).child(loc("SoundCloud mixes", "Миксы SoundCloud")))
                    .child(row),
            );
        }
    }

    // 2. Remaining SoundCloud shelves (horizontal scroll, borderless 156x156 tiles, deduplicated)
    let shelves = app.hub.home_shelves.clone();
    for (s_idx, shelf) in shelves.into_iter().enumerate() {
        let unique_pls: Vec<_> = shelf
            .playlists
            .iter()
            .filter(|p| !shown_mix_keys.contains(&p.urn.clone().unwrap_or_else(|| p.id.to_string())))
            .take(16)
            .cloned()
            .collect();
        let unique_tracks: Vec<Track> = shelf
            .tracks
            .iter()
            .filter(|t| seen_home_tracks.insert(t.id))
            .take(16)
            .cloned()
            .collect();
        if unique_pls.is_empty() && unique_tracks.is_empty() {
            continue;
        }
        let mut sec = div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(
                div()
                    .text_lg()
                    .font_weight(FontWeight::BOLD)
                    .text_color(pal.text_primary)
                    .child(shelf.title.clone()),
            );
        if !unique_pls.is_empty() {
            let mut row = div()
                .id(("home_pl_h", s_idx))
                .w_full()
                .overflow_x_scroll()
                .flex()
                .gap(px(18.0))
                .pb(px(6.0));
            for (p_idx, pl) in unique_pls.into_iter().enumerate() {
                let art = app.images.get_or_load(pl.best_artwork_url().as_deref().unwrap_or(""));
                let pl_open = pl.clone();
                let clean = crate::views::clean_playlist_title(&pl.title).to_string();
                let owner = pl.user.display_name().to_string();
                let cnt = pl.track_count.max(pl.tracks.len() as u64);
                let sub = if cnt > 0 { format!("{owner} · {cnt} тр.") } else { owner };
                row = row.child(
                    div()
                        .id(("home_pl", s_idx * 100 + p_idx))
                        .w(px(156.0))
                        .flex_shrink_0()
                        .cursor_pointer()
                        .flex()
                        .flex_col()
                        .gap(px(7.0))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.hub.open_playlist_ref(&pl_open);
                            cx.notify();
                        }))
                        .child(artwork_box(art, 156.0, 14.0, pal))
                        .child(div().w_full().text_xs().font_weight(FontWeight::SEMIBOLD).text_color(pal.text_primary).whitespace_nowrap().overflow_hidden().truncate().child(clean))
                        .child(div().w_full().text_xs().text_color(pal.text_secondary).whitespace_nowrap().overflow_hidden().truncate().child(sub)),
                );
            }
            sec = sec.child(row);
        }
        if !unique_tracks.is_empty() {
            let mut row = div()
                .id(("home_trk_h", s_idx))
                .w_full()
                .overflow_x_scroll()
                .flex()
                .gap(px(18.0))
                .pb(px(6.0));
            let queue = unique_tracks.clone();
            for (t_idx, trk) in unique_tracks.iter().enumerate() {
                let art = app.images.get_or_load(trk.small_artwork_url().as_deref().unwrap_or(""));
                let q_play = queue.clone();
                row = row.child(
                    div()
                        .id(("home_trk", s_idx * 100 + t_idx))
                        .w(px(156.0))
                        .flex_shrink_0()
                        .cursor_pointer()
                        .flex()
                        .flex_col()
                        .gap(px(7.0))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.audio.play_queue(q_play.clone(), t_idx);
                            cx.notify();
                        }))
                        .child(artwork_box(art, 156.0, 14.0, pal))
                        .child(div().w_full().text_xs().font_weight(FontWeight::SEMIBOLD).text_color(pal.text_primary).whitespace_nowrap().overflow_hidden().truncate().child(trk.title.clone()))
                        .child(div().w_full().text_xs().text_color(pal.text_secondary).whitespace_nowrap().overflow_hidden().truncate().child(trk.user.display_name().to_string())),
                );
            }
            sec = sec.child(row);
        }
        body = body.child(sec);
    }

    body.into_any_element()
}

fn render_feed(
    app: &mut RustsoundGpuiApp,
    snap: &PlaybackSnapshot,
    pal: &GpuiPalette,
    cx: &mut Context<RustsoundGpuiApp>,
) -> AnyElement {
    use crate::assets::icon_svg;
    use crate::theme::rgba_u8;
    use gpui::FontWeight;

    let hide_rep = app.hub.feed_hide_reposts;
    let only_rep = app.feed_only_reposts;
    let dur_f = app.hub.feed_dur_filter;
    let transp = rgba_u8(0, 0, 0, 0);

    let mut seen_feed_ids: std::collections::HashSet<u64> = std::collections::HashSet::new();
    let items: Vec<_> = app
        .hub
        .stream_items
        .iter()
        .filter(|i| !(hide_rep && i.is_repost) && !(only_rep && !i.is_repost))
        .filter(|i| {
            let secs = i.track.duration_ms() / 1000;
            match dur_f {
                FeedDurationFilter::All => true,
                FeedDurationFilter::TracksUnder10m => secs < 600,
                FeedDurationFilter::MixesOver15m => secs >= 900,
            }
        })
        .filter(|i| seen_feed_ids.insert(i.track.id))
        .cloned()
        .collect();
    let queue_tracks: Vec<Track> = items.iter().map(|i| i.track.clone()).collect();

    let rep_cur = if hide_rep { 1usize } else if only_rep { 2 } else { 0 };
    let mut rep_seg = div()
        .p(px(3.0))
        .rounded(px(999.0))
        .bg(pal.glass)
        .border_1()
        .border_color(pal.glass_rim)
        .flex()
        .items_center()
        .gap(px(2.0));
    for (idx, lbl) in [(0usize, "Все"), (1, "Без репостов"), (2, "Только репосты")] {
        let sel = rep_cur == idx;
        rep_seg = rep_seg.child(
            div()
                .id(("feed_rep", idx))
                .px(px(12.0))
                .py(px(5.0))
                .rounded(px(999.0))
                .bg(if sel { pal.glass_elevated } else { transp })
                .text_xs()
                .font_weight(if sel { FontWeight::SEMIBOLD } else { FontWeight::MEDIUM })
                .text_color(if sel { pal.text_primary } else { pal.text_secondary })
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.hub.feed_hide_reposts = idx == 1;
                    this.feed_only_reposts = idx == 2;
                    cx.notify();
                }))
                .child(lbl),
        );
    }

    let mut dur_seg = div()
        .p(px(3.0))
        .rounded(px(999.0))
        .bg(pal.glass)
        .border_1()
        .border_color(pal.glass_rim)
        .flex()
        .items_center()
        .gap(px(2.0));
    for (df, lbl) in [
        (FeedDurationFilter::All, "Любая длина"),
        (FeedDurationFilter::TracksUnder10m, "< 10 мин"),
        (FeedDurationFilter::MixesOver15m, "Миксы 15м+"),
    ] {
        let sel = dur_f == df;
        dur_seg = dur_seg.child(
            div()
                .id(("feed_dur", df as usize))
                .px(px(12.0))
                .py(px(5.0))
                .rounded(px(999.0))
                .bg(if sel { pal.glass_elevated } else { transp })
                .text_xs()
                .font_weight(if sel { FontWeight::SEMIBOLD } else { FontWeight::MEDIUM })
                .text_color(if sel { pal.text_primary } else { pal.text_secondary })
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.hub.feed_dur_filter = df;
                    cx.notify();
                }))
                .child(lbl),
        );
    }

    let feed_scroll_h = app.smooth_scroll.handle("feed_cards_scroll");
    let cur_id = snap.current_track.as_ref().map(|t| t.id);
    let is_active = snap.state.is_active();
    let play_fg = if pal.is_light { rgba_u8(255, 255, 255, 255) } else { rgba_u8(12, 14, 20, 255) };
    let prog_cur = if snap.duration_secs > 0.1 { (snap.position_secs / snap.duration_secs).clamp(0.0, 1.0) as f32 } else { 0.0 };

    let mut feed_list = div()
        .id("feed_cards_scroll")
        .track_scroll(&feed_scroll_h)
        .on_scroll(cx.listener(|this, ev: &gpui::ScrollEvent, _, cx| {
            let dy = f32::from(ev.delta.pixel_delta(px(56.0)).y);
            this.smooth_scroll.push_wheel_y("feed_cards_scroll", dy, None);
            cx.notify();
        }))
        .flex_1()
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .gap(px(18.0))
        .pb(px(24.0));

    // Rich `draw_sc_stream_track` cards matching old egui Feed 1:1
    for (idx, item) in items.iter().take(60).enumerate() {
        let tr = &item.track;
        let this_playing = cur_id == Some(tr.id);
        let liked = app.hub.liked_ids.contains(&tr.id);
        let art = app.images.get_or_load(tr.small_artwork_url().as_deref().unwrap_or(""));
        let peaks = app.hub.waveforms.get(&tr.id).cloned();
        let q_play = queue_tracks.clone();
        let q_play_btn = queue_tracks.clone();
        let q_next = queue_tracks.clone();
        let tr_like = tr.clone();
        let tr_pl = tr.clone();
        let tr_hero = tr.clone();
        let artist_id = tr.user.id;
        let actor_lbl = if item.is_repost {
            format!("{} сделал репост", item.actor_name)
        } else {
            format!("{} выложил трек", item.actor_name)
        };

        let mut wave_bars = div().w_full().h(px(34.0)).flex().items_end().gap(px(2.0));
        let segs = 44usize;
        for b in 0..segs {
            let frac = (b as f32 + 0.5) / segs as f32;
            let amp = peaks
                .as_ref()
                .and_then(|p| p.get((b * p.len()) / segs).copied())
                .unwrap_or_else(|| {
                    // Deterministic natural contour if waveform not cached yet
                    let ph = (tr.id as f32 * 0.37 + b as f32 * 0.65).sin().abs();
                    0.32 + ph * 0.56
                })
                .clamp(0.18, 1.0);
            let h_px = (amp * 32.0).max(5.0);
            let col = if this_playing && frac <= prog_cur {
                pal.accent
            } else if this_playing {
                pal.text_secondary
            } else {
                pal.surface_hover
            };
            let seek_frac = b as f32 / segs as f32;
            let q_seek = queue_tracks.clone();
            wave_bars = wave_bars.child(
                div()
                    .id(("fw", idx * 64 + b))
                    .flex_1()
                    .h(px(h_px))
                    .rounded(px(1.5))
                    .bg(col)
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if this.audio.current_track().is_some_and(|c| c.id == q_seek[idx].id) {
                            this.audio.seek_fraction(seek_frac);
                        } else {
                            this.audio.play_queue(q_seek.clone(), idx);
                        }
                        cx.notify();
                    })),
            );
        }

        feed_list = feed_list.child(
            div()
                .flex()
                .flex_col()
                .gap(px(6.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .child(icon_svg(if item.is_repost { "icons/repeat.svg" } else { "icons/feed.svg" }).size(px(12.0)).text_color(pal.text_secondary))
                        .child(div().text_xs().text_color(pal.text_secondary).child(actor_lbl)),
                )
                .child(
                    section_card(pal)
                        .p(px(14.0))
                        .flex_row()
                        .items_center()
                        .gap(px(16.0))
                        .child(
                            div()
                                .id(("feed_art", idx))
                                .cursor_pointer()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    let qp = q_play.clone();
                                    if this_playing {
                                        this.audio.toggle_play_pause();
                                    } else {
                                        this.audio.play_queue(qp, idx);
                                    }
                                    cx.notify();
                                }))
                                .child(artwork_box(art, 112.0, 14.0, pal)),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(10.0))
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
                                                    crate::views::icon_btn(
                                                        ("feed_play", idx),
                                                        if this_playing && is_active { "icons/pause.svg" } else { "icons/play.svg" },
                                                        36.0,
                                                        15.0,
                                                        play_fg,
                                                        pal.text_primary,
                                                        pal.text_primary,
                                                    )
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        let qp = q_play_btn.clone();
                                                        if this_playing {
                                                            this.audio.toggle_play_pause();
                                                        } else {
                                                            this.audio.play_queue(qp, idx);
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
                                                                .id(("feed_title", idx))
                                                                .w_full()
                                                                .text_sm()
                                                                .font_weight(FontWeight::BOLD)
                                                                .text_color(pal.text_primary)
                                                                .whitespace_nowrap()
                                                                .overflow_hidden()
                                                                .truncate()
                                                                .cursor_pointer()
                                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                                    this.hub.open_track_hero(tr_hero.clone());
                                                                    cx.notify();
                                                                }))
                                                                .child(tr.title.clone()),
                                                        )
                                                        .child(
                                                            div()
                                                                .id(("feed_art_name", idx))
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
                                                ),
                                        )
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap(px(4.0))
                                                .child(
                                                    crate::views::icon_btn(
                                                        ("feed_lk", idx),
                                                        if liked { "icons/heart_filled.svg" } else { "icons/heart.svg" },
                                                        28.0,
                                                        15.0,
                                                        if liked { pal.heart_red } else { pal.text_secondary },
                                                        transp,
                                                        pal.surface_hover,
                                                    )
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        this.hub.toggle_like(&tr_like);
                                                        cx.notify();
                                                    })),
                                                )
                                                .child(
                                                    crate::views::icon_btn(
                                                        ("feed_q", idx),
                                                        "icons/queue.svg",
                                                        28.0,
                                                        14.0,
                                                        pal.text_secondary,
                                                        transp,
                                                        pal.surface_hover,
                                                    )
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        this.audio.enqueue_next(q_next[idx].clone());
                                                        this.hub.push_toast(loc("Queued next", "Будет играть следующим"));
                                                        cx.notify();
                                                    })),
                                                )
                                                .child(
                                                    crate::views::icon_btn(
                                                        ("feed_pl", idx),
                                                        "icons/plus.svg",
                                                        28.0,
                                                        14.0,
                                                        pal.text_secondary,
                                                        transp,
                                                        pal.surface_hover,
                                                    )
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        this.hub.add_to_playlist_track = Some(tr_pl.clone());
                                                        cx.notify();
                                                    })),
                                                )
                                                .child(
                                                    div()
                                                        .ml(px(4.0))
                                                        .text_xs()
                                                        .text_color(pal.text_secondary)
                                                        .child(format_time_ms(tr.duration_ms())),
                                                ),
                                        ),
                                )
                                .child(wave_bars),
                        ),
                ),
        );
    }

    if app.hub.stream_next_href.is_some() {
        feed_list = feed_list.child(
            div()
                .flex()
                .justify_center()
                .pt(px(6.0))
                .child(
                    action_pill("feed_more", loc("Load more", "Загрузить ещё"), pal.glass, pal.text_primary, pal)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.hub.load_stream();
                            cx.notify();
                        })),
                ),
        );
    }

    div()
        .size_full()
        .px(px(28.0))
        .pt(px(74.0))
        .pb(px(10.0))
        .flex()
        .flex_col()
        .gap(px(14.0))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(12.0))
                .child(
                    div()
                        .flex()
                        .items_baseline()
                        .gap(px(12.0))
                        .child(div().text_2xl().font_weight(FontWeight::BOLD).text_color(pal.text_primary).child(tr("nav.feed")))
                        .child(div().text_xs().text_color(pal.text_secondary).child(loc("Fresh drops & reposts, ad-free", "Новые треки и репосты без рекламы"))),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(rep_seg)
                        .child(dur_seg)
                        .child(
                            crate::views::icon_btn(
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

fn render_search(
    app: &mut RustsoundGpuiApp,
    snap: &PlaybackSnapshot,
    pal: &GpuiPalette,
    cx: &mut Context<RustsoundGpuiApp>,
) -> AnyElement {
    use gpui::FontWeight;

    let tracks = Arc::new(app.hub.search_results.tracks.clone());
    let users = app.hub.search_results.artists.clone();
    let playlists = app.hub.search_results.playlists.clone();
    let recent = app.hub.recent_searches.clone();

    let mut root = div()
        .size_full()
        .px(px(28.0))
        .pt(px(18.0))
        .pb(px(10.0))
        .flex()
        .flex_col()
        .gap(px(14.0))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(div().text_2xl().font_weight(FontWeight::BOLD).text_color(pal.text_primary).child(tr("nav.search")))
                .child(
                    div()
                        .text_xs()
                        .text_color(pal.text_secondary)
                        .child(if app.hub.loading_search {
                            loc("Searching…", "Поиск…").to_string()
                        } else {
                            format!("{} треков · {} артистов · {} плейлистов", tracks.len(), users.len(), playlists.len())
                        }),
                ),
        );

    if !recent.is_empty() && tracks.is_empty() {
        let mut rrow = div().flex().flex_wrap().gap(px(8.0));
        for (i, q) in recent.into_iter().enumerate() {
            let q_click = q.clone();
            rrow = rrow.child(
                action_pill(("recent_q", i), q, pal.glass, pal.text_primary, pal)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.hub.search_query = q_click.clone();
                        this.hub.submit_search();
                        cx.notify();
                    })),
            );
        }
        root = root.child(rrow);
    }

    if !users.is_empty() {
        let mut arow = div().flex().flex_wrap().gap(px(10.0));
        for (i, u) in users.iter().take(6).enumerate() {
            let uid = u.id;
            let av = app.images.get_or_load(u.avatar_url.as_deref().unwrap_or(""));
            arow = arow.child(
                div()
                    .id(("sr_artist", i))
                    .px(px(10.0))
                    .py(px(7.0))
                    .rounded(px(999.0))
                    .bg(pal.glass)
                    .border_1()
                    .border_color(pal.glass_rim)
                    .cursor_pointer()
                    .hover(|s| s.bg(pal.glass_elevated))
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.hub.open_artist(uid);
                        cx.notify();
                    }))
                    .child(artwork_box(av, 26.0, 13.0, pal))
                    .child(div().text_xs().font_weight(FontWeight::MEDIUM).text_color(pal.text_primary).child(u.display_name().to_string())),
            );
        }
        root = root.child(arow);
    }

    if !playlists.is_empty() {
        let mut prow = div().flex().flex_wrap().gap(px(10.0));
        for (i, pl) in playlists.iter().take(6).enumerate() {
            let pl_c = pl.clone();
            let art = app.images.get_or_load(pl.best_artwork_url().as_deref().unwrap_or(""));
            prow = prow.child(
                div()
                    .id(("sr_pl", i))
                    .px(px(10.0))
                    .py(px(7.0))
                    .rounded(px(14.0))
                    .bg(pal.glass)
                    .border_1()
                    .border_color(pal.glass_rim)
                    .cursor_pointer()
                    .hover(|s| s.bg(pal.glass_elevated))
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.hub.open_playlist_ref(&pl_c);
                        cx.notify();
                    }))
                    .child(artwork_box(art, 28.0, 7.0, pal))
                    .child(div().text_xs().font_weight(FontWeight::MEDIUM).text_color(pal.text_primary).child(pl.title.clone())),
            );
        }
        root = root.child(prow);
    }

    let list_el = render_virtualized_track_list(app, "search_vlist", tracks, None, false, snap, *pal, cx);
    root = root.child(div().flex_1().overflow_hidden().child(list_el));
    root.into_any_element()
}

fn render_library(
    app: &mut RustsoundGpuiApp,
    snap: &PlaybackSnapshot,
    pal: &GpuiPalette,
    cx: &mut Context<RustsoundGpuiApp>,
) -> AnyElement {
    use crate::theme::rgba_u8;
    use gpui::FontWeight;

    let transp = rgba_u8(0, 0, 0, 0);
    let tab = app.hub.library_tab;
    let mut tabs_seg = div()
        .p(px(3.0))
        .rounded(px(999.0))
        .bg(pal.glass)
        .border_1()
        .border_color(pal.glass_rim)
        .flex()
        .items_center()
        .gap(px(2.0));
    for t in [
        LibraryTab::Likes,
        LibraryTab::Playlists,
        LibraryTab::History,
        LibraryTab::Offline,
        LibraryTab::Local,
    ] {
        let active = tab == t;
        tabs_seg = tabs_seg.child(
            div()
                .id(("lib_tab", t as usize))
                .px(px(14.0))
                .py(px(6.0))
                .rounded(px(999.0))
                .bg(if active { pal.glass_elevated } else { transp })
                .text_xs()
                .font_weight(if active { FontWeight::SEMIBOLD } else { FontWeight::MEDIUM })
                .text_color(if active { pal.text_primary } else { pal.text_secondary })
                .cursor_pointer()
                .hover(move |s| if !active { s.bg(pal.surface).text_color(pal.text_primary) } else { s })
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.hub.library_tab = t;
                    cx.notify();
                }))
                .child(t.title()),
        );
    }

    let mut root = div()
        .size_full()
        .px(px(28.0))
        .pt(px(18.0))
        .pb(px(10.0))
        .flex()
        .flex_col()
        .gap(px(14.0))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(12.0))
                .child(div().text_2xl().font_weight(FontWeight::BOLD).text_color(pal.text_primary).child(tr("nav.library")))
                .child(tabs_seg),
        );

    match tab {
        LibraryTab::Likes => {
            let filter_focused = app.active_field == ActiveTextField::LikesFilter;
            let likes_arc = app.hub.filtered_likes_arc();
            let cur_sort = app.hub.likes_sort;
            let mut sort_seg = div()
                .p(px(3.0))
                .rounded(px(999.0))
                .bg(pal.glass)
                .border_1()
                .border_color(pal.glass_rim)
                .flex()
                .items_center()
                .gap(px(2.0));
            for (s, lbl) in [
                (TrackSortMode::Newest, "Новые"),
                (TrackSortMode::Oldest, "Старые"),
                (TrackSortMode::Title, "А-Я"),
                (TrackSortMode::Duration, "Длительность"),
            ] {
                let sel = cur_sort == s;
                sort_seg = sort_seg.child(
                    div()
                        .id(("lk_sort", s as usize))
                        .px(px(12.0))
                        .py(px(5.0))
                        .rounded(px(999.0))
                        .bg(if sel { pal.glass_elevated } else { transp })
                        .text_xs()
                        .font_weight(if sel { FontWeight::SEMIBOLD } else { FontWeight::MEDIUM })
                        .text_color(if sel { pal.text_primary } else { pal.text_secondary })
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.hub.likes_sort = s;
                            cx.notify();
                        }))
                        .child(lbl),
                );
            }
            let likes_count = likes_arc.len();
            let cards_mode = app.lib_cards_view;
            let view_seg = div()
                .p(px(3.0))
                .rounded(px(999.0))
                .bg(pal.glass)
                .border_1()
                .border_color(pal.glass_rim)
                .flex()
                .items_center()
                .gap(px(2.0))
                .child(
                    div()
                        .id("lib_view_cards")
                        .px(px(11.0))
                        .py(px(5.0))
                        .rounded(px(999.0))
                        .bg(if cards_mode { pal.glass_elevated } else { transp })
                        .text_xs()
                        .font_weight(if cards_mode { FontWeight::SEMIBOLD } else { FontWeight::MEDIUM })
                        .text_color(if cards_mode { pal.text_primary } else { pal.text_secondary })
                        .cursor_pointer()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.set_lib_cards_view(true);
                            cx.notify();
                        }))
                        .child("Карточки"),
                )
                .child(
                    div()
                        .id("lib_view_list")
                        .px(px(11.0))
                        .py(px(5.0))
                        .rounded(px(999.0))
                        .bg(if !cards_mode { pal.glass_elevated } else { transp })
                        .text_xs()
                        .font_weight(if !cards_mode { FontWeight::SEMIBOLD } else { FontWeight::MEDIUM })
                        .text_color(if !cards_mode { pal.text_primary } else { pal.text_secondary })
                        .cursor_pointer()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.set_lib_cards_view(false);
                            cx.notify();
                        }))
                        .child("Список"),
                );

            let sort_row = div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(12.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(10.0))
                        .child(
                            text_box_display(
                                "likes_filter_input",
                                &app.hub.likes_filter_query,
                                loc("Filter likes…", "Фильтр лайков…"),
                                filter_focused,
                                false,
                                pal,
                            )
                            .w(px(230.0))
                            .rounded(px(999.0))
                            .bg(pal.glass)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.active_field = ActiveTextField::LikesFilter;
                                cx.notify();
                            })),
                        )
                        .child(sort_seg),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(10.0))
                        .child(view_seg)
                        .child(div().text_xs().text_color(pal.text_secondary).child(format!("{likes_count} тр."))),
                );

            let body_el: AnyElement = if cards_mode {
                let grid_h = app.smooth_scroll.handle("likes_grid_scroll");
                let cur_id = snap.current_track.as_ref().map(|t| t.id);
                let mut cards_wrap = div()
                    .w_full()
                    .flex()
                    .flex_wrap()
                    .gap(px(18.0))
                    .pb(px(16.0));
                for (idx, tr) in likes_arc.iter().enumerate() {
                    let art = app.images.get_or_load(tr.small_artwork_url().as_deref().unwrap_or(""));
                    let q_play = Arc::clone(&likes_arc);
                    let tr_like = tr.clone();
                    let active = cur_id == Some(tr.id);
                    // Pure borderless `draw_borderless_track_tile` 1:1 with egui (156px cover, ZERO white card cage!)
                    cards_wrap = cards_wrap.child(
                        div()
                            .id(("lk_card", idx))
                            .w(px(156.0))
                            .flex_shrink_0()
                            .cursor_pointer()
                            .flex()
                            .flex_col()
                            .gap(px(7.0))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.audio.play_queue((*q_play).clone(), idx);
                                cx.notify();
                            }))
                            .child(artwork_box(art, 156.0, 14.0, pal))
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
                                            .child(div().w_full().text_xs().font_weight(FontWeight::SEMIBOLD).text_color(if active { pal.accent } else { pal.text_primary }).whitespace_nowrap().overflow_hidden().truncate().child(tr.title.clone()))
                                            .child(div().w_full().text_xs().text_color(pal.text_secondary).whitespace_nowrap().overflow_hidden().truncate().child(tr.user.display_name().to_string())),
                                    )
                                    .child(
                                        crate::views::icon_btn(
                                            ("lk_card_heart", idx),
                                            "icons/heart_filled.svg",
                                            22.0,
                                            13.0,
                                            pal.heart_red,
                                            transp,
                                            pal.surface_hover,
                                        )
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.hub.toggle_like(&tr_like);
                                            cx.notify();
                                        })),
                                    ),
                            ),
                    );
                }
                let mut container = div()
                    .id("likes_grid_scroll")
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(&grid_h)
                    .on_scroll(cx.listener(|this, ev: &gpui::ScrollEvent, _, cx| {
                        let dy = f32::from(ev.delta.pixel_delta(px(56.0)).y);
                        this.smooth_scroll.push_wheel_y("likes_grid_scroll", dy, None);
                        cx.notify();
                    }))
                    .flex()
                    .flex_col()
                    .gap(px(14.0))
                    .pb(px(96.0))
                    .child(cards_wrap);
                if app.hub.likes_next_href.is_some() {
                    container = container.child(
                        div().flex().justify_center().pb(px(18.0)).child(
                            action_pill("likes_more", loc("Load more likes", "Загрузить ещё лайки"), pal.glass, pal.text_primary, pal)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.hub.load_likes();
                                    cx.notify();
                                })),
                        ),
                    );
                }
                container.into_any_element()
            } else {
                render_virtualized_track_list(app, "likes_vlist", likes_arc, None, false, snap, *pal, cx)
            };
            root = root.child(sort_row).child(div().flex_1().overflow_hidden().child(body_el));
        }
        LibraryTab::Playlists => {
            let focused = app.active_field == ActiveTextField::NewPlaylistTitle;
            let mut body = div()
                .id("pl_scroll")
                .flex_1()
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .gap(px(12.0));

            body = body.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        text_box_display(
                            "lib_new_pl_title",
                            &app.hub.new_playlist_title,
                            loc("New playlist title…", "Название нового плейлиста…"),
                            focused,
                            false,
                            pal,
                        )
                        .w(px(260.0))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.active_field = ActiveTextField::NewPlaylistTitle;
                            cx.notify();
                        })),
                    )
                    .child(
                        action_pill("lib_create_pl", loc("Create", "Создать"), pal.sc_orange, pal.accent_fg, pal)
                            .on_click(cx.listener(|this, _, _, cx| {
                                let title = this.hub.new_playlist_title.clone();
                                this.hub.create_playlist_with_tracks(title, vec![], this.hub.new_playlist_public);
                                cx.notify();
                            })),
                    )
                    .child(
                        action_pill("lib_create_local_pl", loc("Local", "Локальный"), pal.surface, pal.text_primary, pal)
                            .on_click(cx.listener(|this, _, _, cx| {
                                let title = this.hub.new_playlist_title.clone();
                                this.hub.create_local_playlist(title, vec![]);
                                cx.notify();
                            })),
                    )
                    .child(
                        action_pill("lib_refresh_pls", loc("Refresh", "Обновить"), pal.surface, pal.text_primary, pal)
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
                                .child(format!("Локальные плейлисты повреждены (бэкап сохранён): {err}")),
                        )
                        .child(
                            action_pill("reset_corrupt_lp", "Сбросить повреждённый список", pal.err_red, pal.accent_fg, pal)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.hub.reset_corrupt_local_playlists();
                                    cx.notify();
                                })),
                        ),
                );
            }

            let pls = app.hub.playlists.clone();
            let mut grid = div().flex().flex_wrap().gap(px(10.0));
            for (i, pl) in pls.into_iter().enumerate() {
                let pl_open = pl.clone();
                let art = app.images.get_or_load(pl.best_artwork_url().as_deref().unwrap_or(""));
                grid = grid.child(
                    div()
                        .id(("lib_pl_card", i))
                        .w(px(164.0))
                        .p(px(10.0))
                        .rounded(px(pal.card_rounding))
                        .bg(pal.card)
                        .border_1()
                        .border_color(pal.border)
                        .cursor_pointer()
                        .flex()
                        .flex_col()
                        .gap(px(6.0))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.hub.open_playlist_ref(&pl_open);
                            cx.notify();
                        }))
                        .child(artwork_box(art, 142.0, 6.0, pal))
                        .child(div().text_xs().text_color(pal.text_primary).child(pl.title))
                        .child(div().text_xs().text_color(pal.text_secondary).child(format!("{} треков", pl.track_count))),
                );
            }
            body = body.child(grid);

            let local_pls = app.hub.local_playlists.clone();
            if !local_pls.is_empty() {
                body = body.child(div().text_sm().text_color(pal.text_primary).child("Локальные плейлисты (офлайн)"));
                for (i, lp) in local_pls.into_iter().enumerate() {
                    let tracks = lp.tracks.clone();
                    let lpid = lp.id;
                    body = body.child(
                        div()
                            .p(px(10.0))
                            .rounded(px(8.0))
                            .bg(pal.card)
                            .border_1()
                            .border_color(pal.border)
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(div().text_sm().text_color(pal.text_primary).child(format!("{} ({} треков)", lp.title, tracks.len())))
                            .child(
                                div()
                                    .flex()
                                    .gap(px(6.0))
                                    .child(action_pill(("lp_play", i), "▶", pal.sc_orange, pal.accent_fg, pal).on_click(
                                        cx.listener(move |this, _, _, cx| {
                                            this.audio.play_queue(tracks.clone(), 0);
                                            cx.notify();
                                        }),
                                    ))
                                    .child(action_pill(("lp_del", i), "✕", pal.surface, pal.err_red, pal).on_click(
                                        cx.listener(move |this, _, _, cx| {
                                            this.hub.delete_local_playlist(lpid);
                                            cx.notify();
                                        }),
                                    )),
                            ),
                    );
                }
            }
            root = root.child(body);
        }
        LibraryTab::History => {
            let h = app.hub.history_arc();
            let list_el = render_virtualized_track_list(app, "history_vlist", h, None, false, snap, *pal, cx);
            root = root.child(div().flex_1().overflow_hidden().child(list_el));
        }
        LibraryTab::Offline => {
            let total_mb = app.hub.offline.iter().map(|e| e.file_size_bytes).sum::<u64>() as f64 / (1024.0 * 1024.0);
            let sizes = Arc::new(app.hub.offline.iter().map(|e| e.file_size_bytes).collect::<Vec<_>>());
            let q = app.hub.offline_queue_arc();
            let list_el = render_virtualized_track_list(app, "offline_vlist", q.clone(), Some(sizes), true, snap, *pal, cx);
            root = root
                .child(div().text_xs().text_color(pal.text_secondary).child(format!("Оффлайн треков: {} · Занято {:.1} MB", q.len(), total_mb)))
                .child(div().flex_1().overflow_hidden().child(list_el));
        }
        LibraryTab::Local => {
            let list = app.hub.local_tracks_arc();
            let list_el = render_virtualized_track_list(app, "local_vlist", list, None, false, snap, *pal, cx);
            root = root
                .child(
                    div()
                        .flex()
                        .gap(px(8.0))
                        .child(
                            action_pill("local_add_dir", loc("Add Music Folder…", "Добавить папку с музыкой…"), pal.glass_elevated, pal.text_primary, pal)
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
                            action_pill("local_rescan", loc("Rescan", "Пересканировать"), pal.glass, pal.text_primary, pal)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.hub.rescan_local_tracks();
                                    cx.notify();
                                })),
                        ),
                )
                .child(div().flex_1().overflow_hidden().child(list_el));
        }
    }
    root.into_any_element()
}

fn render_track_detail(
    app: &mut RustsoundGpuiApp,
    snap: &PlaybackSnapshot,
    pal: &GpuiPalette,
    cx: &mut Context<RustsoundGpuiApp>,
) -> AnyElement {
    let Some(track_arc) = app.hub.current_track_detail.clone() else {
        return div()
            .p(px(24.0))
            .text_sm()
            .text_color(pal.text_secondary)
            .child(loc("Select a track to view details.", "Выбери трек для просмотра."))
            .into_any_element();
    };
    let tr = (*track_arc).clone();
    let art = app.images.get_or_load(tr.best_artwork_url().as_deref().unwrap_or(""));
    let comments = app.hub.comments.get(&tr.id).cloned().unwrap_or_default();
    let comment_focused = app.active_field == ActiveTextField::CommentDraft;
    let tid = tr.id;
    let tr_play = tr.clone();
    let tr_radio = tr.clone();
    let tr_like = tr.clone();
    let tr_pl = tr.clone();
    let tr_dl = tr.clone();
    let pos_ms = (snap.position_secs * 1000.0) as u64;

    let mut body = div()
        .id("td_scroll")
        .size_full()
        .overflow_y_scroll()
        .p(px(20.0))
        .flex()
        .flex_col()
        .gap(px(14.0))
        .child(
            section_card(pal).child(
                div()
                    .flex()
                    .gap(px(16.0))
                    .child(artwork_box(art, 148.0, 10.0, pal))
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .gap(px(8.0))
                            .child(div().text_xl().text_color(pal.text_primary).child(tr.title.clone()))
                            .child(div().text_sm().text_color(pal.text_secondary).child(tr.user.display_name().to_string()))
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
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .gap(px(8.0))
                                    .child(action_pill("td_play", "▶ Слушать", pal.sc_orange, pal.accent_fg, pal).on_click(
                                        cx.listener(move |this, _, _, cx| {
                                            this.audio.play_single(tr_play.clone());
                                            cx.notify();
                                        }),
                                    ))
                                    .child(action_pill("td_radio", "📡 Радио", pal.surface, pal.text_primary, pal).on_click(
                                        cx.listener(move |this, _, _, cx| {
                                            let a = this.audio.clone();
                                            this.hub.start_track_radio(tr_radio.clone(), a);
                                            cx.notify();
                                        }),
                                    ))
                                    .child(action_pill("td_like", "♥ Лайк", pal.surface, pal.text_primary, pal).on_click(
                                        cx.listener(move |this, _, _, cx| {
                                            this.hub.toggle_like(&tr_like);
                                            cx.notify();
                                        }),
                                    ))
                                    .child(action_pill("td_pl", "+ Плейлист", pal.surface, pal.text_primary, pal).on_click(
                                        cx.listener(move |this, _, _, cx| {
                                            this.hub.add_to_playlist_track = Some(tr_pl.clone());
                                            cx.notify();
                                        }),
                                    ))
                                    .child(action_pill("td_dl", "⬇ Оффлайн", pal.surface, pal.text_primary, pal).on_click(
                                        cx.listener(move |this, _, _, cx| {
                                            this.audio.download_offline(tr_dl.clone(), None, |_| {});
                                            this.hub.push_toast("Скачивание в оффлайн запущено");
                                            cx.notify();
                                        }),
                                    )),
                            ),
                    ),
            ),
        );

    let mut c_sec = section_card(pal)
        .child(div().text_base().text_color(pal.text_primary).child(format!("Комментарии ({})", comments.len())))
        .child(
            div()
                .flex()
                .gap(px(8.0))
                .child(
                    text_box_display(
                        "td_comment_box",
                        &app.hub.comment_draft,
                        loc("Write a timed comment…", "Напиши комментарий…"),
                        comment_focused,
                        false,
                        pal,
                    )
                    .flex_1()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.active_field = ActiveTextField::CommentDraft;
                        cx.notify();
                    })),
                )
                .child(
                    action_pill("td_post_c", loc("Send", "Отправить"), pal.sc_orange, pal.accent_fg, pal)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let body = std::mem::take(&mut this.hub.comment_draft);
                            this.hub.post_comment(tid, body, pos_ms);
                            cx.notify();
                        })),
                ),
        );
    for c in comments.iter().take(40) {
        c_sec = c_sec.child(
            div()
                .p(px(8.0))
                .rounded(px(6.0))
                .bg(pal.surface)
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(
                    div()
                        .text_xs()
                        .text_color(pal.sc_orange)
                        .child(format!("{} · {}", c.user_name, format_time_ms(c.timestamp_ms))),
                )
                .child(div().text_xs().text_color(pal.text_primary).child(c.body.clone())),
        );
    }
    body = body.child(c_sec);
    body.into_any_element()
}

fn render_artist(
    app: &mut RustsoundGpuiApp,
    snap: &PlaybackSnapshot,
    pal: &GpuiPalette,
    cx: &mut Context<RustsoundGpuiApp>,
) -> AnyElement {
    use crate::theme::rgba_u8;
    use gpui::FontWeight;

    if app.hub.loading_artist && app.hub.current_artist.is_none() {
        return div().p(px(24.0)).text_sm().text_color(pal.text_secondary).child("Загрузка профиля…").into_any_element();
    }
    let Some(artist) = app.hub.current_artist.clone() else {
        return div().p(px(24.0)).text_sm().text_color(pal.text_secondary).child("Профиль не выбран").into_any_element();
    };
    let is_me = matches!(&app.hub.auth, rc_ui_core::hub::AuthPhase::Authenticated(m) if m.id == artist.profile.id);
    let avatar = app.images.get_or_load(artist.profile.avatar_url.as_deref().unwrap_or(""));

    let mut uploaded = artist.top_tracks.clone();
    let seen: std::collections::HashSet<u64> = uploaded.iter().map(|t| t.id).collect();
    for tr in &artist.recent_tracks {
        if !seen.contains(&tr.id) {
            uploaded.push(tr.clone());
        }
    }

    // 5 sliding glass tabs: Выложено | Плейлисты | Лайки | Репосты | Друзья
    let tabs = [
        (0u8, loc("Uploaded", "Выложено")),
        (1, loc("Playlists", "Плейлисты")),
        (2, loc("Likes", "Лайки")),
        (3, loc("Reposts", "Репосты")),
        (4, loc("Friends", "Друзья")),
    ];
    let transp = rgba_u8(0, 0, 0, 0);
    let cur_tab = app.profile_tab;
    let mut tab_bar = div()
        .p(px(3.0))
        .rounded(px(999.0))
        .bg(pal.glass)
        .border_1()
        .border_color(pal.glass_rim)
        .flex()
        .items_center()
        .gap(px(2.0));
    for (idx, lbl) in tabs {
        let sel = cur_tab == idx;
        tab_bar = tab_bar.child(
            div()
                .id(("prof_tab", idx as usize))
                .px(px(14.0))
                .py(px(6.0))
                .rounded(px(999.0))
                .bg(if sel { pal.glass_elevated } else { transp })
                .text_xs()
                .font_weight(if sel { FontWeight::SEMIBOLD } else { FontWeight::MEDIUM })
                .text_color(if sel { pal.text_primary } else { pal.text_secondary })
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.profile_tab = idx;
                    cx.notify();
                }))
                .child(lbl),
        );
    }

    let tab_body: AnyElement = match cur_tab {
        1 => {
            let pls = if is_me {
                app.hub.playlists.clone()
            } else {
                artist.playlists.clone()
            };
            let mut row = div()
                .id("prof_pls_scroll")
                .size_full()
                .overflow_y_scroll()
                .flex()
                .flex_wrap()
                .gap(px(14.0));
            for (i, pl) in pls.into_iter().enumerate() {
                let art = app.images.get_or_load(pl.best_artwork_url().as_deref().unwrap_or(""));
                let pl_open = pl.clone();
                row = row.child(
                    div()
                        .id(("prof_pl", i))
                        .w(px(152.0))
                        .cursor_pointer()
                        .flex()
                        .flex_col()
                        .gap(px(6.0))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.hub.open_playlist_ref(&pl_open);
                            cx.notify();
                        }))
                        .child(artwork_box(art, 152.0, 14.0, pal))
                        .child(div().text_xs().font_weight(FontWeight::SEMIBOLD).text_color(pal.text_primary).child(pl.title))
                        .child(div().text_xs().text_color(pal.text_secondary).child(format!("{} тр.", pl.track_count))),
                );
            }
            row.into_any_element()
        }
        2 => {
            let likes = if is_me {
                Arc::new(app.hub.likes.clone())
            } else {
                Arc::new(uploaded.clone())
            };
            let list_el = render_virtualized_track_list(app, "prof_likes_vlist", likes, None, false, snap, *pal, cx);
            list_el
        }
        3 => {
            let reposts = Arc::new(
                app.hub
                    .likes
                    .iter()
                    .filter(|t| app.hub.reposted_ids.contains(&t.id))
                    .cloned()
                    .collect::<Vec<_>>(),
            );
            if reposts.is_empty() {
                div().text_sm().text_color(pal.text_secondary).child("Пока нет репостов").into_any_element()
            } else {
                render_virtualized_track_list(app, "prof_rep_vlist", reposts, None, false, snap, *pal, cx)
            }
        }
        4 => {
            let mut row = div()
                .id("prof_friends_scroll")
                .size_full()
                .overflow_y_scroll()
                .flex()
                .flex_wrap()
                .gap(px(12.0));
            let friends = app.hub.social.followings.clone();
            if friends.is_empty() {
                div().text_sm().text_color(pal.text_secondary).child("Подписки появятся после загрузки раздела «Друзья»").into_any_element()
            } else {
                for (i, u) in friends.into_iter().take(48).enumerate() {
                    let av = app.images.get_or_load(u.avatar_url.as_deref().unwrap_or(""));
                    let uid = u.id;
                    row = row.child(
                        div()
                            .id(("prof_fr", i))
                            .w(px(184.0))
                            .p(px(10.0))
                            .rounded(px(14.0))
                            .bg(pal.card)
                            .border_1()
                            .border_color(pal.glass_rim)
                            .cursor_pointer()
                            .hover(|s| s.bg(pal.card_hover))
                            .flex()
                            .items_center()
                            .gap(px(10.0))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.hub.open_artist(uid);
                                cx.notify();
                            }))
                            .child(artwork_box(av, 40.0, 20.0, pal))
                            .child(
                                div()
                                    .flex_1()
                                    .overflow_hidden()
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.text_primary)
                                    .child(u.display_name().to_string()),
                            ),
                    );
                }
                row.into_any_element()
            }
        }
        _ => render_virtualized_track_list(app, "artist_vlist", Arc::new(uploaded.clone()), None, false, snap, *pal, cx),
    };

    div()
        .size_full()
        .px(px(28.0))
        .pt(px(74.0))
        .pb(px(10.0))
        .flex()
        .flex_col()
        .gap(px(14.0))
        .child(
            section_card(pal)
                .flex_row()
                .items_center()
                .gap(px(16.0))
                .child(artwork_box(avatar, 72.0, 36.0, pal))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.0))
                        .child(
                            div()
                                .text_2xl()
                                .font_weight(FontWeight::BOLD)
                                .text_color(pal.text_primary)
                                .child(artist.profile.display_name().to_string()),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(pal.text_secondary)
                                .child(format!(
                                    "Подписчиков: {} · Выложено треков: {}",
                                    format_compact_num(artist.profile.followers_count),
                                    uploaded.len()
                                )),
                        ),
                ),
        )
        .child(div().flex().child(tab_bar))
        .child(div().flex_1().overflow_hidden().child(tab_body))
        .into_any_element()
}

fn render_playlist_detail(
    app: &mut RustsoundGpuiApp,
    snap: &PlaybackSnapshot,
    pal: &GpuiPalette,
    cx: &mut Context<RustsoundGpuiApp>,
) -> AnyElement {
    if app.hub.loading_playlist_detail && app.hub.current_playlist.is_none() {
        return div().p(px(24.0)).text_sm().text_color(pal.text_secondary).child("Загрузка плейлиста…").into_any_element();
    }
    let Some(pl) = app.hub.current_playlist.clone() else {
        return div().p(px(24.0)).text_sm().text_color(pal.text_secondary).child("Плейлист не выбран").into_any_element();
    };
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
    let tracks_arc = Arc::new(filtered);
    let play_all = Arc::clone(&tracks_arc);
    let pl_id = pl.id;
    let is_mine = app.hub.api.current_profile().is_some_and(|u| u.id == pl.user.id);
    let focused = app.active_field == ActiveTextField::PlaylistFilter;

    let mut header_btns = div().flex().gap(px(8.0)).child(
        action_pill("pld_play_all", "▶ Слушать всё", pal.sc_orange, pal.accent_fg, pal)
            .on_click(cx.listener(move |this, _, _, cx| {
                this.audio.play_queue((*play_all).clone(), 0);
                cx.notify();
            })),
    );
    if is_mine {
        header_btns = header_btns.child(
            action_pill("pld_del", "Удалить плейлист", pal.surface, pal.err_red, pal)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.hub.delete_playlist_by_id(pl_id);
                    cx.notify();
                })),
        );
    }

    let list_el = render_virtualized_track_list(app, "pld_vlist", tracks_arc, None, false, snap, *pal, cx);
    let art_pl = app.images.get_or_load(pl.best_artwork_url().as_deref().unwrap_or(""));

    div()
        .size_full()
        .px(px(28.0))
        .pt(px(74.0))
        .pb(px(10.0))
        .flex()
        .flex_col()
        .gap(px(14.0))
        .child(
            section_card(pal)
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(18.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(16.0))
                        .child(artwork_box(art_pl, 72.0, 14.0, pal))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(4.0))
                                .child(div().text_2xl().font_weight(gpui::FontWeight::BOLD).text_color(pal.text_primary).child(pl.title.clone()))
                                .child(div().text_xs().text_color(pal.text_secondary).child(format!("{} · {} треков", pl.user.display_name(), pl.tracks.len()))),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(10.0))
                        .child(
                            text_box_display(
                                "pld_filter",
                                &app.hub.playlist_filter_query,
                                loc("Filter playlist…", "Фильтр плейлиста…"),
                                focused,
                                false,
                                pal,
                            )
                            .w(px(200.0))
                            .rounded(px(999.0))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.active_field = ActiveTextField::PlaylistFilter;
                                cx.notify();
                            })),
                        )
                        .child(header_btns),
                ),
        )
        .child(div().flex_1().overflow_hidden().child(list_el))
        .into_any_element()
}

fn render_reels(
    app: &mut RustsoundGpuiApp,
    _snap: &PlaybackSnapshot,
    pal: &GpuiPalette,
    cx: &mut Context<RustsoundGpuiApp>,
) -> AnyElement {
    use crate::assets::icon_svg;
    use crate::theme::rgba_u8;
    use gpui::FontWeight;

    let transp = rgba_u8(0, 0, 0, 0);
    let cur = app.hub.reels_tracks.get(app.hub.reels_index).cloned();
    let acc = pal.accent_rgb;
    let mut box_el = div()
        .w(px(470.0))
        .p(px(28.0))
        .rounded(px(30.0))
        .bg(pal.glass)
        .border_1()
        .border_color(pal.glass_rim)
        .shadow(vec![
            gpui::BoxShadow {
                color: rgba_u8(acc[0], acc[1], acc[2], if pal.is_light { 58 } else { 78 }).into(),
                offset: gpui::point(px(0.0), px(22.0)),
                blur_radius: px(78.0),
                spread_radius: px(12.0),
                inset: false,
            },
            gpui::BoxShadow {
                color: rgba_u8(0, 0, 0, if pal.is_light { 28 } else { 125 }).into(),
                offset: gpui::point(px(0.0), px(16.0)),
                blur_radius: px(42.0),
                spread_radius: px(0.0),
                inset: false,
            },
        ])
        .flex()
        .flex_col()
        .items_center()
        .gap(px(16.0));
    if let Some(tr) = cur {
        let art = app.images.get_or_load(tr.best_artwork_url().as_deref().unwrap_or(""));
        let liked = app.hub.liked_ids.contains(&tr.id);
        let tr_play = tr.clone();
        let tr_like = tr.clone();
        let tr_rad = tr.clone();
        let play_fg = if pal.is_light { rgba_u8(255, 255, 255, 255) } else { rgba_u8(12, 14, 20, 255) };
        box_el = box_el
            .child(artwork_box(art, 312.0, 22.0, pal))
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(4.0))
                    .child(
                        div()
                            .w_full()
                            .text_xl()
                            .font_weight(FontWeight::BOLD)
                            .text_color(pal.text_primary)
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .truncate()
                            .child(tr.title.clone()),
                    )
                    .child(div().text_sm().text_color(pal.text_secondary).child(tr.user.display_name().to_string())),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.0))
                    .child(
                        crate::views::icon_btn("reel_prev", "icons/prev.svg", 40.0, 18.0, pal.text_primary, pal.surface, pal.surface_hover)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.hub.reels_index = this.hub.reels_index.saturating_sub(1);
                                cx.notify();
                            })),
                    )
                    .child(
                        crate::views::icon_btn("reel_like", if liked { "icons/heart_filled.svg" } else { "icons/heart.svg" }, 40.0, 18.0, if liked { pal.heart_red } else { pal.text_secondary }, pal.surface, pal.surface_hover)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.hub.toggle_like(&tr_like);
                                cx.notify();
                            })),
                    )
                    .child(
                        crate::views::icon_btn("reel_play", "icons/play.svg", 56.0, 22.0, play_fg, pal.text_primary, pal.text_primary)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.audio.play_single(tr_play.clone());
                                cx.notify();
                            })),
                    )
                    .child(
                        crate::views::icon_btn("reel_radio", "icons/sparkle.svg", 40.0, 18.0, pal.accent, pal.accent_soft, pal.surface_hover)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let a = this.audio.clone();
                                this.hub.start_track_radio(tr_rad.clone(), a);
                                cx.notify();
                            })),
                    )
                    .child(
                        crate::views::icon_btn("reel_next", "icons/next.svg", 40.0, 18.0, pal.text_primary, pal.surface, pal.surface_hover)
                            .on_click(cx.listener(|this, _, _, cx| {
                                if this.hub.reels_index + 1 < this.hub.reels_tracks.len() {
                                    this.hub.reels_index += 1;
                                } else {
                                    this.hub.load_reels(true);
                                }
                                cx.notify();
                            })),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(icon_svg("icons/wave.svg").size(px(13.0)).text_color(pal.text_muted))
                    .child(div().text_xs().text_color(pal.text_muted).child(format!("{} / {}", app.hub.reels_index + 1, app.hub.reels_tracks.len()))),
            );
    } else {
        let _ = transp;
        box_el = box_el
            .child(icon_svg("icons/nimbus.svg").w(px(64.0)).h(px(44.0)).text_color(pal.text_muted))
            .child(div().text_sm().text_color(pal.text_secondary).child("Загрузка музыкальных рекомендаций…"))
            .child(action_pill("reel_load", "Загрузить Рилсы", pal.glass_elevated, pal.text_primary, pal).on_click(
                cx.listener(|this, _, _, cx| {
                    this.hub.load_reels(false);
                    cx.notify();
                }),
            ));
    }

    div()
        .size_full()
        .flex()
        .items_center()
        .justify_center()
        .child(box_el)
        .into_any_element()
}

fn render_friends(
    app: &mut RustsoundGpuiApp,
    snap: &PlaybackSnapshot,
    pal: &GpuiPalette,
    cx: &mut Context<RustsoundGpuiApp>,
) -> AnyElement {
    use crate::theme::rgba_u8;
    use gpui::FontWeight;

    let transp = rgba_u8(0, 0, 0, 0);
    let ftab = app.friends_tab;
    let users = match ftab {
        0 => app.hub.social.mutual_friends.clone(),
        1 => app.hub.social.followings.clone(),
        _ => app.hub.social.followers.clone(),
    };
    let users_fallback = if users.is_empty() && ftab == 0 {
        app.hub.social.followings.clone()
    } else {
        users
    };

    if app.hub.selected_friend.is_none()
        && let Some(first) = users_fallback.first().cloned()
    {
        app.hub.load_friend_activity(first);
    }

    let mut fr_tabs = div()
        .p(px(3.0))
        .rounded(px(999.0))
        .bg(pal.glass)
        .border_1()
        .border_color(pal.glass_rim)
        .flex()
        .items_center()
        .gap(px(2.0));
    let tab_defs = [
        (0u8, format!("Взаимные ({})", app.hub.social.mutual_friends.len())),
        (1, format!("Подписки ({})", app.hub.social.followings.len())),
        (2, format!("Подписчики ({})", app.hub.social.followers.len())),
    ];
    for (idx, lbl) in tab_defs {
        let sel = ftab == idx;
        fr_tabs = fr_tabs.child(
            div()
                .id(("fr_tab", idx as usize))
                .px(px(13.0))
                .py(px(6.0))
                .rounded(px(999.0))
                .bg(if sel { pal.glass_elevated } else { transp })
                .text_xs()
                .font_weight(if sel { FontWeight::SEMIBOLD } else { FontWeight::MEDIUM })
                .text_color(if sel { pal.text_primary } else { pal.text_secondary })
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.friends_tab = idx;
                    cx.notify();
                }))
                .child(lbl),
        );
    }

    let activity = Arc::new(app.hub.friend_activity.clone());
    let fr_scroll_h = app.smooth_scroll.handle("friends_list");
    let mut left_list = div()
        .id("friends_list")
        .track_scroll(&fr_scroll_h)
        .on_scroll(cx.listener(|this, ev: &gpui::ScrollEvent, _, cx| {
            let dy = f32::from(ev.delta.pixel_delta(px(52.0)).y);
            this.smooth_scroll.push_wheel_y("friends_list", dy, None);
            cx.notify();
        }))
        .flex_1()
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .gap(px(4.0));

    for (i, u) in users_fallback.into_iter().enumerate() {
        let selected = app.hub.selected_friend.as_ref().is_some_and(|s| s.id == u.id);
        let u_click = u.clone();
        let av = app.images.get_or_load(u.avatar_url.as_deref().unwrap_or(""));
        left_list = left_list.child(
            div()
                .id(("fr_user", i))
                .px(px(10.0))
                .py(px(8.0))
                .rounded(px(14.0))
                .bg(if selected { pal.accent_soft } else { transp })
                .border_1()
                .border_color(if selected { pal.accent } else { transp })
                .hover(move |s| if !selected { s.bg(pal.surface) } else { s })
                .cursor_pointer()
                .flex()
                .items_center()
                .gap(px(10.0))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.hub.load_friend_activity(u_click.clone());
                    cx.notify();
                }))
                .child(artwork_box(av, 36.0, 18.0, pal))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .flex()
                        .flex_col()
                        .child(div().w_full().text_xs().font_weight(if selected { FontWeight::BOLD } else { FontWeight::MEDIUM }).text_color(pal.text_primary).whitespace_nowrap().overflow_hidden().truncate().child(u.display_name().to_string()))
                        .child(div().text_xs().text_color(pal.text_secondary).child(format!("{} подп.", format_compact_num(u.followers_count)))),
                ),
        );
    }

    let sel_friend = app.hub.selected_friend.clone();
    let sel_av = sel_friend
        .as_ref()
        .and_then(|f| app.images.get_or_load(f.avatar_url.as_deref().unwrap_or("")));
    let right_list = render_virtualized_track_list(app, "friend_act_vlist", activity, None, false, snap, *pal, cx);

    let right_header = if let Some(ref f) = sel_friend {
        let fid = f.id;
        div()
            .flex()
            .items_center()
            .justify_between()
            .pb(px(12.0))
            .border_b_1()
            .border_color(pal.border)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.0))
                    .child(artwork_box(sel_av, 44.0, 22.0, pal))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .child(div().text_lg().font_weight(FontWeight::BOLD).text_color(pal.text_primary).child(f.display_name().to_string()))
                            .child(div().text_xs().text_color(pal.text_secondary).child(format!("Подписчиков: {}", format_compact_num(f.followers_count)))),
                    ),
            )
            .child(
                action_pill("fr_open_prof", loc("Open profile", "Открыть профиль"), pal.surface, pal.text_primary, pal)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.hub.open_artist(fid);
                        cx.notify();
                    })),
            )
            .into_any_element()
    } else {
        div()
            .text_base()
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(pal.text_secondary)
            .child(loc("Select a friend on the left", "Выбери подписку слева"))
            .into_any_element()
    };

    div()
        .size_full()
        .px(px(28.0))
        .pt(px(74.0))
        .pb(px(10.0))
        .flex()
        .flex_col()
        .gap(px(14.0))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(div().text_2xl().font_weight(FontWeight::BOLD).text_color(pal.text_primary).child(loc("Friends & Community", "Друзья и Сообщество")))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(fr_tabs)
                        .child(
                            crate::views::icon_btn("fr_refresh", "icons/refresh.svg", 32.0, 15.0, pal.text_secondary, pal.glass, pal.glass_elevated)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.hub.load_social();
                                    cx.notify();
                                })),
                        ),
                ),
        )
        .child(
            div()
                .flex_1()
                .overflow_hidden()
                .flex()
                .gap(px(16.0))
                .child(
                    div()
                        .w(px(290.0))
                        .h_full()
                        .flex_shrink_0()
                        .p(px(12.0))
                        .rounded(px(20.0))
                        .bg(pal.glass)
                        .border_1()
                        .border_color(pal.glass_rim)
                        .flex()
                        .flex_col()
                        .child(left_list),
                )
                .child(
                    div()
                        .flex_1()
                        .h_full()
                        .p(px(18.0))
                        .rounded(px(20.0))
                        .bg(pal.glass)
                        .border_1()
                        .border_color(pal.glass_rim)
                        .flex()
                        .flex_col()
                        .gap(px(12.0))
                        .child(right_header)
                        .child(div().flex_1().overflow_hidden().child(right_list)),
                ),
        )
        .into_any_element()
}

fn render_stats(
    app: &mut RustsoundGpuiApp,
    pal: &GpuiPalette,
    cx: &mut Context<RustsoundGpuiApp>,
) -> AnyElement {
    use crate::theme::rgba_u8;
    use gpui::FontWeight;

    let history = app.hub.api.storage().list_play_history();
    let total_plays = history.len() as u64;
    let unique_tracks: std::collections::HashSet<u64> = history.iter().map(|r| r.track_id).collect();
    let total_hours = history.iter().map(|r| r.listened_ms).sum::<u64>() as f64 / 3_600_000.0;

    let mut artist_counts: std::collections::HashMap<String, u64> = std::collections::HashMap::new();
    for r in &history {
        *artist_counts.entry(r.artist.clone()).or_default() += 1;
    }
    let mut top_artists: Vec<(String, u64)> = artist_counts.into_iter().collect();
    // Deterministic tie-breaker so tied artists NEVER jump around between frames!
    top_artists.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.to_lowercase().cmp(&b.0.to_lowercase())));
    let max_cnt = top_artists.first().map(|(_, c)| *c).unwrap_or(1).max(1) as f32;

    // 5-axis Taste Radar computed strictly from listening stats & rendered with native GPUI canvas()
    let diversity = ((unique_tracks.len() as f32) / (total_plays.max(1) as f32)).clamp(0.18, 1.0);
    let loyalty = (max_cnt / (total_plays.max(1) as f32) * 3.5).clamp(0.20, 1.0);
    let night_count = history.iter().filter(|r| {
        let h = (r.started_at.max(0) as u64 / 3600) % 24;
        h >= 21 || h <= 5
    }).count() as f32;
    let night = (night_count / (total_plays.max(1) as f32) * 1.8).clamp(0.22, 1.0);
    let likes_ratio = ((app.hub.liked_ids.len() as f32) / 120.0).clamp(0.24, 1.0);
    let marathon = ((total_hours as f32) / 40.0).clamp(0.20, 1.0);
    let axes = [diversity, loyalty, night, likes_ratio, marathon];
    let acc = pal.accent_rgb;
    let is_light_chart = pal.is_light;

    let radar_canvas = gpui::canvas(
        move |_bounds, _window, _cx| (),
        move |bounds, (), window, _cx| {
            let center = gpui::point(
                bounds.origin.x + bounds.size.width * 0.5,
                bounds.origin.y + bounds.size.height * 0.5,
            );
            let r_max = f32::from(bounds.size.width).min(f32::from(bounds.size.height)) * 0.39;
            let pt = |i: usize, r: f32| -> gpui::Point<gpui::Pixels> {
                let a = -std::f32::consts::FRAC_PI_2 + (i as f32) * std::f32::consts::TAU / 5.0;
                gpui::point(center.x + px(a.cos() * r), center.y + px(a.sin() * r))
            };
            let grid_col = if is_light_chart {
                rgba_u8(15, 23, 42, 34)
            } else {
                rgba_u8(255, 255, 255, 38)
            };
            for scale in [1.0f32, 0.66, 0.33] {
                let mut pb = gpui::PathBuilder::stroke(px(1.0));
                pb.move_to(pt(0, r_max * scale));
                for i in 1..5 {
                    pb.line_to(pt(i, r_max * scale));
                }
                pb.close();
                if let Ok(path) = pb.build() {
                    window.paint_path(path, grid_col);
                }
            }
            for i in 0..5 {
                let mut sb = gpui::PathBuilder::stroke(px(1.0));
                sb.move_to(center);
                sb.line_to(pt(i, r_max));
                if let Ok(path) = sb.build() {
                    window.paint_path(path, grid_col);
                }
            }
            let mut fb = gpui::PathBuilder::fill();
            fb.move_to(pt(0, r_max * axes[0]));
            for i in 1..5 {
                fb.line_to(pt(i, r_max * axes[i]));
            }
            fb.close();
            if let Ok(path) = fb.build() {
                window.paint_path(path, rgba_u8(acc[0], acc[1], acc[2], if is_light_chart { 76 } else { 92 }));
            }
            let mut stb = gpui::PathBuilder::stroke(px(2.2));
            stb.move_to(pt(0, r_max * axes[0]));
            for i in 1..5 {
                stb.line_to(pt(i, r_max * axes[i]));
            }
            stb.close();
            if let Ok(path) = stb.build() {
                window.paint_path(path, rgba_u8(acc[0], acc[1], acc[2], 245));
            }
        },
    )
    .w(px(230.0))
    .h(px(210.0));

    let kpi = |label: &'static str, value: String| {
        div()
            .flex_1()
            .p(px(18.0))
            .rounded(px(20.0))
            .bg(pal.glass)
            .border_1()
            .border_color(pal.glass_rim)
            .flex()
            .flex_col()
            .gap(px(4.0))
            .child(div().text_2xl().font_weight(FontWeight::BOLD).text_color(pal.text_primary).child(value))
            .child(div().text_xs().text_color(pal.text_secondary).child(label))
    };

    let mut top_card = section_card(pal).child(
        div().text_base().font_weight(FontWeight::BOLD).text_color(pal.text_primary).child(loc("Top artists", "Топ исполнителей")),
    );
    for (i, (artist, cnt)) in top_artists.into_iter().take(10).enumerate() {
        let pct = (cnt as f32 / max_cnt).clamp(0.06, 1.0);
        top_card = top_card.child(
            div()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .child(
                    div()
                        .flex()
                        .justify_between()
                        .child(div().text_sm().font_weight(FontWeight::MEDIUM).text_color(pal.text_primary).child(format!("{}. {artist}", i + 1)))
                        .child(div().text_xs().text_color(pal.text_secondary).child(format!("{cnt}×"))),
                )
                .child(
                    div()
                        .w_full()
                        .h(px(5.0))
                        .rounded(px(3.0))
                        .bg(pal.surface)
                        .overflow_hidden()
                        .child(
                            div()
                                .h_full()
                                .w(gpui::relative(pct))
                                .rounded(px(3.0))
                                .bg(rgba_u8(acc[0], acc[1], acc[2], 220)),
                        ),
                ),
        );
    }

    let stats_scroll_h = app.smooth_scroll.handle("stats_scroll");
    div()
        .id("stats_scroll")
        .track_scroll(&stats_scroll_h)
        .on_scroll(cx.listener(|this, ev: &gpui::ScrollEvent, _, cx| {
            let dy = f32::from(ev.delta.pixel_delta(px(52.0)).y);
            this.smooth_scroll.push_wheel_y("stats_scroll", dy, None);
            cx.notify();
        }))
        .size_full()
        .overflow_y_scroll()
        .px(px(28.0))
        .pt(px(74.0))
        .pb(px(108.0))
        .flex()
        .flex_col()
        .gap(px(16.0))
        .child(div().text_2xl().font_weight(FontWeight::BOLD).text_color(pal.text_primary).child(tr("nav.stats")))
        .child(
            div()
                .flex()
                .gap(px(14.0))
                .child(kpi("Прослушиваний", total_plays.to_string()))
                .child(kpi("Уникальных треков", unique_tracks.len().to_string()))
                .child(kpi("Часов музыки", format!("{total_hours:.1} ч"))),
        )
        .child(
            div()
                .flex()
                .gap(px(16.0))
                .child(
                    section_card(pal)
                        .w(px(300.0))
                        .flex_shrink_0()
                        .items_center()
                        .child(div().text_base().font_weight(FontWeight::BOLD).text_color(pal.text_primary).child("Радар вкуса"))
                        .child(radar_canvas)
                        .child(div().text_xs().text_color(pal.text_secondary).child(format!(
                            "Разн. {:.0}% · Лояльн. {:.0}% · Ночь {:.0}%",
                            diversity * 100.0,
                            loyalty * 100.0,
                            night * 100.0
                        ))),
                )
                .child(div().flex_1().child(top_card)),
        )
        .into_any_element()
}
