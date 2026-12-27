use crate::fonts::{txt_med, txt_reg, txt_semi};
use crate::i18n::loc;
use crate::state::{DataHub, NavPage, PerformanceProfile};
use crate::theme::{ClassicVariant, UiMode, UiThemeState};
use egui::{
    Align, Align2, Area, Color32, Context, CornerRadius, CursorIcon, Frame, Id, Key, Layout,
    Margin, Order, ScrollArea, Sense, Stroke, TextEdit, Vec2,
};
use rc_audio::DspPreset;
use rc_core::Track;

#[derive(Default)]
pub struct CommandPaletteState {
    pub open: bool,
    pub query: String,
    pub selected: usize,
    pub just_opened: bool,
}

impl CommandPaletteState {
    pub fn toggle(&mut self) {
        self.open = !self.open;
        if self.open {
            self.query.clear();
            self.selected = 0;
            self.just_opened = true;
        }
    }
}

#[derive(Clone)]
#[allow(clippy::large_enum_variant)]
pub enum PaletteCommand {
    PlayPause,
    NextTrack,
    PrevTrack,
    SetProfile(PerformanceProfile),
    ApplyDspPreset(DspPreset),
    ToggleDetachCapsule,
    ToggleDynamicIsland,
    ToggleWidgetsGhost,
    ToggleMiniPlayer,
    ToggleGameMode,
    ToggleDspDrawer,
    ClearRamCache,
    SetLoopA,
    SetLoopB,
    ClearAbLoop,
    Navigate(NavPage),
    SwitchThemeClassic(ClassicVariant),
    SwitchStudioPreset(usize),
    PlayTrack(Track),
    SearchSoundCloud(String),
}

struct PaletteEntry {
    title: String,
    subtitle: Option<String>,
    duration_str: Option<String>,
    artwork_url: Option<String>,
    category: &'static str,
    cmd: PaletteCommand,
}

fn fmt_dur_ms(ms: u64) -> String {
    let s = ms / 1000;
    format!("{}:{:02}", s / 60, s % 60)
}

