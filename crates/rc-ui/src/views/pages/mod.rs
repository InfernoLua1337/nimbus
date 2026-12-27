mod cards;
mod details;
mod library;

pub use cards::draw_track_collection;
use cards::*;
use details::*;
use library::*;

use crate::fonts::{txt_bold, txt_med, txt_reg, txt_semi};
use crate::i18n::{loc, tr};
use crate::icons::{Icon, draw_icon};
use crate::images::ImageStore;
use crate::kit::{circle_play_btn, contrast_fg, icon_btn, pill_btn, sc_nav_tab, sc_search_box};
use crate::state::{DataHub, FeedDurationFilter, LibraryTab, NavPage, TrackSortMode};
use crate::theme::{
    CardDensity, HomeSection, SC_BG_DARK, SC_ORANGE, UiMode, UiThemeState, WaveStyle,
};
use crate::views::queue_modals::attach_track_context_menu;
use crate::widgets::{
    WaveformParams, draw_artwork, draw_interactive_waveform, format_compact_num, format_time_ms,
};
use egui::{
    Align, Color32, CornerRadius, CursorIcon, Frame, Layout, Margin, Pos2, Rect, ScrollArea, Sense,
    Stroke, Ui, Vec2,
};
use rc_audio::{AudioEngine, PlaybackSnapshot};
use rc_core::{Playlist, Track};
use std::sync::Arc;

pub struct PageVisuals {
    pub is_classic: bool,
    pub accent: Color32,
    pub wave_accent: Color32,
    pub card_bg: Color32,
    pub card_stroke: Color32,
    pub surface_btn: Color32,
    pub surface_hover: Color32,
    pub text_primary: Color32,
    pub text_secondary: Color32,
    pub wave_unplayed: Color32,
    pub card_rounding: f32,
    pub button_rounding: f32,
    pub glow: f32,
    pub wave_style: WaveStyle,
    pub density: CardDensity,
    pub show_comments: bool,
    pub show_stats: bool,
    pub show_genres: bool,
}

/// Рендерит активную музыкальную страницу (Home Discover, Feed, Library, Search, Track Hero, Playlist Hero, Artist).
pub fn render_music_page(
    ui: &mut Ui,
    hub: &mut DataHub,
    audio: &Arc<AudioEngine>,
    snap: &PlaybackSnapshot,
    images: &mut ImageStore,
    theme: &UiThemeState,
    vis: &PageVisuals,
) {
    match hub.page {
        NavPage::Home => render_home_page(ui, hub, audio, snap, images, theme, vis),
        NavPage::Feed => render_feed_page(ui, hub, audio, snap, images, vis),
        NavPage::Library => render_library_page(ui, hub, audio, snap, images, vis),
        NavPage::Search => render_search_page(ui, hub, audio, snap, images, vis),
        NavPage::TrackDetail => render_track_hero_page(ui, hub, audio, snap, images, vis),
        NavPage::Artist => render_artist_page(ui, hub, audio, snap, images, vis),
        NavPage::PlaylistDetail => render_playlist_hero_page(ui, hub, audio, snap, images, vis),
        NavPage::Reels => crate::views::reels_view::render_reels_page(
            ui,
            hub,
            audio,
            snap,
            images,
            vis.accent,
            vis.card_bg,
            vis.card_stroke,
            vis.text_primary,
            vis.text_secondary,
        ),
        NavPage::Friends => crate::views::friends_view::render_friends_page(
            ui,
            hub,
            audio,
            images,
            vis.accent,
            vis.card_bg,
            vis.card_stroke,
            vis.text_primary,
            vis.text_secondary,
        ),
        NavPage::Stats | NavPage::Settings => {}
    }
}

