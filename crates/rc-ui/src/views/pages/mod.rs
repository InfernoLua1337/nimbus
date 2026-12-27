mod cards;
mod details;
mod library;

pub use cards::draw_track_collection;
use cards::*;
use details::*;
use library::*;

use crate::fonts::{txt_bold, txt_med, txt_reg, txt_semi};
use crate::i18n::loc;
use crate::icons::{Icon, draw_icon};
use crate::images::ImageStore;
use crate::kit::{circle_play_btn, contrast_fg, icon_btn, pill_btn, sc_search_box};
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

/// Full-bleed Apple Liquid Glass × Yandex Music "Моя волна" hero stage.
/// Bleeds seamlessly edge-to-edge from y = 0 behind the floating top glass tab bar pill.
fn draw_my_wave_banner(
    ui: &mut Ui,
    hub: &mut DataHub,
    audio: &Arc<AudioEngine>,
    snap: &PlaybackSnapshot,
    vis: &PageVisuals,
) {
    let compact = ui.available_width() < 640.0;
    let stage_h = if compact { 408.0 } else { 382.0 };
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), stage_h), Sense::hover());
    if !ui.is_rect_visible(rect) {
        return;
    }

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

    // Calm desaturated studio mist (Apple × Yandex Music Desktop, ZERO neon flashlights!).
    let is_neutral = vis.accent.r().abs_diff(vis.accent.g()) < 16
        && vis.accent.g().abs_diff(vis.accent.b()) < 16;
    let orb_primary = if is_neutral {
        Color32::from_rgb(122, 138, 174)
    } else {
        vis.accent
    };
    let orb_secondary = Color32::from_rgb(94, 98, 128);
    let orb_bg = Color32::from_rgb(14, 15, 20);

    // 1. Edge-to-edge atmospheric fluid shader (corner_radius = 0.0 -> NO boxed card!).
    crate::gpu_glass::paint_my_wave_orb(
        ui.ctx(),
        &painter,
        rect,
        0.0,
        orb_primary,
        orb_secondary,
        orb_bg,
        bass,
        mid,
        like_pulse,
        snap.state.is_active(),
    );

    let is_focused = ui.ctx().input(|i| i.viewport().focused.unwrap_or(true));
    // Only spin continuous frames when actually playing or during the like ripple (stops idle FPS spikes!).
    if live && is_focused && (snap.state.is_active() || like_pulse > 0.01) {
        crate::anim::request_paced_repaint(ui.ctx());
    }

    // Subtle floating Refresh button tucked into top-right below the floating top bar.
    let ref_top = if vis.is_classic { rect.top() + 20.0 } else { rect.top() + 70.0 };
    let ref_rect = Rect::from_min_size(Pos2::new(rect.right() - 56.0, ref_top), Vec2::splat(32.0));
    let mut ref_ui = ui.new_child(egui::UiBuilder::new().max_rect(ref_rect));
    if hub.loading_home {
        ref_ui.spinner();
    } else if ref_ui
        .add_enabled_ui(!hub.loading_home, |ui| {
            icon_btn(
                ui,
                "home_refresh",
                Icon::Refresh,
                Vec2::splat(32.0),
                16.0,
                vis.surface_btn,
                vis.surface_hover,
                vis.text_primary,
                vis.text_primary,
                16.0,
            )
            .on_hover_text(loc("Refresh home shelves", "Обновить подборки"))
        })
        .inner
        .clicked()
    {
        hub.refresh_initial_library();
    }

    // 2. Centered monumental editorial typography + single crisp Play orb + inline controls.
    let top_clear = if vis.is_classic { 28.0 } else { 76.0 };
    let inner = Rect::from_min_max(
        Pos2::new(rect.left() + 28.0, rect.top() + top_clear),
        Pos2::new(rect.right() - 28.0, rect.bottom() - 16.0),
    );
    let mut body = ui.new_child(egui::UiBuilder::new().max_rect(inner));
    let wave_playing = snap.personal_wave && snap.state.is_active();
    let is_ru = crate::i18n::is_russian();

    body.vertical_centered(|ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        let title_sz = if compact { 40.0 } else { 52.0 };
        ui.label(txt_bold(loc("My Wave", "Моя волна"), title_sz, vis.text_primary));
        ui.add_space(6.0);
        let subtitle = if snap.personal_wave {
            format!(
                "{} · {} · {}",
                if is_ru {
                    snap.wave_filter.character.label_ru()
                } else {
                    snap.wave_filter.character.label_en()
                },
                if is_ru {
                    snap.wave_filter.mood.label_ru()
                } else {
                    snap.wave_filter.mood.label_en()
                },
                if is_ru {
                    snap.wave_filter.language.label_ru()
                } else {
                    snap.wave_filter.language.label_en()
                }
            )
        } else {
            loc(
                "Endless flow shaped by your likes and playlists",
                "Бесконечный поток из твоих лайков и плейлистов",
            )
            .to_string()
        };
        ui.label(txt_reg(subtitle, 14.0, vis.text_secondary));

        ui.add_space(22.0);

        // Single primary CTA (60px circle) flanked cleanly by labeled/clear secondary controls.
        let play_row_w = if snap.current_track.as_ref().is_some_and(|t| !t.is_local()) {
            if snap.personal_wave { 156.0 } else { 190.0 }
        } else {
            60.0
        };
        ui.allocate_ui_with_layout(
            Vec2::new(play_row_w, 60.0),
            Layout::left_to_right(Align::Center),
            |ui| {
                ui.spacing_mut().item_spacing.x = 12.0;
                if let Some(track) = snap.current_track.as_ref().filter(|t| !t.is_local()) {
                    if snap.personal_wave {
                        let disliked = icon_btn(
                            ui,
                            "wave_less",
                            Icon::Close,
                            Vec2::splat(36.0),
                            15.0,
                            Color32::from_rgba_unmultiplied(255, 255, 255, 18),
                            Color32::from_rgba_unmultiplied(255, 255, 255, 36),
                            Color32::from_rgba_unmultiplied(240, 242, 248, 225),
                            Color32::WHITE,
                            18.0,
                        )
                        .on_hover_text(loc("Less like this", "Меньше такого"));
                        if disliked.clicked() {
                            audio.hide_wave_track(track.id);
                        }
                    }
                }
                let play_c = Pos2::new(ui.cursor().left() + 30.0, ui.cursor().top() + 30.0);
                if wave_playing && live {
                    let pulse = (ui.input(|i| i.time) as f32 * 2.2).sin() * 0.5 + 0.5;
                    let halo_r = 34.0 + bass * 10.0 + pulse * 4.0;
                    ui.painter().circle_stroke(
                        play_c,
                        halo_r,
                        Stroke::new(
                            1.4,
                            Color32::from_rgba_unmultiplied(245, 247, 255, (32.0 + bass * 64.0) as u8),
                        ),
                    );
                }
                let play_r = ui
                    .add_enabled_ui(!snap.wave_loading, |ui| {
                        circle_play_btn(
                            ui,
                            "my_wave_play",
                            wave_playing,
                            60.0,
                            Color32::from_rgb(246, 246, 248),
                            Color32::from_rgb(13, 14, 18),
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
                if let Some(track) = snap.current_track.as_ref().filter(|t| !t.is_local()) {
                    if snap.personal_wave {
                        let liked = hub.liked_ids.contains(&track.id);
                        if icon_btn(
                            ui,
                            "wave_like",
                            if liked { Icon::HeartFilled } else { Icon::Heart },
                            Vec2::splat(36.0),
                            15.0,
                            Color32::from_rgba_unmultiplied(255, 255, 255, 18),
                            Color32::from_rgba_unmultiplied(255, 255, 255, 36),
                            if liked { Color32::from_rgb(255, 55, 95) } else { Color32::WHITE },
                            if liked { Color32::from_rgb(255, 78, 114) } else { Color32::WHITE },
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
                                pill_btn(
                                    ui,
                                    "wave_from_track",
                                    loc("From track", "От трека"),
                                    Some(Icon::Sparkles),
                                    Vec2::new(112.0, 36.0),
                                    vis.surface_btn,
                                    vis.surface_hover,
                                    vis.text_primary,
                                    None,
                                    18.0,
                                )
                            })
                            .inner
                            .on_hover_text(loc("Start My Wave seeded from the currently playing track", "Запустить Мою волну от текущего трека"));
                        if from_track.clicked() {
                            audio.start_personal_wave(Some(track.id));
                        }
                    }
                }
            },
        );
        if snap.wave_loading {
            ui.add_space(6.0);
            ui.spinner();
        }

        ui.add_space(24.0);

        // Centered dynamically-measured gliding pill controls: Character + Mood + Language (Все / RU / EN)!
        let mut filter = snap.wave_filter;
        let mut filter_changed = false;
        let char_labels: Vec<&str> = rc_core::WaveCharacter::ALL
            .iter()
            .map(|c| if is_ru { c.label_ru() } else { c.label_en() })
            .collect();
        let mood_labels: Vec<&str> = rc_core::WaveMood::ALL
            .iter()
            .map(|m| if is_ru { m.label_ru() } else { m.label_en() })
            .collect();
        let lang_labels: Vec<&str> = rc_core::WaveLanguage::ALL
            .iter()
            .map(|l| if is_ru { l.label_ru() } else { l.label_en() })
            .collect();
        let char_active = rc_core::WaveCharacter::ALL.iter().position(|c| *c == filter.character);
        let mood_active = rc_core::WaveMood::ALL.iter().position(|m| *m == filter.mood);
        let lang_active = rc_core::WaveLanguage::ALL.iter().position(|l| *l == filter.language);

        let measure_bar = |ui: &Ui, lbls: &[&str]| -> f32 {
            let mut sum = 6.0_f32;
            for &l in lbls {
                let g = ui.painter().layout_no_wrap(l.to_string(), crate::fonts::font_semibold(13.0), vis.text_primary);
                sum += g.size().x + 24.0;
            }
            sum.ceil()
        };
        let char_w = measure_bar(ui, &char_labels);
        let mood_w = measure_bar(ui, &mood_labels);
        let lang_w = measure_bar(ui, &lang_labels);
        let gap_bar = 12.0_f32;
        let seg_h = 36.0_f32;
        let single_row_w = char_w + gap_bar + mood_w + gap_bar + lang_w;
        let anim_on = !hub.prefs.performance_profile.is_lite();
        let is_light = ui.ctx().data(|d| d.get_temp::<bool>(egui::Id::unique("rc_is_light_theme"))).unwrap_or(false);
        let pill_track_bg = if is_light {
            Color32::from_rgba_unmultiplied(15, 23, 42, 16)
        } else {
            Color32::from_rgba_unmultiplied(255, 255, 255, 16)
        };
        let pill_drop_bg = if is_light {
            Color32::from_rgba_unmultiplied(255, 255, 255, 224)
        } else {
            Color32::from_rgba_unmultiplied(255, 255, 255, 44)
        };
        let pill_rim = if is_light {
            Color32::from_rgba_unmultiplied(15, 23, 42, 22)
        } else {
            Color32::from_rgba_unmultiplied(255, 255, 255, 24)
        };

        let draw_group = |ui: &mut Ui, id: &str, rect: Rect, lbls: &[&str], active: Option<usize>| -> Option<usize> {
            ui.painter().rect_filled(rect, CornerRadius::same((seg_h * 0.5) as u8), pill_track_bg);
            ui.painter().rect_stroke(
                rect,
                CornerRadius::same((seg_h * 0.5) as u8),
                Stroke::new(0.8, pill_rim),
                egui::StrokeKind::Inside,
            );
            crate::kit::liquid_sliding_pill_bar(
                ui,
                id,
                rect.shrink2(Vec2::new(3.0, 3.0)),
                lbls,
                active,
                13.0,
                pill_drop_bg,
                vis.text_primary,
                vis.text_secondary,
                anim_on,
            )
            .0
        };

        if inner.width() >= single_row_w + 8.0 {
            let row_rect = ui.allocate_exact_size(Vec2::new(single_row_w, seg_h), Sense::hover()).0;
            let cr = Rect::from_min_size(row_rect.min, Vec2::new(char_w, seg_h));
            let mr = Rect::from_min_size(Pos2::new(cr.right() + gap_bar, row_rect.top()), Vec2::new(mood_w, seg_h));
            let lr = Rect::from_min_size(Pos2::new(mr.right() + gap_bar, row_rect.top()), Vec2::new(lang_w, seg_h));
            if let Some(i) = draw_group(ui, "wave_char_slide", cr, &char_labels, char_active) && char_active != Some(i) {
                filter.character = rc_core::WaveCharacter::ALL[i];
                filter_changed = true;
            }
            if let Some(i) = draw_group(ui, "wave_mood_slide", mr, &mood_labels, mood_active) && mood_active != Some(i) {
                filter.mood = rc_core::WaveMood::ALL[i];
                filter_changed = true;
            }
            if let Some(i) = draw_group(ui, "wave_lang_slide", lr, &lang_labels, lang_active) && lang_active != Some(i) {
                filter.language = rc_core::WaveLanguage::ALL[i];
                filter_changed = true;
            }
        } else {
            // Compact/narrow fallback: wrap cleanly into 2 rows — NEVER drop Mood!
            let top_w = (char_w + gap_bar + lang_w).min(inner.width());
            let top_r = ui.allocate_exact_size(Vec2::new(top_w, seg_h), Sense::hover()).0;
            let cr = Rect::from_min_size(top_r.min, Vec2::new((top_w - lang_w - gap_bar).max(120.0), seg_h));
            let lr = Rect::from_min_size(Pos2::new(cr.right() + gap_bar, top_r.top()), Vec2::new(lang_w, seg_h));
            if let Some(i) = draw_group(ui, "wave_char_slide", cr, &char_labels, char_active) && char_active != Some(i) {
                filter.character = rc_core::WaveCharacter::ALL[i];
                filter_changed = true;
            }
            if let Some(i) = draw_group(ui, "wave_lang_slide", lr, &lang_labels, lang_active) && lang_active != Some(i) {
                filter.language = rc_core::WaveLanguage::ALL[i];
                filter_changed = true;
            }
            ui.add_space(8.0);
            let mr = ui.allocate_exact_size(Vec2::new(mood_w.min(inner.width()), seg_h), Sense::hover()).0;
            if let Some(i) = draw_group(ui, "wave_mood_slide", mr, &mood_labels, mood_active) && mood_active != Some(i) {
                filter.mood = rc_core::WaveMood::ALL[i];
                filter_changed = true;
            }
        }

        if filter_changed {
            audio.set_wave_filter(filter);
        }

        // Centered Plexamp-inspired one-tap "Wave Recipe" chips for instant vibe steering.
        ui.add_space(12.0);
        let recipes: [(&str, rc_core::WaveCharacter, rc_core::WaveMood, rc_core::WaveLanguage); 4] = [
            (
                loc("Night Drive", "Ночная трасса"),
                rc_core::WaveCharacter::Balanced,
                rc_core::WaveMood::Calm,
                rc_core::WaveLanguage::All,
            ),
            (
                loc("Deep Focus", "Фокус"),
                rc_core::WaveCharacter::Discovery,
                rc_core::WaveMood::Calm,
                rc_core::WaveLanguage::English,
            ),
            (
                loc("High Energy", "Бодрый драйв"),
                rc_core::WaveCharacter::Balanced,
                rc_core::WaveMood::Energetic,
                rc_core::WaveLanguage::All,
            ),
            (
                loc("Comfort Mix", "Любимый вайб"),
                rc_core::WaveCharacter::Favorite,
                rc_core::WaveMood::Happy,
                rc_core::WaveLanguage::Russian,
            ),
        ];
        let recipe_gap = 8.0_f32;
        let recipe_w: f32 = recipes
            .iter()
            .map(|(lbl, _, _, _)| {
                let g = ui.painter().layout_no_wrap(
                    (*lbl).to_string(),
                    crate::fonts::font_medium(12.0),
                    vis.text_primary,
                );
                (g.size().x + 26.0).max(78.0)
            })
            .sum::<f32>()
            + recipe_gap * (recipes.len() as f32 - 1.0);
        let draw_recipes = |ui: &mut Ui| {
            ui.spacing_mut().item_spacing = Vec2::new(recipe_gap, 6.0);
            for (idx, (label, ch, md, lg)) in recipes.iter().enumerate() {
                let active = filter.character == *ch && filter.mood == *md && filter.language == *lg;
                let bg = if active {
                    Color32::from_rgba_unmultiplied(
                        vis.text_primary.r(),
                        vis.text_primary.g(),
                        vis.text_primary.b(),
                        if is_light { 28 } else { 42 },
                    )
                } else {
                    Color32::from_rgba_unmultiplied(
                        vis.text_primary.r(),
                        vis.text_primary.g(),
                        vis.text_primary.b(),
                        if is_light { 10 } else { 15 },
                    )
                };
                if crate::kit::pill_btn(
                    ui,
                    ("wave_recipe_chip", idx),
                    label,
                    None,
                    Vec2::new(0.0, 28.0),
                    bg,
                    Color32::from_rgba_unmultiplied(
                        vis.text_primary.r(),
                        vis.text_primary.g(),
                        vis.text_primary.b(),
                        if is_light { 36 } else { 52 },
                    ),
                    if active { vis.text_primary } else { vis.text_secondary },
                    Some(Color32::from_rgba_unmultiplied(
                        vis.text_primary.r(),
                        vis.text_primary.g(),
                        vis.text_primary.b(),
                        if active { 48 } else { 20 },
                    )),
                    14.0,
                )
                .clicked()
                {
                    filter.character = *ch;
                    filter.mood = *md;
                    filter.language = *lg;
                    audio.set_wave_filter(filter);
                }
            }
        };
        if inner.width() >= recipe_w + 16.0 {
            ui.allocate_ui_with_layout(
                Vec2::new(recipe_w, 28.0),
                Layout::left_to_right(Align::Center),
                draw_recipes,
            );
        } else {
            ui.horizontal_wrapped(draw_recipes);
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
            // Open DIRECTLY into the live edge-to-edge "Моя волна" stage (zero redundant heading!).
            draw_my_wave_banner(ui, hub, audio, snap, vis);

            Frame::new()
                .inner_margin(Margin::symmetric(28, 0))
                .show(ui, |ui| {
            ui.add_space(12.0);

            // "Далее в волне" (Up Next queue preview) so the user can see & jump to upcoming Wave tracks!
            if !vis.is_classic && snap.personal_wave && snap.queue.len() > snap.queue_index + 1 {
                let next_start = snap.queue_index + 1;
                let upcoming: Vec<(usize, Track)> = snap
                    .queue
                    .iter()
                    .enumerate()
                    .skip(next_start)
                    .take(6)
                    .map(|(i, t)| (i, t.clone()))
                    .collect();
                if !upcoming.is_empty() {
                    ui.horizontal(|ui| {
                        ui.label(txt_semi(
                            loc("Up next in Wave", "Далее в волне"),
                            14.5,
                            vis.text_primary,
                        ));
                        ui.add_space(6.0);
                        ui.label(txt_reg(
                            format!("{} {}", snap.queue.len() - next_start, loc("queued", "в очереди")),
                            12.0,
                            vis.text_secondary,
                        ));
                    });
                    ui.add_space(8.0);
                    ScrollArea::horizontal()
                        .id_salt("wave_up_next_row")
                        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded)
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 10.0;
                                for (q_idx, tr) in &upcoming {
                                    let (rect, resp) = ui.allocate_exact_size(
                                        Vec2::new(224.0, 56.0),
                                        Sense::click(),
                                    );
                                    let ht = ui.ctx().animate_bool_responsive(
                                        resp.id,
                                        resp.hovered(),
                                    );
                                    if resp.hovered() {
                                        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                                    }
                                    ui.painter().rect_filled(
                                        rect,
                                        CornerRadius::same(12),
                                        Color32::from_rgba_unmultiplied(
                                            vis.text_primary.r(),
                                            vis.text_primary.g(),
                                            vis.text_primary.b(),
                                            (10.0 + ht * 16.0) as u8,
                                        ),
                                    );
                                    let mut cu = ui.new_child(
                                        egui::UiBuilder::new().max_rect(rect.shrink(7.0)),
                                    );
                                    cu.horizontal_centered(|ui| {
                                        crate::widgets::draw_artwork_zoomed(
                                            ui,
                                            images,
                                            tr.small_artwork_url().as_deref(),
                                            42.0,
                                            8.0,
                                            vis.accent,
                                            false,
                                            1.0 + ht * 0.08,
                                        );
                                        ui.add_space(8.0);
                                        let tw = 152.0;
                                        ui.allocate_ui_with_layout(
                                            Vec2::new(tw, 36.0),
                                            Layout::top_down(Align::LEFT),
                                            |ui| {
                                                ui.spacing_mut().item_spacing.y = 2.0;
                                                ui.set_max_width(tw);
                                                ui.add(
                                                    egui::Label::new(txt_semi(
                                                        &tr.title,
                                                        12.5,
                                                        vis.text_primary,
                                                    ))
                                                    .truncate(),
                                                );
                                                ui.add(
                                                    egui::Label::new(txt_reg(
                                                        tr.user.display_name(),
                                                        11.0,
                                                        vis.text_secondary,
                                                    ))
                                                    .truncate(),
                                                );
                                            },
                                        );
                                    });
                                    if resp.clicked() {
                                        audio.play_queue(snap.queue.as_ref().clone(), *q_idx);
                                    }
                                }
                            });
                            ui.add_space(8.0);
                        });
                    ui.add_space(16.0);
                }
            }

            // Borderless Yandex Music–inspired 3-column Quick Access tiles (zero wireframe borders!).
            if !vis.is_classic {
                let quick: Vec<Track> = if !hub.history.is_empty() {
                    hub.history.iter().take(6).cloned().collect()
                } else {
                    hub.likes.iter().take(6).cloned().collect()
                };
                if !quick.is_empty() {
                    let avail_w = ui.available_width();
                    let cols = if avail_w >= 860.0 { 3 } else if avail_w >= 540.0 { 2 } else { 1 };
                    let gap = 14.0;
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
                                    if hov_t > 0.02 {
                                        p.add(egui::epaint::Shadow {
                                            offset: [0, 8],
                                            blur: 18,
                                            spread: 0,
                                            color: Color32::from_rgba_unmultiplied(0, 0, 0, (48.0 * hov_t) as u8),
                                        }.as_shape(rect, CornerRadius::same(12)));
                                    }
                                    let bg = Color32::from_rgba_unmultiplied(
                                        vis.text_primary.r(),
                                        vis.text_primary.g(),
                                        vis.text_primary.b(),
                                        (12.0 + hov_t * 16.0) as u8,
                                    );
                                    p.rect_filled(rect, CornerRadius::same(12), bg);
                                }
                                let inner = rect.shrink(8.0);
                                let mut cu = ui.new_child(egui::UiBuilder::new().max_rect(inner));
                                cu.horizontal_centered(|ui| {
                                    crate::widgets::draw_artwork_zoomed(
                                        ui,
                                        images,
                                        tr.small_artwork_url().as_deref(),
                                        48.0,
                                        8.0,
                                        vis.accent,
                                        is_play,
                                        1.0 + hov_t * 0.09,
                                    );
                                    ui.add_space(10.0);
                                    let tw = (card_w - 118.0).max(50.0);
                                    ui.allocate_ui_with_layout(
                                        Vec2::new(tw, 38.0),
                                        Layout::top_down(Align::LEFT),
                                        |ui| {
                                            ui.spacing_mut().item_spacing.y = 2.0;
                                            ui.set_max_width(tw);
                                            ui.add(
                                                egui::Label::new(txt_semi(
                                                    &tr.title,
                                                    13.5,
                                                    vis.text_primary,
                                                ))
                                                .truncate(),
                                            );
                                            ui.add(
                                                egui::Label::new(txt_reg(
                                                    tr.user.display_name(),
                                                    12.5,
                                                    vis.text_secondary,
                                                ))
                                                .truncate(),
                                            );
                                        },
                                    );
                                });
                                if hov_t > 0.03 || is_play {
                                    let vis_t = if is_play { 1.0 } else { hov_t };
                                    let bc = Pos2::new(rect.right() - 28.0, rect.center().y);
                                    let r = 16.0 * (0.70 + 0.30 * vis_t);
                                    let alpha = (245.0 * vis_t) as u8;
                                    let p = ui.painter();
                                    p.circle_filled(
                                        bc + Vec2::new(0.0, 2.0),
                                        r + 1.0,
                                        Color32::from_rgba_unmultiplied(0, 0, 0, (70.0 * vis_t) as u8),
                                    );
                                    p.circle_filled(
                                        bc,
                                        r,
                                        Color32::from_rgba_unmultiplied(248, 248, 252, alpha),
                                    );
                                    draw_icon(
                                        p,
                                        Rect::from_center_size(bc, Vec2::splat(13.0 * (0.70 + 0.30 * vis_t))),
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
                                    ui.push_id(("home_shelf_tracks", s_idx), |ui| {
                                        draw_track_collection(
                                            ui, &preview, hub, audio, snap, images, vis,
                                        );
                                    });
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
                                ui.push_id("home_stream_preview", |ui| {
                                    draw_track_collection(
                                        ui,
                                        &tracks[..tracks.len().min(6)],
                                        hub,
                                        audio,
                                        snap,
                                        images,
                                        vis,
                                    );
                                });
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
                                ui.push_id("home_likes_quick", |ui| {
                                    draw_track_collection(
                                        ui,
                                        &liked[..liked.len().min(6)],
                                        hub,
                                        audio,
                                        snap,
                                        images,
                                        vis,
                                    );
                                });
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
            ui.add_space(120.0);
            });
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

            // Cohesive smoked-glass sliding filter pills (zero raw selectable_label or bright white clash!)
            ui.add_space(10.0);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 12.0;
                let rep_labels = [
                    loc("All", "Все"),
                    loc("No reposts", "Без репостов"),
                    loc("Reposts only", "Только репосты"),
                ];
                let rep_cur = if hub.feed_hide_reposts {
                    1
                } else if hub.only_reposts {
                    2
                } else {
                    0
                };
                let rep_r = ui.allocate_exact_size(Vec2::new(296.0, 34.0), Sense::hover()).0;
                ui.painter().rect_filled(
                    rep_r,
                    CornerRadius::same(17),
                    vis.surface_btn,
                );
                let (rc, _) = crate::kit::liquid_sliding_pill_bar(
                    ui,
                    "feed_rep_slide",
                    rep_r.shrink2(Vec2::new(3.0, 3.0)),
                    &rep_labels,
                    Some(rep_cur),
                    13.0,
                    vis.surface_hover,
                    vis.text_primary,
                    vis.text_secondary,
                    true,
                );
                if let Some(i) = rc {
                    hub.feed_hide_reposts = i == 1;
                    hub.only_reposts = i == 2;
                }

                let durs = [
                    FeedDurationFilter::All,
                    FeedDurationFilter::TracksUnder10m,
                    FeedDurationFilter::MixesOver15m,
                ];
                let dur_labels = [
                    loc("All length", "Любая длина"),
                    loc("< 10 min", "< 10 мин"),
                    loc("Mixes 15m+", "Миксы 15м+"),
                ];
                let dur_cur = durs.iter().position(|d| *d == hub.feed_dur_filter);
                let dur_r = ui.allocate_exact_size(Vec2::new(284.0, 34.0), Sense::hover()).0;
                ui.painter().rect_filled(
                    dur_r,
                    CornerRadius::same(17),
                    vis.surface_btn,
                );
                let (dc, _) = crate::kit::liquid_sliding_pill_bar(
                    ui,
                    "feed_dur_slide",
                    dur_r.shrink2(Vec2::new(3.0, 3.0)),
                    &dur_labels,
                    dur_cur,
                    13.0,
                    vis.surface_hover,
                    vis.text_primary,
                    vis.text_secondary,
                    true,
                );
                if let Some(i) = dc {
                    hub.feed_dur_filter = durs[i];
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
            ui.add_space(120.0);
        });
}