pub fn render_command_palette(
    ctx: &Context,
    st: &mut CommandPaletteState,
    hub: &mut DataHub,
    images: &mut crate::images::ImageStore,
    theme: &UiThemeState,
    accent: Color32,
) -> Option<PaletteCommand> {
    let anim_t = ctx.animate_bool_with_time(Id::unique("cmd_pal_anim"), st.open, 0.16);
    if !st.open && anim_t <= 0.01 {
        return None;
    }
    let ease = 1.0 - (1.0 - anim_t).powi(3);
    let alpha = ease.clamp(0.0, 1.0);
    let slide_y = (1.0 - ease) * -18.0;

    if st.open && ctx.input(|i| i.key_pressed(Key::Escape)) {
        st.open = false;
    }

    let raw_q = st.query.trim().to_string();
    let q = raw_q.to_lowercase();
    let mut entries: Vec<PaletteEntry> = Vec::new();

    // Trigger debounced live SoundCloud search while typing inside Ctrl+K (never show duplicate old popup!).
    if st.open {
        hub.show_search_preview = false;
        if raw_q.chars().count() >= 2 && hub.search_query != raw_q {
            hub.search_query = raw_q.clone();
            hub.notify_search_edited();
            hub.show_search_preview = false;
        }
    }

    // Show real tracks FIRST (live SoundCloud results + local Likes/History/Reels) with cover + duration!
    if q.chars().count() >= 2 {
        let mut seen = std::collections::HashSet::new();
        for tr in hub
            .live_search_results
            .tracks
            .iter()
            .take(12)
            .chain(hub.likes.iter().take(400))
            .chain(hub.history.iter())
            .chain(hub.reels_tracks.iter())
        {
            if !seen.insert(tr.id) {
                continue;
            }
            let matches_local = tr.title.to_lowercase().contains(&q)
                || tr.user.display_name().to_lowercase().contains(&q);
            let is_live = hub.live_search_results.tracks.iter().any(|lt| lt.id == tr.id);
            if matches_local || is_live {
                entries.push(PaletteEntry {
                    title: tr.title.clone(),
                    subtitle: Some(tr.user.display_name().to_string()),
                    duration_str: (tr.duration > 0).then(|| fmt_dur_ms(tr.duration)),
                    artwork_url: tr.best_artwork_url(),
                    category: loc("Track", "Трек"),
                    cmd: PaletteCommand::PlayTrack(tr.clone()),
                });
                if entries.len() >= 18 {
                    break;
                }
            }
        }
        entries.push(PaletteEntry {
            title: format!(
                "{} «{}»",
                loc("All SoundCloud results for", "Все результаты в SoundCloud:"),
                raw_q
            ),
            subtitle: None,
            duration_str: None,
            artwork_url: None,
            category: loc("Search", "Поиск"),
            cmd: PaletteCommand::SearchSoundCloud(raw_q.clone()),
        });
    }

    entries.extend(build_static_entries(theme));

    let filtered: Vec<PaletteEntry> = if q.is_empty() {
        entries.into_iter().take(18).collect()
    } else {
        entries
            .into_iter()
            .filter(|e| {
                e.subtitle.is_some()
                    || matches!(e.cmd, PaletteCommand::SearchSoundCloud(_))
                    || e.title.to_lowercase().contains(&q)
                    || e.category.to_lowercase().contains(&q)
            })
            .take(24)
            .collect()
    };

    if filtered.is_empty() {
        st.selected = 0;
    } else if st.selected >= filtered.len() {
        st.selected = filtered.len() - 1;
    }

    let mut chosen: Option<PaletteCommand> = None;
    if st.open {
        ctx.input(|i| {
            if i.key_pressed(Key::ArrowDown) && !filtered.is_empty() {
                st.selected = (st.selected + 1) % filtered.len();
            }
            if i.key_pressed(Key::ArrowUp) && !filtered.is_empty() {
                st.selected = if st.selected == 0 {
                    filtered.len() - 1
                } else {
                    st.selected - 1
                };
            }
            if i.key_pressed(Key::Enter) && !filtered.is_empty() {
                chosen = Some(filtered[st.selected].cmd.clone());
            }
        });
    }

    // Dim backdrop with smooth fade
    let screen = ctx.content_rect();
    Area::new(Id::unique("cmd_palette_backdrop"))
        .order(Order::Foreground)
        .fixed_pos(screen.min)
        .show(ctx, |ui| {
            let r = ui.allocate_rect(screen, if st.open { Sense::click() } else { Sense::hover() });
            ui.painter()
                .rect_filled(screen, 0.0, Color32::from_rgba_unmultiplied(6, 7, 10, (165.0 * alpha) as u8));
            if st.open && r.clicked() {
                st.open = false;
            }
        });

    Area::new(Id::unique("cmd_palette_box"))
        .order(Order::Foreground)
        .anchor(Align2::CENTER_TOP, Vec2::new(0.0, 92.0 + slide_y))
        .show(ctx, |ui| {
            ui.multiply_opacity(alpha);
            let pw = 600.0_f32.min(screen.width() - 40.0);
            let gpu_on = ctx
                .data(|d| d.get_temp::<bool>(Id::unique("rc_glass_gpu_active")))
                .unwrap_or(false);
            let sz_id = Id::unique("rc_cmd_pal_measured_h");
            let prev_h = ctx
                .data(|d| d.get_temp::<f32>(sz_id))
                .unwrap_or(400.0)
                .clamp(90.0, (screen.height() - 140.0).max(160.0));
            let pal_rect = egui::Rect::from_min_size(ui.cursor().min, Vec2::new(pw + 28.0, prev_h));
            ui.painter().add(egui::epaint::Shadow {
                offset: [0, 14],
                blur: 32,
                spread: 0,
                color: Color32::from_rgba_unmultiplied(0, 0, 0, (120.0 * alpha) as u8),
            }.as_shape(pal_rect, CornerRadius::same(18)));
            crate::gpu_glass::paint_liquid_glass_rect(
                ctx,
                ui.painter(),
                pal_rect,
                crate::gpu_glass::LiquidGlassParams::obsidian_panel(
                    0x00A1_7A0E_0050,
                    18.0,
                    accent,
                    0.68 * alpha,
                ),
            );
            let fr_resp = Frame::new()
                .fill(if gpu_on {
                    Color32::TRANSPARENT
                } else {
                    Color32::from_rgba_unmultiplied(16, 17, 23, (246.0 * alpha) as u8)
                })
                .stroke(if gpu_on {
                    Stroke::NONE
                } else {
                    Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 255, 255, (24.0 * alpha) as u8))
                })
                .corner_radius(CornerRadius::same(18))
                .inner_margin(Margin::same(14))
                .show(ui, |ui| {
                    ui.set_width(pw);
                    ui.horizontal(|ui| {
                        let (sr, _) = ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
                        crate::icons::draw_icon(ui.painter(), sr, crate::icons::Icon::Search, accent);
                        ui.add_space(6.0);
                        let te = ui.add(
                            TextEdit::singleline(&mut st.query)
                                .hint_text(loc(
                                    "Search tracks, SoundCloud, EQ, commands… (Esc to close)",
                                    "Поиск треков, SoundCloud, EQ, команд… (Esc — закрыть)",
                                ))
                                .frame(Frame::NONE)
                                .desired_width(ui.available_width() - 12.0),
                        );
                        if st.just_opened && st.open {
                            te.request_focus();
                            st.just_opened = false;
                        }
                    });

                    ui.add_space(8.0);
                    ui.separator();
                    ui.add_space(6.0);

                    ScrollArea::vertical().max_height(340.0).show(ui, |ui| {
                        if filtered.is_empty() {
                            ui.vertical_centered(|ui| {
                                ui.add_space(16.0);
                                ui.label(txt_reg(
                                    loc("Nothing matched", "Ничего не найдено"),
                                    13.0,
                                    Color32::from_rgb(148, 154, 168),
                                ));
                                ui.add_space(16.0);
                            });
                        }
                        for (idx, item) in filtered.iter().enumerate() {
                            let active = idx == st.selected;
                            let bg = if active {
                                Color32::from_rgba_unmultiplied(
                                    accent.r(),
                                    accent.g(),
                                    accent.b(),
                                    36,
                                )
                            } else {
                                Color32::TRANSPARENT
                            };
                            let resp = Frame::new()
                                .fill(bg)
                                .corner_radius(CornerRadius::same(8))
                                .inner_margin(Margin::symmetric(10, 7))
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    ui.horizontal(|ui| {
                                        if item.subtitle.is_some() {
                                            crate::widgets::draw_artwork(
                                                ui,
                                                images,
                                                item.artwork_url.as_deref(),
                                                36.0,
                                                7.0,
                                                accent,
                                                false,
                                            );
                                            ui.add_space(10.0);
                                            ui.vertical(|ui| {
                                                ui.spacing_mut().item_spacing.y = 1.0;
                                                ui.add(
                                                    egui::Label::new(txt_semi(&item.title, 13.0, Color32::WHITE))
                                                        .truncate(),
                                                );
                                                if let Some(ref sub) = item.subtitle {
                                                    ui.add(
                                                        egui::Label::new(txt_reg(
                                                            sub,
                                                            11.5,
                                                            Color32::from_rgb(154, 160, 176),
                                                        ))
                                                        .truncate(),
                                                    );
                                                }
                                            });
                                        } else {
                                            ui.label(txt_semi(&item.title, 13.0, Color32::WHITE));
                                        }
                                        ui.with_layout(
                                            Layout::right_to_left(Align::Center),
                                            |ui| {
                                                if let Some(ref dur) = item.duration_str {
                                                    ui.label(txt_med(
                                                        dur,
                                                        11.5,
                                                        Color32::from_rgb(168, 174, 190),
                                                    ));
                                                } else {
                                                    ui.label(txt_med(
                                                        item.category,
                                                        11.0,
                                                        if active {
                                                            accent
                                                        } else {
                                                            Color32::from_rgb(138, 144, 158)
                                                        },
                                                    ));
                                                }
                                            },
                                        );
                                    });
                                })
                                .response
                                .interact(Sense::click())
                                .on_hover_cursor(CursorIcon::PointingHand);
                            if resp.hovered() {
                                st.selected = idx;
                            }
                            if resp.clicked() {
                                chosen = Some(item.cmd.clone());
                            }
                        }
                    });
                });
            ctx.data_mut(|d| d.insert_temp(sz_id, fr_resp.response.rect.height()));
        });

    if chosen.is_some() {
        st.open = false;
    }
    chosen
}