/// Yandex Music × Liquid Glass interactive "Моя волна" hero stage.
/// Uses the smooth fluid WGSL `my_wave_orb.wgsl` shader (zero flat concentric circles!).
fn draw_my_wave_banner(
    ui: &mut Ui,
    hub: &mut DataHub,
    audio: &Arc<AudioEngine>,
    snap: &PlaybackSnapshot,
    vis: &PageVisuals,
) {
    let compact = ui.available_width() < 640.0;
    let stage_h = if compact { 236.0 } else { 220.0 };
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), stage_h), Sense::hover());
    if !ui.is_rect_visible(rect) {
        return;
    }

    let rounding_f = if vis.is_classic { 16.0 } else { 24.0 };
    let painter = ui.painter_at(rect);

    let live = !hub.prefs.performance_profile.is_lite();
    let bass = if snap.state.is_active() && live {
        ((snap.spectrum[0] + snap.spectrum[1] + snap.spectrum[2] + snap.spectrum[3]) * 0.25)
            .clamp(0.0, 1.0)
    } else {
        0.0
    };
    let mid = if snap.state.is_active() && live {
        ((snap.spectrum[6] + snap.spectrum[7] + snap.spectrum[8] + snap.spectrum[9]) * 0.25)
            .clamp(0.0, 1.0)
    } else {
        0.0
    };
    let like_pulse = ui
        .ctx()
        .data(|d| d.get_temp::<std::time::Instant>(egui::Id::unique("rc_like_pulse_at")))
        .map(|at| (1.0 - at.elapsed().as_secs_f32() / 0.85).clamp(0.0, 1.0))
        .unwrap_or(0.0);

    // Calm desaturated studio mist (Yandex Music Desktop × Liquid Glass, ZERO neon red flashlights!).
    let is_neutral = vis.accent.r().abs_diff(vis.accent.g()) < 16
        && vis.accent.g().abs_diff(vis.accent.b()) < 16;
    let orb_primary = if is_neutral {
        Color32::from_rgb(122, 138, 168)
    } else {
        vis.accent
    };
    let orb_secondary = Color32::from_rgb(88, 96, 122);
    let orb_bg = Color32::from_rgb(20, 21, 26);

    // 1. Silky continuous domain-warped GPU fluid orb shader (zero flat bullseye circles!).
    crate::gpu_glass::paint_my_wave_orb(
        ui.ctx(),
        &painter,
        rect,
        rounding_f,
        orb_primary,
        orb_secondary,
        orb_bg,
        bass,
        mid,
        like_pulse,
        snap.state.is_active(),
    );

    let is_focused = ui.ctx().input(|i| i.viewport().focused.unwrap_or(true));
    if live && is_focused && (snap.state.is_active() || snap.personal_wave || like_pulse > 0.01) {
        crate::anim::request_paced_repaint(ui.ctx());
    }

    // 2. Clean Yandex Music typography + crisp white Play orb + monochrome frosted glass pills.
    let inner = rect.shrink2(Vec2::new(28.0, 24.0));
    let mut body = ui.new_child(egui::UiBuilder::new().max_rect(inner));
    let wave_playing = snap.personal_wave && snap.state.is_active();
    let is_ru = crate::i18n::is_russian();

    body.vertical(|ui| {
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            let play_r = ui
                .add_enabled_ui(!snap.wave_loading, |ui| {
                    circle_play_btn(
                        ui,
                        "my_wave_play",
                        wave_playing,
                        56.0,
                        Color32::from_rgb(245, 245, 247),
                        Color32::from_rgb(14, 14, 16),
                    )
                })
                .inner
                .on_hover_text(if wave_playing {
                    loc("Pause Wave", "Пауза волны")
                } else {
                    loc("Play Wave", "Включить волну")
                });
            if play_r.clicked() {
                if snap.personal_wave {
                    audio.toggle_play_pause();
                } else {
                    audio.start_personal_wave(None);
                }
            }
            ui.add_space(16.0);
            ui.vertical(|ui| {
                ui.label(txt_bold(loc("My Wave", "Моя волна"), 36.0, Color32::WHITE));
                let subtitle = if snap.personal_wave {
                    format!(
                        "{} · {}",
                        if is_ru {
                            snap.wave_filter.character.label_ru()
                        } else {
                            snap.wave_filter.character.label_en()
                        },
                        if is_ru {
                            snap.wave_filter.mood.label_ru()
                        } else {
                            snap.wave_filter.mood.label_en()
                        }
                    )
                } else {
                    loc(
                        "Tuned to all your likes, playlists & mood",
                        "Бесконечный поток из твоих лайков и плейлистов",
                    )
                    .to_string()
                };
                ui.label(txt_reg(subtitle, 13.5, Color32::from_rgba_unmultiplied(220, 222, 230, 178)));
            });
            if snap.wave_loading {
                ui.add_space(10.0);
                ui.spinner();
            }
            if let Some(track) = snap.current_track.as_ref().filter(|track| !track.is_local()) {
                ui.add_space(14.0);
                if snap.personal_wave {
                    let disliked = icon_btn(
                        ui,
                        "wave_less",
                        Icon::Close,
                        Vec2::splat(36.0),
                        15.0,
                        Color32::from_rgba_unmultiplied(255, 255, 255, 20),
                        Color32::from_rgba_unmultiplied(255, 255, 255, 38),
                        Color32::WHITE,
                        Color32::WHITE,
                        18.0,
                    )
                    .on_hover_text(loc("Less like this", "Меньше такого"));
                    if disliked.clicked() {
                        audio.hide_wave_track(track.id);
                    }
                    let liked = hub.liked_ids.contains(&track.id);
                    if icon_btn(
                        ui,
                        "wave_like",
                        if liked { Icon::HeartFilled } else { Icon::Heart },
                        Vec2::splat(36.0),
                        15.0,
                        Color32::from_rgba_unmultiplied(255, 255, 255, 20),
                        Color32::from_rgba_unmultiplied(255, 255, 255, 38),
                        Color32::WHITE,
                        Color32::WHITE,
                        18.0,
                    )
                    .on_hover_text(loc("Like", "Нравится"))
                    .clicked()
                    {
                        hub.toggle_like(track);
                    }
                } else {
                    let from_track = ui
                        .add_enabled_ui(!snap.wave_loading, |ui| {
                            icon_btn(
                                ui,
                                "wave_from_track",
                                Icon::Sparkles,
                                Vec2::splat(36.0),
                                16.0,
                                Color32::from_rgba_unmultiplied(255, 255, 255, 20),
                                Color32::from_rgba_unmultiplied(255, 255, 255, 38),
                                Color32::WHITE,
                                Color32::WHITE,
                                18.0,
                            )
                        })
                        .inner
                        .on_hover_text(loc("Start from this track", "Моя волна из текущего трека"));
                    if from_track.clicked() {
                        audio.start_personal_wave(Some(track.id));
                    }
                }
            }
        });

        ui.add_space(28.0);

        // Borderless monochrome frosted glass pills (zero red neon!).
        let mut filter = snap.wave_filter;
        let mut filter_changed = false;
        let seg_bg = Color32::from_rgba_unmultiplied(255, 255, 255, 14);
        let seg_hover = Color32::from_rgba_unmultiplied(255, 255, 255, 30);
        let seg_active = Color32::from_rgba_unmultiplied(255, 255, 255, 52);

        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
            for ch in rc_core::WaveCharacter::ALL {
                let active = filter.character == ch;
                let lbl = if is_ru { ch.label_ru() } else { ch.label_en() };
                let r = pill_btn(
                    ui,
                    ("wave_char", ch as u8),
                    lbl,
                    None,
                    Vec2::new(0.0, 30.0),
                    if active { seg_active } else { seg_bg },
                    seg_hover,
                    if active { Color32::WHITE } else { Color32::from_rgba_unmultiplied(235, 236, 242, 200) },
                    None,
                    15.0,
                );
                if r.clicked() && !active {
                    filter.character = ch;
                    filter_changed = true;
                }
            }
            ui.add_space(12.0);
            for mood in rc_core::WaveMood::ALL {
                let active = filter.mood == mood;
                let lbl = if is_ru { mood.label_ru() } else { mood.label_en() };
                let r = pill_btn(
                    ui,
                    ("wave_mood", mood as u8),
                    lbl,
                    None,
                    Vec2::new(0.0, 30.0),
                    if active { seg_active } else { seg_bg },
                    seg_hover,
                    if active { Color32::WHITE } else { Color32::from_rgba_unmultiplied(235, 236, 242, 200) },
                    None,
                    15.0,
                );
                if r.clicked() && !active {
                    filter.mood = mood;
                    filter_changed = true;
                }
            }
        });

        if filter_changed {
            audio.set_wave_filter(filter);
        }
    });
}

fn render_home_page(
    ui: &mut Ui,
    hub: &mut DataHub,
    audio: &Arc<AudioEngine>,
    snap: &PlaybackSnapshot,
    images: &mut ImageStore,
    theme: &UiThemeState,
    vis: &PageVisuals,
) {
    let order = if theme.mode == UiMode::CustomGlassStudio {
        theme.studio.section_order.clone()
    } else {
        vec![
            HomeSection::ShelvesAndCharts,
            HomeSection::StreamPreview,
            HomeSection::LikesQuickRow,
            HomeSection::OfflineReady,
        ]
    };

    ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label(txt_bold(tr("home.discover"), 24.0, vis.text_primary));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if hub.loading_home {
                        ui.spinner();
                    }
                    if ui
                        .add_enabled_ui(!hub.loading_home, |ui| {
                            icon_btn(
                                ui,
                                "home_refresh",
                                Icon::Refresh,
                                Vec2::splat(36.0),
                                22.0,
                                Color32::TRANSPARENT,
                                vis.surface_hover,
                                vis.text_secondary,
                                vis.text_primary,
                                6.0,
                            )
                            .on_hover_text(loc("Refresh home shelves", "Обновить подборки"))
                        })
                        .inner
                        .clicked()
                    {
                        hub.refresh_initial_library();
                    }
                });
            });
            ui.add_space(22.0);

            draw_my_wave_banner(ui, hub, audio, snap, vis);
            ui.add_space(20.0);

            // Yandex Music–inspired 3-column Quick Access Liquid Glass tiles (recent likes / history).
            if !vis.is_classic {
                let quick: Vec<Track> = if !hub.history.is_empty() {
                    hub.history.iter().take(6).cloned().collect()
                } else {
                    hub.likes.iter().take(6).cloned().collect()
                };
                if !quick.is_empty() {
                    let avail_w = ui.available_width();
                    let cols = if avail_w >= 860.0 { 3 } else if avail_w >= 540.0 { 2 } else { 1 };
                    let gap = 12.0;
                    let card_w = ((avail_w - gap * (cols as f32 - 1.0)) / cols as f32).max(160.0);
                    let row_h = 64.0;
                    for chunk in quick.chunks(cols) {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = gap;
                            for (cidx, tr) in chunk.iter().enumerate() {
                                let is_cur = snap.current_track.as_ref().map(|t| t.id) == Some(tr.id);
                                let is_play = is_cur && snap.state.is_active();
                                let (rect, resp) = ui.allocate_exact_size(
                                    Vec2::new(card_w, row_h),
                                    Sense::click(),
                                );
                                let hov_t = ui.ctx().animate_bool_responsive(resp.id, resp.hovered());
                                if resp.hovered() {
                                    ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                                }
                                {
                                    let p = ui.painter();
                                    let bg = Color32::from_rgba_unmultiplied(
                                        255,
                                        255,
                                        255,
                                        (16.0 + hov_t * 20.0) as u8,
                                    );
                                    let rim = Color32::from_rgba_unmultiplied(
                                        255,
                                        255,
                                        255,
                                        (26.0 + hov_t * 36.0) as u8,
                                    );
                                    p.rect_filled(rect, CornerRadius::same(16), bg);
                                    p.rect_stroke(
                                        rect,
                                        CornerRadius::same(16),
                                        Stroke::new(1.0, rim),
                                        egui::StrokeKind::Inside,
                                    );
                                }
                                let inner = rect.shrink(8.0);
                                let mut cu = ui.new_child(egui::UiBuilder::new().max_rect(inner));
                                cu.horizontal_centered(|ui| {
                                    draw_artwork(
                                        ui,
                                        images,
                                        tr.small_artwork_url().as_deref(),
                                        48.0,
                                        10.0,
                                        vis.accent,
                                        is_play,
                                    );
                                    ui.add_space(10.0);
                                    let tw = (card_w - 118.0).max(50.0);
                                    ui.allocate_ui_with_layout(
                                        Vec2::new(tw, 38.0),
                                        Layout::top_down(Align::LEFT),
                                        |ui| {
                                            ui.spacing_mut().item_spacing.y = 1.0;
                                            ui.set_max_width(tw);
                                            ui.add(
                                                egui::Label::new(txt_semi(
                                                    &tr.title,
                                                    13.0,
                                                    Color32::WHITE,
                                                ))
                                                .truncate(),
                                            );
                                            ui.add(
                                                egui::Label::new(txt_reg(
                                                    tr.user.display_name(),
                                                    11.5,
                                                    vis.text_secondary,
                                                ))
                                                .truncate(),
                                            );
                                        },
                                    );
                                });
                                if hov_t > 0.05 || is_play {
                                    let bc = Pos2::new(rect.right() - 28.0, rect.center().y);
                                    let alpha = (240.0 * if is_play { 1.0 } else { hov_t }) as u8;
                                    let p = ui.painter();
                                    p.circle_filled(
                                        bc,
                                        16.0,
                                        Color32::from_rgba_unmultiplied(248, 248, 252, alpha),
                                    );
                                    draw_icon(
                                        p,
                                        Rect::from_center_size(bc, Vec2::splat(13.0)),
                                        if is_play { Icon::Pause } else { Icon::Play },
                                        Color32::from_rgb(14, 15, 20),
                                    );
                                }
                                if resp.clicked() {
                                    if is_cur {
                                        audio.toggle_play_pause();
                                    } else {
                                        audio.play_queue(quick.clone(), cidx);
                                    }
                                }
                            }
                        });
                        ui.add_space(gap);
                    }
                    ui.add_space(12.0);
                }
            }

            let mut shown_mix_ids = std::collections::HashSet::<String>::new();
            if !hub.loading_home || !hub.home_shelves.is_empty() {
                let mut mixes = Vec::new();
                for shelf in &hub.home_shelves {
                    let shelf_name = shelf.title.to_lowercase();
                    let is_mix_shelf = shelf_name.contains("mix")
                        || shelf_name.contains("микс")
                        || shelf_name.contains("made for");
                    for playlist in &shelf.playlists {
                        let name = playlist.title.to_lowercase();
                        let is_system_mix = playlist.kind.as_deref() == Some("system-playlist")
                            || playlist
                                .urn
                                .as_deref()
                                .is_some_and(|u| u.contains("system-playlists"));
                        if (is_mix_shelf
                            || is_system_mix
                            || name.contains("mix")
                            || name.contains("микс"))
                            && shown_mix_ids.insert(DataHub::home_playlist_key(playlist))
                        {
                            mixes.push(playlist.clone());
                        }
                    }
                }
                ui.label(txt_bold(loc("SoundCloud mixes", "Миксы SoundCloud"), 18.0, vis.text_primary));
                ui.add_space(10.0);
                if mixes.is_empty() {
                    let empty_msg = if let Some(ref err) = hub.home_error {
                        format!(
                            "{} ({err})",
                            loc("Could not load mixes", "Не удалось загрузить миксы")
                        )
                    } else {
                        loc(
                            "SoundCloud has not returned any mixes.",
                            "SoundCloud пока не вернул миксы.",
                        )
                        .to_string()
                    };
                    ui.label(txt_reg(empty_msg, 12.0, vis.text_secondary));
                } else {
                    draw_borderless_playlist_row(ui, 99001, &mixes, hub, images, vis);
                }
                ui.add_space(24.0);
            }

            if hub.loading_home && hub.home_shelves.is_empty() {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.add_space(8.0);
                    ui.label(txt_reg(
                        loc(
                            "Loading SoundCloud selections…",
                            "Загружаем подборки SoundCloud…",
                        ),
                        13.0,
                        vis.text_secondary,
                    ));
                });
                ui.add_space(16.0);
            }

            for sec in order {
                match sec {
                    HomeSection::ShelvesAndCharts => {
                        let shelves = hub.home_shelves.clone();
                        for (s_idx, shelf) in shelves.iter().enumerate() {
                            let unique_playlists: Vec<Playlist> = shelf
                                .playlists
                                .iter()
                                .filter(|p| !shown_mix_ids.contains(&DataHub::home_playlist_key(p)))
                                .cloned()
                                .collect();
                            if unique_playlists.is_empty() && shelf.tracks.is_empty() {
                                continue;
                            }
                            ui.label(txt_bold(&shelf.title, 18.0, vis.text_primary));
                            if let Some(ref sub) = shelf.subtitle {
                                ui.add_space(2.0);
                                ui.label(txt_reg(sub, 12.0, vis.text_secondary));
                            }
                            ui.add_space(12.0);

                            if !unique_playlists.is_empty() {
                                draw_borderless_playlist_row(
                                    ui,
                                    s_idx,
                                    &unique_playlists,
                                    hub,
                                    images,
                                    vis,
                                );
                                ui.add_space(24.0);
                            }

                            if !shelf.tracks.is_empty() {
                                if vis.is_classic {
                                    // Настоящий Discover на soundcloud.com: чистая горизонтальная полка квадратных плиток без рамок!
                                    draw_borderless_track_row(
                                        ui,
                                        s_idx,
                                        &shelf.tracks,
                                        hub,
                                        audio,
                                        snap,
                                        images,
                                        vis,
                                    );
                                } else {
                                    let preview: Vec<Track> =
                                        shelf.tracks.iter().take(10).cloned().collect();
                                    draw_track_collection(
                                        ui, &preview, hub, audio, snap, images, vis,
                                    );
                                }
                                ui.add_space(26.0);
                            }
                        }
                    }
                    HomeSection::StreamPreview => {
                        if !hub.stream_items.is_empty() {
                            ui.horizontal(|ui| {
                                ui.label(txt_bold("Свежее из подписок", 18.0, vis.text_primary));
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if ui
                                        .add(
                                            egui::Button::new(txt_med(
                                                "Открыть Feed",
                                                12.0,
                                                vis.text_secondary,
                                            ))
                                            .frame(false),
                                        )
                                        .clicked()
                                    {
                                        hub.page = NavPage::Feed;
                                    }
                                });
                            });
                            ui.add_space(12.0);
                            let tracks: Vec<Track> = hub
                                .stream_items
                                .iter()
                                .take(12)
                                .map(|f| f.track.clone())
                                .collect();
                            if vis.is_classic {
                                draw_borderless_track_row(
                                    ui, 901, &tracks, hub, audio, snap, images, vis,
                                );
                            } else {
                                draw_track_collection(
                                    ui,
                                    &tracks[..tracks.len().min(6)],
                                    hub,
                                    audio,
                                    snap,
                                    images,
                                    vis,
                                );
                            }
                            ui.add_space(26.0);
                        }
                    }
                    HomeSection::LikesQuickRow => {
                        if !hub.likes.is_empty() {
                            ui.horizontal(|ui| {
                                ui.label(txt_bold("Твои недавние лайки", 18.0, vis.text_primary));
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if ui
                                        .add(
                                            egui::Button::new(txt_med(
                                                "Все лайки",
                                                12.0,
                                                vis.text_secondary,
                                            ))
                                            .frame(false),
                                        )
                                        .clicked()
                                    {
                                        hub.page = NavPage::Library;
                                        hub.library_tab = LibraryTab::Likes;
                                    }
                                });
                            });
                            ui.add_space(12.0);
                            let liked: Vec<Track> = hub.likes.iter().take(12).cloned().collect();
                            if vis.is_classic {
                                draw_borderless_track_row(
                                    ui, 902, &liked, hub, audio, snap, images, vis,
                                );
                            } else {
                                draw_track_collection(
                                    ui,
                                    &liked[..liked.len().min(6)],
                                    hub,
                                    audio,
                                    snap,
                                    images,
                                    vis,
                                );
                            }
                            ui.add_space(26.0);
                        }
                    }
                    HomeSection::OfflineReady => {
                        if !hub.offline.is_empty() {
                            ui.label(txt_bold("Оффлайн на этом ПК", 18.0, vis.text_primary));
                            ui.add_space(12.0);
                            let off: Vec<Track> = hub
                                .offline
                                .iter()
                                .take(8)
                                .map(|o| o.track.clone())
                                .collect();
                            draw_borderless_track_row(ui, 903, &off, hub, audio, snap, images, vis);
                            ui.add_space(26.0);
                        }
                    }
                }
            }
            ui.add_space(28.0);
        });
}