impl PaletteEntry {
    fn action(title: impl Into<String>, category: &'static str, cmd: PaletteCommand) -> Self {
        Self {
            title: title.into(),
            subtitle: None,
            duration_str: None,
            artwork_url: None,
            category,
            cmd,
        }
    }
}

fn build_static_entries(theme: &UiThemeState) -> Vec<PaletteEntry> {
    let mut v = vec![
        PaletteEntry::action(loc("Play / Pause", "Пауза / Воспроизвести"), "Плеер", PaletteCommand::PlayPause),
        PaletteEntry::action(loc("Next Track", "Следующий трек"), "Плеер", PaletteCommand::NextTrack),
        PaletteEntry::action(loc("Previous Track", "Предыдущий трек"), "Плеер", PaletteCommand::PrevTrack),
        PaletteEntry::action("DSP: Slowed + Reverb (1-click)", "EQ / DSP", PaletteCommand::ApplyDspPreset(DspPreset::SlowedReverb)),
        PaletteEntry::action("DSP: Nightcore (1-click)", "EQ / DSP", PaletteCommand::ApplyDspPreset(DspPreset::Nightcore)),
        PaletteEntry::action("DSP: Bass Boost", "EQ / DSP", PaletteCommand::ApplyDspPreset(DspPreset::BassBoost)),
        PaletteEntry::action("DSP: Flat (Чистый звук)", "EQ / DSP", PaletteCommand::ApplyDspPreset(DspPreset::Flat)),
        PaletteEntry::action(loc("Open Audio DSP / EQ Drawer", "Открыть панель DSP / EQ"), "EQ / DSP", PaletteCommand::ToggleDspDrawer),
        PaletteEntry::action("A-B Loop: Поставить точку A", "Плеер", PaletteCommand::SetLoopA),
        PaletteEntry::action("A-B Loop: Поставить точку B", "Плеер", PaletteCommand::SetLoopB),
        PaletteEntry::action("A-B Loop: Сбросить повтор", "Плеер", PaletteCommand::ClearAbLoop),
        PaletteEntry::action(loc("Detach / Dock Player Capsule", "Открепить / Вернуть капсулу плеера"), "Окна", PaletteCommand::ToggleDetachCapsule),
        PaletteEntry::action("Dynamic Island (вкл/выкл)", "Окна", PaletteCommand::ToggleDynamicIsland),
        PaletteEntry::action("Режим «Призрак» виджетов (Ctrl+Shift+T)", "Окна", PaletteCommand::ToggleWidgetsGhost),
        PaletteEntry::action(loc("Toggle Mini-Player (Ctrl+M)", "Мини-плеер (Ctrl+M)"), "Окна", PaletteCommand::ToggleMiniPlayer),
        PaletteEntry::action("Очистить RAM-кэш текстур", "Произв.", PaletteCommand::ClearRamCache),
        PaletteEntry::action("Игровой режим (Ctrl+G)", "Произв.", PaletteCommand::ToggleGameMode),
        PaletteEntry::action("Тема: Legacy (SoundCloud Dark)", "Темы", PaletteCommand::SwitchThemeClassic(ClassicVariant::Dark)),
        PaletteEntry::action("Тема: Legacy (SoundCloud Light)", "Темы", PaletteCommand::SwitchThemeClassic(ClassicVariant::Light)),
        PaletteEntry::action("Перейти: Главная", "Навигация", PaletteCommand::Navigate(NavPage::Home)),
        PaletteEntry::action("Перейти: Медиатека", "Навигация", PaletteCommand::Navigate(NavPage::Library)),
        PaletteEntry::action("Перейти: Поиск", "Навигация", PaletteCommand::Navigate(NavPage::Search)),
        PaletteEntry::action("Рилсы · Discovery", "Навигация", PaletteCommand::Navigate(NavPage::Reels)),
        PaletteEntry::action("Итоги · Wrapped", "Навигация", PaletteCommand::Navigate(NavPage::Stats)),
        PaletteEntry::action("Перейти: Настройки", "Навигация", PaletteCommand::Navigate(NavPage::Settings)),
    ];

    for (idx, pr) in theme.saved_presets.iter().enumerate() {
        v.push(PaletteEntry::action(
            format!("Тема: {}", pr.preset_name),
            "Темы",
            PaletteCommand::SwitchStudioPreset(idx),
        ));
    }
    let _ = (UiMode::CustomGlassStudio, PerformanceProfile::Classic);
    v
}