/// Лента подписок (`Feed` — фильтры репостов/миксов, пагинация `next_href`, оранжево-белая волна, без рекламы).
fn render_feed_page(
    ui: &mut Ui,
    hub: &mut DataHub,
    audio: &Arc<AudioEngine>,
    snap: &PlaybackSnapshot,
    images: &mut ImageStore,
    vis: &PageVisuals,
) {
    ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label(txt_bold(loc("Feed", "Лента"), 24.0, vis.text_primary));
                ui.add_space(8.0);
                ui.label(txt_reg(
                    loc(
                        "Fresh drops & reposts, ad-free",
                        "Новые треки и репосты без рекламы",
                    ),
                    13.0,
                    vis.text_secondary,
                ));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if icon_btn(
                        ui,
                        "feed_ref",
                        Icon::Refresh,
                        Vec2::splat(30.0),
                        15.0,
                        Color32::TRANSPARENT,
                        vis.surface_hover,
                        vis.text_secondary,
                        vis.text_primary,
                        6.0,
                    )
                    .clicked()
                    {
                        hub.load_stream();
                    }
                });
            });

            // Фильтры ленты: Скрыть репосты + Длительность (треки <10 мин / миксы >15 мин)
            ui.add_space(10.0);
            ui.horizontal_wrapped(|ui| {
                let rep_bg = if hub.feed_hide_reposts {
                    Color32::WHITE
                } else {
                    vis.surface_btn
                };
                if pill_btn(
                    ui,
                    "feed_no_rep",
                    loc("Hide Reposts", "Без репостов"),
                    None,
                    Vec2::new(118.0, 28.0),
                    rep_bg,
                    vis.surface_hover,
                    if hub.feed_hide_reposts {
                        contrast_fg(rep_bg)
                    } else {
                        vis.text_primary
                    },
                    None,
                    14.0,
                )
                .clicked()
                {
                    hub.feed_hide_reposts = !hub.feed_hide_reposts;
                    hub.only_reposts = false;
                }
                if ui.selectable_label(hub.only_reposts, loc("Reposts only", "Только репосты")).clicked() {
                    hub.only_reposts = !hub.only_reposts;
                    hub.feed_hide_reposts = false;
                }
                for (df, lbl) in [
                    (FeedDurationFilter::All, loc("All", "Все")),
                    (
                        FeedDurationFilter::TracksUnder10m,
                        loc("Tracks <10m", "Треки <10 мин"),
                    ),
                    (
                        FeedDurationFilter::MixesOver15m,
                        loc("Mixes >15m", "Миксы >15 мин"),
                    ),
                ] {
                    let act = hub.feed_dur_filter == df;
                    let bg = if act { Color32::WHITE } else { vis.surface_btn };
                    if pill_btn(
                        ui,
                        ("feed_df", df as u8),
                        lbl,
                        None,
                        Vec2::new(72.0, 28.0),
                        bg,
                        vis.surface_hover,
                        if act {
                            contrast_fg(bg)
                        } else {
                            vis.text_primary
                        },
                        None,
                        14.0,
                    )
                    .clicked()
                    {
                        hub.feed_dur_filter = df;
                    }
                }
            });
            ui.add_space(16.0);

            if hub.loading_stream && hub.stream_items.is_empty() {
                ui.spinner();
            } else if hub.stream_items.is_empty() {
                ui.label(txt_reg(
                    "В ленте пока пусто — подпишись на артистов через Поиск.",
                    13.5,
                    vis.text_secondary,
                ));
            } else {
                let filtered: Vec<_> = hub
                    .stream_items
                    .iter()
                    .filter(|item| {
                        if (hub.feed_hide_reposts && item.is_repost) || (hub.only_reposts && !item.is_repost) {
                            return false;
                        }
                        let secs = item.track.duration_ms() / 1000;
                        match hub.feed_dur_filter {
                            FeedDurationFilter::All => true,
                            FeedDurationFilter::TracksUnder10m => secs < 600,
                            FeedDurationFilter::MixesOver15m => secs >= 900,
                        }
                    })
                    .cloned()
                    .collect();

                if filtered.is_empty() {
                    ui.label(txt_reg(
                        loc(
                            "No items match active filters.",
                            "По выбранным фильтрам ничего не найдено.",
                        ),
                        13.0,
                        vis.text_secondary,
                    ));
                } else {
                    let tracks: Vec<Track> = filtered.iter().map(|i| i.track.clone()).collect();
                    for (idx, item) in filtered.iter().enumerate() {
                        ui.horizontal(|ui| {
                            let (ir, _) = ui.allocate_exact_size(Vec2::splat(13.0), Sense::hover());
                            draw_icon(
                                ui.painter(),
                                ir,
                                if item.is_repost {
                                    Icon::Repost
                                } else {
                                    Icon::Feed
                                },
                                vis.text_secondary,
                            );
                            ui.label(txt_reg(
                                if item.is_repost {
                                    format!("{} сделал репост", item.actor_name)
                                } else {
                                    format!("{} выложил трек", item.actor_name)
                                },
                                11.5,
                                vis.text_secondary,
                            ));
                        });
                        ui.add_space(6.0);
                        draw_sc_stream_track(
                            ui,
                            &item.track,
                            &tracks,
                            idx,
                            hub,
                            audio,
                            snap,
                            images,
                            vis,
                        );
                        ui.add_space(22.0);
                    }
                }

                if hub.stream_next_href.is_some() {
                    ui.add_space(8.0);
                    ui.vertical_centered(|ui| {
                        if pill_btn(
                            ui,
                            "feed_load_more",
                            if hub.loading_stream {
                                loc("Loading...", "Загружаем...")
                            } else {
                                loc("Load more", "Загрузить ещё")
                            },
                            None,
                            Vec2::new(160.0, 34.0),
                            vis.surface_btn,
                            vis.surface_hover,
                            vis.text_primary,
                            None,
                            17.0,
                        )
                        .clicked()
                        {
                            hub.load_more_stream();
                        }
                    });
                }
            }
            ui.add_space(96.0);
        });
}

