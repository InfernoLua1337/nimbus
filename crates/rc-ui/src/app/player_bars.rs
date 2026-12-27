use super::*;

impl RustsoundApp {

    pub(super) fn draw_vertical_capsule_player(
        &mut self,
        ui: &mut Ui,
        snap: &PlaybackSnapshot,
        text_primary: Color32,
        text_secondary: Color32,
        hover_bg: Color32,
        scrubber_accent: Color32,
    ) {
        let avail_w = ui.available_width().max(130.0);
        ui.vertical_centered(|ui| {
            if let Some(ref tr) = snap.current_track {
                let art_sz = (avail_w * 0.62).clamp(64.0, 128.0);
                let cov = draw_artwork(
                    ui,
                    &mut self.images,
                    tr.best_artwork_url().as_deref(),
                    art_sz,
                    10.0,
                    scrubber_accent,
                    false,
                );
                let cov_r = ui.interact(cov, ui.scope_id().with("vpl_cov"), Sense::click());
                if cov_r.clicked() {
                    self.hub.open_track_hero(tr.clone());
                }
                crate::views::queue_modals::attach_track_context_menu(
                    &cov_r,
                    tr,
                    &mut self.hub,
                    &self.audio,
                    snap,
                );
                ui.add_space(6.0);
                let title: String = tr.title.chars().take(22).collect();
                if ui
                    .add(egui::Button::new(txt_semi(title, 12.5, text_primary)).frame(false))
                    .clicked()
                {
                    self.hub.open_track_hero(tr.clone());
                }
                let art: String = tr.user.display_name().chars().take(20).collect();
                ui.label(txt_reg(art, 11.0, text_secondary));
            } else {
                ui.add_space(12.0);
                ui.label(txt_reg(loc("No track", "Нет трека"), 12.0, text_secondary));
            }

            ui.add_space(8.0);
            let prog = if snap.duration_secs > 0.1 {
                (snap.position_secs / snap.duration_secs).clamp(0.0, 1.0) as f32
            } else {
                0.0
            };
            if let Some(sf) = sc_scrubber(
                ui,
                "vpl_scrub",
                prog,
                snap.buffered_fraction,
                (avail_w - 12.0).max(80.0),
                scrubber_accent,
            ) {
                self.audio.seek_fraction(sf);
            }
            ui.horizontal(|ui| {
                ui.label(txt_med(
                    format_time_secs(snap.position_secs),
                    10.5,
                    scrubber_accent,
                ));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(txt_reg(
                        format_time_secs(snap.duration_secs),
                        10.5,
                        text_secondary,
                    ));
                });
            });

            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let side_pad = ((avail_w - 102.0) * 0.5).max(0.0);
                if side_pad > 0.0 {
                    ui.add_space(side_pad);
                }
                if icon_btn(
                    ui,
                    "vpl_prev",
                    Icon::SkipBack,
                    Vec2::splat(28.0),
                    14.0,
                    Color32::TRANSPARENT,
                    hover_bg,
                    text_primary,
                    text_primary,
                    14.0,
                )
                .clicked()
                {
                    self.audio.prev_track();
                }
                if circle_play_btn(
                    ui,
                    "vpl_play",
                    snap.state.is_active(),
                    34.0,
                    text_primary,
                    SC_BG_DARK,
                )
                .clicked()
                {
                    self.audio.toggle_play_pause();
                }
                if icon_btn(
                    ui,
                    "vpl_next",
                    Icon::SkipForward,
                    Vec2::splat(28.0),
                    14.0,
                    Color32::TRANSPARENT,
                    hover_bg,
                    text_primary,
                    text_primary,
                    14.0,
                )
                .clicked()
                {
                    self.audio.next_track();
                }
            });

            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                if icon_btn(
                    ui,
                    "vpl_shuf",
                    Icon::Shuffle,
                    Vec2::splat(26.0),
                    13.0,
                    Color32::TRANSPARENT,
                    hover_bg,
                    if snap.shuffle {
                        scrubber_accent
                    } else {
                        text_secondary
                    },
                    text_primary,
                    6.0,
                )
                .clicked()
                {
                    self.audio.toggle_shuffle();
                }
                if icon_btn(
                    ui,
                    "vpl_rep",
                    if snap.repeat == RepeatMode::One {
                        Icon::RepeatOne
                    } else {
                        Icon::Repeat
                    },
                    Vec2::splat(26.0),
                    13.0,
                    Color32::TRANSPARENT,
                    hover_bg,
                    if snap.repeat != RepeatMode::Off {
                        scrubber_accent
                    } else {
                        text_secondary
                    },
                    text_primary,
                    6.0,
                )
                .clicked()
                {
                    self.audio.cycle_repeat();
                }
                if icon_btn(
                    ui,
                    "vpl_dsp",
                    Icon::Sliders,
                    Vec2::splat(26.0),
                    13.5,
                    if self.dsp_open {
                        hover_bg
                    } else {
                        Color32::TRANSPARENT
                    },
                    hover_bg,
                    text_secondary,
                    text_primary,
                    6.0,
                )
                .clicked()
                {
                    self.dsp_open = !self.dsp_open;
                }
                if let Some(ref tr) = snap.current_track {
                    let liked = self.hub.liked_ids.contains(&tr.id);
                    if self.hub.is_like_pending(tr.id) {
                        ui.add(egui::Spinner::new().size(15.0))
                            .on_hover_text(loc("Syncing like…", "Синхронизация лайка…"));
                    } else if icon_btn(
                        ui,
                        "vpl_like",
                        if liked {
                            Icon::HeartFilled
                        } else {
                            Icon::Heart
                        },
                        Vec2::splat(26.0),
                        13.5,
                        Color32::TRANSPARENT,
                        hover_bg,
                        if liked { Color32::from_rgb(255, 55, 95) } else { text_secondary },
                        if liked { Color32::from_rgb(255, 55, 95) } else { text_primary },
                        6.0,
                    )
                    .clicked()
                    {
                        self.hub.toggle_like(tr);
                    }
                }
            });

            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let vol_ic = if snap.muted || snap.volume < 0.01 {
                    Icon::VolumeMute
                } else if snap.volume < 0.48 {
                    Icon::VolumeLow
                } else {
                    Icon::Volume
                };
                if icon_btn(
                    ui,
                    "vpl_mute",
                    vol_ic,
                    Vec2::splat(24.0),
                    13.5,
                    Color32::TRANSPARENT,
                    hover_bg,
                    text_primary,
                    text_primary,
                    6.0,
                )
                .clicked()
                {
                    self.audio.toggle_mute();
                }
                let mut vol = snap.volume;
                if sleek_slider(
                    ui,
                    "vpl_vol",
                    &mut vol,
                    0.0..=1.0,
                    (avail_w - 42.0).max(56.0),
                    text_primary,
                ) {
                    self.audio.set_volume(vol);
                }
            });
        });
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn draw_glass_dock(
        &mut self,
        ui: &mut Ui,
        compact: bool,
        accent: Color32,
        text_primary: Color32,
        text_secondary: Color32,
        surface_btn: Color32,
        _surface_hover: Color32,
        btn_round: f32,
    ) {
        let row_height = self.theme.studio.sidebar_row_height.clamp(30.0, 48.0);
        let top_navs = [
            NavPage::Home,
            NavPage::Feed,
            NavPage::Reels,
            NavPage::Friends,
            NavPage::Library,
            NavPage::Search,
            NavPage::Stats,
        ];
        let animate = !self.hub.prefs.performance_profile.is_lite();
        let dt = ui.input(|i| i.unstable_dt).clamp(0.001, 0.05);

        let full_rect = ui.available_rect_before_wrap();
        let spacing_y = ui.spacing().item_spacing.y;
        let width = full_rect.width().max(32.0);

        // Precompute exact rects for all 7 top items + bottom Settings so the sliding active pill
        // paints cleanly UNDERNEATH icons and labels!
        let mut slot_rects: Vec<(NavPage, Rect)> = Vec::with_capacity(top_navs.len() + 1);
        let mut y = full_rect.top();
        for nav in top_navs {
            let r = Rect::from_min_size(Pos2::new(full_rect.left(), y), Vec2::new(width, row_height));
            slot_rects.push((nav, r));
            y += row_height + spacing_y;
        }
        let settings_y = (full_rect.bottom() - row_height).max(y + 4.0);
        let settings_rect = Rect::from_min_size(
            Pos2::new(full_rect.left(), settings_y),
            Vec2::new(width, row_height),
        );
        slot_rects.push((NavPage::Settings, settings_rect));

        // Smoothly glide the active background pill to the selected nav row
        if let Some((_, target_rect)) = slot_rects.iter().find(|(nav, _)| *nav == self.hub.page) {
            let anim_id = egui::Id::unique(("sidebar_active_pill_v1", compact));
            let prev: Option<(f32, f32)> = ui.ctx().data(|d| d.get_temp(anim_id));
            let (cur_y, cur_h) = match prev {
                Some((py, ph)) if animate => (
                    crate::anim::exp_smooth(py, target_rect.top(), 19.0, dt),
                    crate::anim::exp_smooth(ph, target_rect.height(), 19.0, dt),
                ),
                _ => (target_rect.top(), target_rect.height()),
            };
            let settled =
                (cur_y - target_rect.top()).abs() < 0.35 && (cur_h - target_rect.height()).abs() < 0.35;
            let final_y = if settled { target_rect.top() } else { cur_y };
            let final_h = if settled { target_rect.height() } else { cur_h };
            ui.ctx().data_mut(|d| d.insert_temp(anim_id, (final_y, final_h)));
            if !settled {
                crate::anim::request_paced_repaint(ui.ctx());
            }
            let pill_rect = Rect::from_min_size(
                Pos2::new(target_rect.left(), final_y),
                Vec2::new(target_rect.width(), final_h),
            );
            let cr = CornerRadius::same(14);
            ui.painter().rect_filled(
                pill_rect,
                cr,
                Color32::from_rgba_unmultiplied(255, 255, 255, 26),
            );
        }

        // Paint interactive hit areas, hover fills, and smoothly interpolated icons & labels on top
        let cr = CornerRadius::same(btn_round as u8);
        let mut clicked_nav: Option<NavPage> = None;
        for (nav, r) in slot_rects {
            let label = nav.title();
            let active = self.hub.page == nav;
            let resp = ui.interact(r, ui.scope_id().with(("gdk_row", nav as u8, compact)), Sense::click());
            if resp.hovered() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            let act_t = if animate {
                ui.ctx().animate_bool_with_time(
                    ui.scope_id().with(("gdk_act_t", nav as u8, compact)),
                    active,
                    0.16,
                )
            } else if active {
                1.0
            } else {
                0.0
            };
            let hov_t = if animate {
                ui.ctx().animate_bool_responsive(
                    ui.scope_id().with(("gdk_hov_t", nav as u8, compact)),
                    !active && resp.hovered(),
                )
            } else if !active && resp.hovered() {
                1.0
            } else {
                0.0
            };
            if hov_t > 0.01 {
                let hover_fill = Color32::from_rgba_unmultiplied(
                    surface_btn.r(),
                    surface_btn.g(),
                    surface_btn.b(),
                    (surface_btn.a() as f32 * hov_t).round() as u8,
                );
                ui.painter().rect_filled(r, cr, hover_fill);
            }
            let icon_col = crate::kit::lerp_color(
                crate::kit::lerp_color(text_secondary, accent, hov_t),
                accent,
                act_t,
            );
            if compact {
                let ir = Rect::from_center_size(r.center(), Vec2::splat(19.0));
                draw_icon(ui.painter(), ir, crate::state::nav_page_icon(nav), icon_col);
                if resp.hovered() {
                    resp.clone().on_hover_text(&label);
                }
            } else {
                let ir = Rect::from_center_size(
                    Pos2::new(r.left() + 20.0, r.center().y),
                    Vec2::splat(16.0),
                );
                draw_icon(ui.painter(), ir, crate::state::nav_page_icon(nav), icon_col);
                let txt_col = crate::kit::lerp_color(
                    crate::kit::lerp_color(text_secondary, text_primary, hov_t * 0.65),
                    text_primary,
                    act_t,
                );
                ui.painter().text(
                    Pos2::new(r.left() + 38.0, r.center().y),
                    Align2::LEFT_CENTER,
                    &label,
                    if active {
                        font_medium(13.0)
                    } else {
                        font_regular(13.0)
                    },
                    txt_col,
                );
            }
            if resp.clicked() {
                clicked_nav = Some(nav);
            }
        }
        if let Some(nav) = clicked_nav {
            self.hub.navigate_to(nav);
        }
    }

    /// Живая правая колонка очереди (с перемещением ↑↓, удалением, очисткой, ПКМ-меню и прогрессом оффлайн-закачек).
    pub(super) fn draw_clean_right_sidebar(
        &mut self,
        ui: &mut Ui,
        snap: &PlaybackSnapshot,
        text_primary: Color32,
        text_secondary: Color32,
        accent: Color32,
    ) {
        render_interactive_queue(
            ui,
            &mut self.hub,
            &self.audio,
            snap,
            &mut self.images,
            accent,
            text_primary,
            text_secondary,
            Color32::from_rgba_unmultiplied(255, 255, 255, 18),
        );
    }

    /// Balanced 3-column Apple Music / Yandex Music floating Liquid Glass player bar:
    /// LEFT: 48x48 cover (CoverCrossfade) + Title + Artist + Heart
    /// CENTER: Shuffle / Prev / Play (38px white circle) / Next / Repeat + wide scrubber with timestamps
    /// RIGHT: Lyrics / DSP / Sleep / Queue / Mute + Volume
    pub(super) fn draw_yandex_liquid_player_bar(
        &mut self,
        ui: &mut Ui,
        snap: &PlaybackSnapshot,
        text_primary: Color32,
        text_secondary: Color32,
        hover_bg: Color32,
        accent: Color32,
    ) {
        let full = ui.available_rect_before_wrap();
        let w = full.width();
        let left_w = (w * 0.28).clamp(190.0, 320.0);
        let right_w = (w * 0.26).clamp(185.0, 270.0);
        let center_w = (w - left_w - right_w - 24.0).max(220.0);

        let left_rect = Rect::from_min_size(full.min, Vec2::new(left_w, full.height()));
        let center_rect = Rect::from_min_size(
            Pos2::new(left_rect.right() + 12.0, full.top()),
            Vec2::new(center_w, full.height()),
        );
        let right_rect = Rect::from_min_size(
            Pos2::new(center_rect.right() + 12.0, full.top()),
            Vec2::new(right_w, full.height()),
        );

        // LEFT: Cover + tight Title/Artist + red/white Heart neatly tucked beside title
        ui.scope_builder(
            egui::UiBuilder::new()
                .max_rect(left_rect)
                .layout(Layout::left_to_right(Align::Center)),
            |ui| {
                ui.set_clip_rect(ui.clip_rect().intersect(left_rect));
                if let Some(ref tr_raw) = snap.current_track {
                    // Hydrate stub tracks locally if title/artist came back empty from a lazy SoundCloud endpoint.
                    let hydrated: rc_core::Track = if tr_raw.title.trim().is_empty()
                        || tr_raw.user.username.trim().is_empty()
                    {
                        self.hub
                            .likes
                            .iter()
                            .chain(self.hub.history.iter())
                            .chain(self.hub.reels_tracks.iter())
                            .find(|candidate| candidate.id == tr_raw.id)
                            .cloned()
                            .or_else(|| {
                                ui.ctx().data(|d| {
                                    d.get_temp::<std::collections::HashMap<u64, rc_core::Track>>(
                                        Id::unique("rc_hydrated_tracks"),
                                    )
                                    .and_then(|m| m.get(&tr_raw.id).cloned())
                                })
                            })
                            .unwrap_or_else(|| tr_raw.clone())
                    } else {
                        tr_raw.clone()
                    };
                    let tr = &hydrated;
                    let disp_title = if tr.title.trim().is_empty() {
                        loc("Loading track…", "Загрузка трека…")
                    } else {
                        tr.title.as_str()
                    };
                    let cover_t = self.anims.value(AnimSlot::CoverCrossfade, 1.0);
                    let art_sz = 46.0 * (0.92 + 0.08 * cover_t);
                    let cov = draw_artwork(
                        ui,
                        &mut self.images,
                        tr.small_artwork_url().as_deref(),
                        art_sz,
                        10.0,
                        accent,
                        false,
                    );
                    let cov_r = ui
                        .interact(cov, ui.scope_id().with("yl_pl_cov"), Sense::click())
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .on_hover_text(loc("Open Fullscreen Now Playing (F11)", "Открыть на весь экран (F11)"));
                    // Subtle hover expand badge signaling 1-click Fullscreen Canvas mode!
                    if cov_r.hovered() {
                        ui.painter().rect_filled(
                            cov,
                            CornerRadius::same(10),
                            Color32::from_rgba_unmultiplied(0, 0, 0, 118),
                        );
                        crate::icons::draw_icon(
                            ui.painter(),
                            Rect::from_center_size(cov.center(), Vec2::splat(16.0)),
                            Icon::Expand,
                            Color32::WHITE,
                        );
                    }
                    if cov_r.clicked() {
                        self.set_zen_mode(true, ui.ctx());
                    }
                    crate::views::queue_modals::attach_track_context_menu(
                        &cov_r,
                        tr,
                        &mut self.hub,
                        &self.audio,
                        snap,
                    );
                    ui.add_space(10.0);
                    let text_max = (left_w - 102.0).max(70.0);
                    ui.allocate_ui_with_layout(
                        Vec2::new(text_max, 38.0),
                        Layout::top_down(Align::LEFT),
                        |ui| {
                            ui.spacing_mut().item_spacing.y = 2.0;
                            ui.set_max_width(text_max);
                            let title_r = ui.add(
                                egui::Label::new(txt_semi(disp_title, 13.5, text_primary))
                                    .truncate()
                                    .sense(Sense::click()),
                            );
                            if title_r.on_hover_text(disp_title).clicked() {
                                self.hub.open_track_hero(tr.clone());
                            }
                            ui.add(
                                egui::Label::new(txt_reg(tr.user.display_name(), 12.0, text_secondary))
                                    .truncate(),
                            );
                        },
                    );
                    ui.add_space(6.0);
                    let liked = self.hub.liked_ids.contains(&tr.id);
                    if self.hub.is_like_pending(tr.id) {
                        ui.add(egui::Spinner::new().size(15.0));
                    } else if icon_btn(
                        ui,
                        "yl_pl_like",
                        if liked { Icon::HeartFilled } else { Icon::Heart },
                        Vec2::splat(28.0),
                        15.0,
                        Color32::TRANSPARENT,
                        hover_bg,
                        if liked { Color32::from_rgb(255, 55, 95) } else { text_secondary },
                        if liked { Color32::from_rgb(255, 78, 114) } else { text_primary },
                        14.0,
                    )
                    .clicked()
                    {
                        self.hub.toggle_like(tr);
                    }
                } else {
                    ui.label(txt_reg(loc("Ready to play", "Выбери трек или волну"), 13.0, text_secondary));
                }
            },
        );

        // CENTER: Mathematically centered Transport Row + Scrubber on exact same vertical axis!
        let cx = center_rect.center().x;
        let top_row_rect = Rect::from_center_size(
            Pos2::new(cx, center_rect.center().y - 10.0),
            Vec2::new(194.0, 34.0),
        );
        ui.scope_builder(
            egui::UiBuilder::new()
                .max_rect(top_row_rect)
                .layout(Layout::left_to_right(Align::Center)),
            |ui| {
                ui.spacing_mut().item_spacing.x = 12.0;
                if icon_btn(
                    ui,
                    "yl_shuf",
                    Icon::Shuffle,
                    Vec2::splat(28.0),
                    13.5,
                    Color32::TRANSPARENT,
                    hover_bg,
                    if snap.shuffle { accent } else { text_secondary },
                    text_primary,
                    14.0,
                )
                .clicked()
                {
                    self.audio.toggle_shuffle();
                }
                if icon_btn(
                    ui,
                    "yl_prev",
                    Icon::SkipBack,
                    Vec2::splat(28.0),
                    14.5,
                    Color32::TRANSPARENT,
                    hover_bg,
                    text_primary,
                    text_primary,
                    14.0,
                )
                .clicked()
                {
                    self.audio.prev_track();
                }
                if circle_play_btn(
                    ui,
                    "yl_play",
                    snap.state.is_active(),
                    34.0,
                    text_primary,
                    crate::kit::contrast_fg(text_primary),
                )
                .clicked()
                {
                    self.audio.toggle_play_pause();
                }
                if icon_btn(
                    ui,
                    "yl_next",
                    Icon::SkipForward,
                    Vec2::splat(28.0),
                    14.5,
                    Color32::TRANSPARENT,
                    hover_bg,
                    text_primary,
                    text_primary,
                    14.0,
                )
                .clicked()
                {
                    self.audio.next_track();
                }
                if icon_btn(
                    ui,
                    "yl_rep",
                    if snap.repeat == RepeatMode::One {
                        Icon::RepeatOne
                    } else {
                        Icon::Repeat
                    },
                    Vec2::splat(28.0),
                    13.5,
                    Color32::TRANSPARENT,
                    hover_bg,
                    if snap.repeat != RepeatMode::Off {
                        accent
                    } else {
                        text_secondary
                    },
                    text_primary,
                    14.0,
                )
                .clicked()
                {
                    self.audio.cycle_repeat();
                }
            },
        );

        let scrub_total_w = (center_w - 16.0).clamp(180.0, 480.0);
        let time_w = 36.0;
        let scrub_w = (scrub_total_w - time_w * 2.0 - 16.0).max(80.0);
        let bot_row_rect = Rect::from_center_size(
            Pos2::new(cx, center_rect.center().y + 16.0),
            Vec2::new(scrub_total_w, 18.0),
        );
        ui.scope_builder(
            egui::UiBuilder::new()
                .max_rect(bot_row_rect)
                .layout(Layout::left_to_right(Align::Center)),
            |ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                ui.allocate_ui_with_layout(
                    Vec2::new(time_w, 16.0),
                    Layout::right_to_left(Align::Center),
                    |ui| {
                        ui.label(txt_reg(format_time_secs(snap.position_secs), 11.5, text_secondary));
                    },
                );
                let prog = if snap.duration_secs > 0.1 {
                    (snap.position_secs / snap.duration_secs).clamp(0.0, 1.0) as f32
                } else {
                    0.0
                };
                let scrub_cursor_min = ui.cursor().min;
                if let Some(sf) = sc_scrubber(
                    ui,
                    "yl_main_scrub",
                    prog,
                    snap.buffered_fraction,
                    scrub_w,
                    accent,
                ) {
                    self.audio.seek_fraction(sf);
                }
                // Subtle "Drop / Peak" marker computed from track waveform peaks.
                if let Some(ref tr) = snap.current_track
                    && let Some(wf) = self.hub.waveforms.get(&tr.id)
                    && wf.len() >= 12
                {
                    if let Some((peak_idx, &peak_val)) = wf
                        .iter()
                        .enumerate()
                        .skip(wf.len() / 10)
                        .take((wf.len() * 8) / 10)
                        .max_by(|a, b| a.1.total_cmp(b.1))
                        && peak_val > 0.35
                    {
                        let frac = (peak_idx as f32 / (wf.len() - 1).max(1) as f32).clamp(0.06, 0.94);
                        let dx = scrub_cursor_min.x + frac * scrub_w;
                        let dy = bot_row_rect.center().y;
                        let drop_rect = Rect::from_center_size(Pos2::new(dx, dy), Vec2::splat(14.0));
                        let drop_resp = ui
                            .interact(drop_rect, Id::unique("yl_drop_marker"), Sense::click())
                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                            .on_hover_text(format!(
                                "{} · {}",
                                loc("Jump to drop", "Перейти к дропу"),
                                format_time_secs(snap.duration_secs * frac as f64)
                            ));
                        let r_dot = if drop_resp.hovered() { 4.2 } else { 3.0 };
                        ui.painter().circle_filled(
                            Pos2::new(dx, dy),
                            r_dot + 2.5,
                            Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), if drop_resp.hovered() { 110 } else { 52 }),
                        );
                        ui.painter().circle_filled(
                            Pos2::new(dx, dy),
                            r_dot,
                            Color32::from_rgba_unmultiplied(accent.r(), accent.g(), accent.b(), 245),
                        );
                        if drop_resp.clicked() {
                            self.audio.seek_fraction(frac);
                        }
                    }
                }
                ui.allocate_ui_with_layout(
                    Vec2::new(time_w, 16.0),
                    Layout::left_to_right(Align::Center),
                    |ui| {
                        ui.label(txt_reg(format_time_secs(snap.duration_secs), 11.5, text_secondary));
                    },
                );
            },
        );

        // RIGHT: Lyrics / DSP / Sleep / Queue toggle / Volume
        ui.scope_builder(
            egui::UiBuilder::new()
                .max_rect(right_rect)
                .layout(Layout::right_to_left(Align::Center)),
            |ui| {
                ui.set_clip_rect(ui.clip_rect().intersect(right_rect));
                ui.spacing_mut().item_spacing.x = 4.0;
                let mut vol = snap.volume;
                let vol_w = (right_w - 224.0).clamp(42.0, 82.0);
                if sleek_slider(ui, "yl_vol", &mut vol, 0.0..=1.0, vol_w, text_primary) {
                    self.audio.set_volume(vol);
                }
                let vol_ic = if snap.muted || snap.volume < 0.01 {
                    Icon::VolumeMute
                } else if snap.volume < 0.48 {
                    Icon::VolumeLow
                } else {
                    Icon::Volume
                };
                if icon_btn(
                    ui,
                    "yl_mute",
                    vol_ic,
                    Vec2::splat(28.0),
                    15.0,
                    Color32::TRANSPARENT,
                    hover_bg,
                    text_secondary,
                    text_primary,
                    14.0,
                )
                .clicked()
                {
                    self.audio.toggle_mute();
                }

                let q_on = self.glass_layout.panel(PanelKind::Queue).visible;
                if icon_btn(
                    ui,
                    "yl_queue",
                    Icon::Queue,
                    Vec2::splat(30.0),
                    15.0,
                    if q_on { hover_bg } else { Color32::TRANSPARENT },
                    hover_bg,
                    if q_on { accent } else { text_secondary },
                    text_primary,
                    15.0,
                )
                .on_hover_text(loc("Queue", "Очередь"))
                .clicked()
                {
                    let p = self.glass_layout.panel_mut(PanelKind::Queue);
                    p.visible = !p.visible;
                    let _ = self
                        .hub
                        .api
                        .storage()
                        .set_json("glass_layout_v1", &self.glass_layout);
                }

                if let Some(ref cur_tr) = snap.current_track {
                    if icon_btn(
                        ui,
                        "yl_snapshot",
                        Icon::Share,
                        Vec2::splat(28.0),
                        13.5,
                        Color32::TRANSPARENT,
                        hover_bg,
                        text_secondary,
                        text_primary,
                        14.0,
                    )
                    .on_hover_text(loc("Save Audio Snapshot PNG", "Сохранить Audio Snapshot (PNG-карточка)"))
                    .clicked()
                        && let Some(path) = rfd::FileDialog::new()
                            .set_file_name(format!("nimbus_snapshot_{}.png", cur_tr.id))
                            .add_filter("PNG Image", &["png"])
                            .save_file()
                    {
                        let title = cur_tr.title.clone();
                        let artist = cur_tr.user.display_name().to_string();
                        let ts = if let (Some(a), Some(b)) = self.audio.ab_loop() {
                            format!("{} – {}", format_time_secs(a), format_time_secs(b))
                        } else {
                            format_time_secs(snap.position_secs)
                        };
                        let wf = self.hub.waveforms.get(&cur_tr.id).cloned().unwrap_or_default();
                        let prog_f = if snap.duration_secs > 0.1 {
                            (snap.position_secs / snap.duration_secs).clamp(0.0, 1.0) as f32
                        } else {
                            0.0
                        };
                        let art_url = cur_tr.best_artwork_url();
                        let net = self.hub.api.net().clone();
                        let inbox = self.hub.inbox.clone();
                        self.hub.rt.spawn(async move {
                            let cover_bytes = if let Some(u) = art_url {
                                net.get_bytes(&u, &[]).await.ok().map(|r| r.body)
                            } else {
                                None
                            };
                            let img = crate::views::stats_view::render_share_track_card(
                                &title,
                                &artist,
                                &ts,
                                &wf,
                                prog_f,
                                cover_bytes.as_deref(),
                            );
                            match img.save(&path) {
                                Ok(()) => inbox.send(crate::state::AsyncMessage::Toast(format!(
                                    "{}: {}",
                                    loc("Snapshot saved", "Снапшот сохранён"),
                                    path.file_name().unwrap_or_default().to_string_lossy()
                                ))),
                                Err(e) => inbox.send(crate::state::AsyncMessage::Toast(format!(
                                    "Snapshot error: {e}"
                                ))),
                            }
                        });
                    }
                    if icon_btn(
                        ui,
                        "yl_sim_vibe",
                        Icon::Sparkles,
                        Vec2::splat(28.0),
                        14.0,
                        Color32::TRANSPARENT,
                        hover_bg,
                        text_secondary,
                        text_primary,
                        14.0,
                    )
                    .on_hover_text(loc("Queue 5 similar tracks next", "Добавить 5 похожих треков далее"))
                    .clicked()
                    {
                        self.hub.queue_similar_vibe(cur_tr.clone(), self.audio.clone());
                    }
                }

                let sleep_btn = icon_btn(
                    ui,
                    "yl_sleep",
                    Icon::Moon,
                    Vec2::splat(28.0),
                    14.0,
                    if self.sleep_timer_open || snap.sleep_mode != SleepTimerMode::Off {
                        hover_bg
                    } else {
                        Color32::TRANSPARENT
                    },
                    hover_bg,
                    if snap.sleep_mode != SleepTimerMode::Off {
                        accent
                    } else {
                        text_secondary
                    },
                    text_primary,
                    14.0,
                );
                self.sleep_timer_anchor = Some(sleep_btn.rect);
                if sleep_btn.clicked() {
                    self.sleep_timer_open = !self.sleep_timer_open;
                    if self.sleep_timer_open {
                        self.dsp_open = false;
                    }
                }

                let dsp_active = snap.dsp.eq_enabled
                    || snap.dsp.reverb_enabled
                    || (snap.dsp.speed - 1.0).abs() > 0.02
                    || snap.dsp.bass_boost_db > 0.1;
                if icon_btn(
                    ui,
                    "yl_dsp",
                    Icon::Sliders,
                    Vec2::splat(30.0),
                    15.0,
                    if self.dsp_open { hover_bg } else { Color32::TRANSPARENT },
                    hover_bg,
                    if dsp_active { accent } else { text_secondary },
                    text_primary,
                    15.0,
                )
                .on_hover_text(tr("player.dsp_tooltip"))
                .clicked()
                {
                    self.dsp_open = !self.dsp_open;
                    if self.dsp_open {
                        self.sleep_timer_open = false;
                        self.lyrics_open = false;
                    }
                }

                if icon_btn(
                    ui,
                    "yl_lyrics",
                    Icon::Lyrics,
                    Vec2::splat(30.0),
                    15.0,
                    if self.lyrics_open { hover_bg } else { Color32::TRANSPARENT },
                    hover_bg,
                    if self.lyrics_open { accent } else { text_secondary },
                    text_primary,
                    15.0,
                )
                .on_hover_text(loc("Lyrics (F11 Zen)", "Текст трека (F11)"))
                .clicked()
                {
                    self.lyrics_open = !self.lyrics_open;
                    if self.lyrics_open {
                        self.dsp_open = false;
                        self.sleep_timer_open = false;
                    }
                }
            },
        );
    }

    /// Тот самый 48px нижний плеер с сайта `soundcloud.com`:
    /// белая круглая кнопка Play/Pause, 2px скруббер с `#FF5500`, векторные иконки, мини-обложка справа!
    pub(super) fn draw_soundcloud_bottom_player(
        &mut self,
        ui: &mut Ui,
        snap: &PlaybackSnapshot,
        text_primary: Color32,
        text_secondary: Color32,
        hover_bg: Color32,
        scrubber_accent: Color32,
    ) {
        let player_rect = ui.available_rect_before_wrap();
        let total_avail = player_rect.width();
        let narrow = total_avail < 570.0;
        let vol_w = if narrow { 30.0 } else if total_avail < 640.0 { 42.0 } else { 60.0 };
        let button = if narrow { 22.0 } else { 26.0 };
        let transport_button = if narrow { 24.0 } else { 28.0 };
        let spacing = if narrow { 3.0 } else { 4.0 };
        let track_w = if narrow {
            0.0
        } else if total_avail < 650.0 {
            76.0
        } else if total_avail < 760.0 {
            124.0
        } else {
            156.0
        };
        let draw_transport = |this: &mut Self, ui: &mut Ui| {
            ui.spacing_mut().item_spacing.x = spacing;
            if icon_btn(
                ui,
                "pl_prev",
                Icon::SkipBack,
                Vec2::splat(transport_button),
                14.0,
                Color32::TRANSPARENT,
                hover_bg,
                text_primary,
                text_primary,
                14.0,
            )
            .clicked()
            {
                this.audio.prev_track();
            }

            if circle_play_btn(
                ui,
                "pl_play",
                snap.state.is_active(),
                34.0,
                text_primary,
                SC_BG_DARK,
            )
            .clicked()
            {
                this.audio.toggle_play_pause();
            }

            if icon_btn(
                ui,
                "pl_next",
                Icon::SkipForward,
                Vec2::splat(transport_button),
                14.0,
                Color32::TRANSPARENT,
                hover_bg,
                text_primary,
                text_primary,
                14.0,
            )
            .clicked()
            {
                this.audio.next_track();
            }

            if icon_btn(
                ui,
                "pl_shuf",
                Icon::Shuffle,
                Vec2::splat(button),
                13.5,
                Color32::TRANSPARENT,
                hover_bg,
                if snap.shuffle {
                    scrubber_accent
                } else {
                    text_secondary
                },
                text_primary,
                6.0,
            )
            .on_hover_text("Перемешать")
            .clicked()
            {
                this.audio.toggle_shuffle();
            }

            if icon_btn(
                ui,
                "pl_rep",
                if snap.repeat == RepeatMode::One {
                    Icon::RepeatOne
                } else {
                    Icon::Repeat
                },
                Vec2::splat(button),
                13.5,
                Color32::TRANSPARENT,
                hover_bg,
                if snap.repeat != RepeatMode::Off {
                    scrubber_accent
                } else {
                    text_secondary
                },
                text_primary,
                6.0,
            )
            .on_hover_text("Повтор")
            .clicked()
            {
                this.audio.cycle_repeat();
            }

            ui.add_space(if narrow { 4.0 } else { 10.0 });
        };
        let draw_seek = |this: &mut Self, ui: &mut Ui, scrub_w: f32| {
            ui.label(txt_med(
                format_time_secs(snap.position_secs),
                11.5,
                text_secondary,
            ));
            ui.add_space(if narrow { 2.0 } else { 6.0 });

            let prog = if snap.duration_secs > 0.1 {
                (snap.position_secs / snap.duration_secs).clamp(0.0, 1.0) as f32
            } else {
                0.0
            };
            // Calm sleek 2px progress scrubber (Yandex Music / Apple Music style, zero noisy picket fence).
            if let Some(sf) = sc_scrubber(
                ui,
                "main_sc_scrub",
                prog,
                snap.buffered_fraction,
                scrub_w,
                scrubber_accent,
            ) {
                this.audio.seek_fraction(sf);
            }

            ui.add_space(if narrow { 2.0 } else { 6.0 });
            ui.label(txt_reg(
                format_time_secs(snap.duration_secs),
                11.5,
                text_secondary,
            ));

            if matches!(
                snap.playback_stage,
                rc_audio::PlaybackStage::WaitingNetwork
                    | rc_audio::PlaybackStage::DecodingAudio
                    | rc_audio::PlaybackStage::WaitingAudioDevice
                    | rc_audio::PlaybackStage::Error
            ) && !narrow
            {
                ui.add_space(6.0);
                let stage_col = match snap.playback_stage {
                    rc_audio::PlaybackStage::Error => Color32::from_rgb(248, 113, 113),
                    rc_audio::PlaybackStage::WaitingAudioDevice => Color32::from_rgb(245, 180, 65),
                    _ => scrubber_accent,
                };
                ui.label(txt_reg(snap.playback_stage.label_ru(), 10.5, stage_col));
                if matches!(
                    snap.playback_stage,
                    rc_audio::PlaybackStage::Error | rc_audio::PlaybackStage::WaitingAudioDevice
                ) {
                    if ui
                        .small_button(loc("Retry", "Повторить"))
                        .clicked()
                    {
                        this.audio.retry_current_track();
                    }
                    if ui
                        .small_button(loc("Diag", "Диаг."))
                        .on_hover_text(loc("Open Diagnostics", "Открыть диагностику"))
                        .clicked()
                    {
                        this.hub.page = crate::state::NavPage::Settings;
                    }
                }
            }

            ui.add_space(if narrow { 4.0 } else { 10.0 });
        };
        let right_width = compute_bottom_player_right_width(
            narrow,
            button,
            transport_button,
            vol_w,
            spacing,
            track_w,
            snap.current_track.is_some(),
        );
        let split_x = (player_rect.right() - right_width).max(player_rect.left());
        let left_rect = Rect::from_min_max(player_rect.min, Pos2::new(split_x, player_rect.bottom()));
        let right_rect = Rect::from_min_max(Pos2::new(split_x, player_rect.top()), player_rect.max);
        let transport_width = 2.0 * transport_button + 34.0 + 2.0 * button + 6.0 * spacing
            + if narrow { 4.0 } else { 10.0 };
        let time_width = ui.fonts_mut(|fonts| {
            [snap.position_secs, snap.duration_secs].into_iter().map(|time| {
                fonts.layout_no_wrap(format_time_secs(time), font_regular(11.5), text_secondary)
                    .size().x.ceil()
            }).sum::<f32>()
        }) + 7.0 * spacing + if narrow { 10.0 } else { 24.0 };
        let row_layout = Layout::left_to_right(Align::Center);
        ui.scope_builder(egui::UiBuilder::new().max_rect(left_rect).layout(row_layout), |ui| {
            ui.set_clip_rect(ui.clip_rect().intersect(left_rect));
            ui.spacing_mut().item_spacing.x = spacing;
            if self.hub.prefs.center_player_controls && total_avail >= 640.0 {
                let left_width = (player_rect.center().x - transport_width * 0.5 - left_rect.left())
                    .min(left_rect.width() - transport_width).max(0.0);
                draw_seek(self, ui, (left_width - time_width).max(16.0));
                ui.add_space((left_rect.left() + left_width - ui.next_widget_position().x).max(0.0));
                draw_transport(self, ui);
            } else {
                draw_transport(self, ui);
                draw_seek(self, ui, (ui.available_width() - time_width).clamp(16.0, 760.0));
            }
        });
        ui.scope_builder(egui::UiBuilder::new().max_rect(right_rect).layout(row_layout), |ui| {
            ui.set_clip_rect(ui.clip_rect().intersect(right_rect));
            ui.spacing_mut().item_spacing.x = spacing;
            // Громкость + EQ/DSP
            let vol_ic = if snap.muted || snap.volume < 0.01 {
                Icon::VolumeMute
            } else if snap.volume < 0.48 {
                Icon::VolumeLow
            } else {
                Icon::Volume
            };
            if icon_btn(
                ui,
                "pl_mute",
                vol_ic,
                Vec2::splat(button),
                15.0,
                Color32::TRANSPARENT,
                hover_bg,
                text_primary,
                text_primary,
                6.0,
            )
            .clicked()
            {
                self.audio.toggle_mute();
            }
            let mut vol = snap.volume;
            if sleek_slider(ui, "pl_vol_sl", &mut vol, 0.0..=1.0, vol_w, text_primary) {
                self.audio.set_volume(vol);
            }

            let dsp_active = snap.dsp.eq_enabled
                || snap.dsp.reverb_enabled
                || (snap.dsp.speed - 1.0).abs() > 0.02
                || snap.dsp.bass_boost_db > 0.1;
            if icon_btn(
                ui,
                "pl_lyrics",
                Icon::Lyrics,
                Vec2::splat(transport_button),
                14.5,
                if self.lyrics_open {
                    hover_bg
                } else {
                    Color32::TRANSPARENT
                },
                hover_bg,
                if self.lyrics_open {
                    scrubber_accent
                } else {
                    text_secondary
                },
                text_primary,
                6.0,
            )
            .on_hover_text(loc(
                "Lyrics & Whisper local timestamps (F11 for Zen)",
                "Текст трека и таймкоды Whisper (F11 — полноэкранный режим)",
            ))
            .clicked()
            {
                self.lyrics_open = !self.lyrics_open;
                if self.lyrics_open {
                    self.dsp_open = false;
                    self.sleep_timer_open = false;
                }
            }

            if icon_btn(
                ui,
                "pl_dsp",
                Icon::Sliders,
                Vec2::splat(transport_button),
                14.5,
                if self.dsp_open {
                    hover_bg
                } else {
                    Color32::TRANSPARENT
                },
                hover_bg,
                if dsp_active {
                    scrubber_accent
                } else {
                    text_secondary
                },
                text_primary,
                6.0,
            )
            .on_hover_text(tr("player.dsp_tooltip"))
            .clicked()
            {
                self.dsp_open = !self.dsp_open;
                if self.dsp_open {
                    self.sleep_timer_open = false;
                    self.lyrics_open = false;
                }
            }

            let sleep_button = icon_btn(
                ui,
                "pl_sleep",
                Icon::Moon,
                Vec2::splat(button),
                13.5,
                if self.sleep_timer_open || snap.sleep_mode != SleepTimerMode::Off {
                    hover_bg
                } else {
                    Color32::TRANSPARENT
                },
                hover_bg,
                if snap.sleep_mode != SleepTimerMode::Off {
                    SC_ORANGE
                } else {
                    text_secondary
                },
                text_primary,
                6.0,
            )
            .on_hover_text(match snap.sleep_mode {
                SleepTimerMode::Countdown => format!("{} · {}", loc("Sleep Timer", "Таймер сна"),
                    format_time_secs(snap.sleep_remaining_secs.unwrap_or(0) as f64)),
                SleepTimerMode::EndOfTrack => loc("Pause after this track", "Пауза в конце трека").to_owned(),
                SleepTimerMode::Off => loc("Sleep Timer", "Таймер сна").to_owned(),
            });
            self.sleep_timer_anchor = Some(sleep_button.rect);
            if sleep_button.clicked() {
                self.sleep_timer_open = !self.sleep_timer_open;
                if self.sleep_timer_open { self.dsp_open = false; }
            }

            // 3. Правая часть: мини-обложка 32x32 + Артист / Трек (обрезанный без переполнения!) + Лайк
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if let Some(ref tr) = snap.current_track {
                    let liked = self.hub.liked_ids.contains(&tr.id);
                    if self.hub.is_like_pending(tr.id) {
                        ui.add(egui::Spinner::new().size(15.0))
                            .on_hover_text(loc("Syncing like…", "Синхронизация лайка…"));
                    } else if icon_btn(
                        ui,
                        "pl_like_cur",
                        if liked {
                            Icon::HeartFilled
                        } else {
                            Icon::Heart
                        },
                        Vec2::splat(transport_button),
                        14.0,
                        Color32::TRANSPARENT,
                        hover_bg,
                        if liked { Color32::from_rgb(255, 55, 95) } else { text_secondary },
                        if liked { Color32::from_rgb(255, 55, 95) } else { text_primary },
                        6.0,
                    )
                    .clicked()
                    {
                        self.hub.toggle_like(tr);
                    }

                    if icon_btn(
                        ui,
                        "pl_add_pl_cur",
                        Icon::ListPlus,
                        Vec2::splat(button),
                        13.5,
                        Color32::TRANSPARENT,
                        hover_bg,
                        text_secondary,
                        text_primary,
                        6.0,
                    )
                    .on_hover_text(loc("Add to Playlist", "В плейлист"))
                    .clicked()
                    {
                        self.hub.add_to_playlist_track = Some(tr.clone());
                    }

                    if !narrow {
                        ui.add_space(4.0);
                        ui.allocate_ui_with_layout(
                            Vec2::new(track_w, 32.0),
                            Layout::top_down(Align::LEFT),
                            |ui| {
                                ui.spacing_mut().item_spacing.y = 0.0;
                                ui.set_max_width(track_w);
                                let title = ui.add(
                                    egui::Label::new(txt_semi(&tr.title, 12.0, text_primary))
                                        .truncate()
                                        .sense(Sense::click()),
                                );
                                if title.on_hover_text(&tr.title).clicked() {
                                    self.hub.open_track_hero(tr.clone());
                                }
                                ui.add(
                                    egui::Label::new(txt_reg(tr.user.display_name(), 11.0, text_secondary))
                                        .truncate(),
                                );
                            },
                        );
                        ui.add_space(6.0);
                    }
                    let cover_t = self.anims.value(AnimSlot::CoverCrossfade, 1.0);
                    let base_sz = if narrow { 30.0 } else { 38.0 };
                    let cov = draw_artwork(
                        ui,
                        &mut self.images,
                        tr.small_artwork_url().as_deref(),
                        base_sz * (0.90 + 0.10 * cover_t),
                        7.0,
                        scrubber_accent,
                        false,
                    );
                    let cov_r = ui
                        .interact(cov, ui.scope_id().with("pl_cur_cov"), Sense::click())
                        .on_hover_text(format!("{} · {}", tr.title, tr.user.display_name()));
                    if cov_r.clicked() {
                        self.hub.open_track_hero(tr.clone());
                    }
                    crate::views::queue_modals::attach_track_context_menu(
                        &cov_r,
                        tr,
                        &mut self.hub,
                        &self.audio,
                        snap,
                    );
                }
            });
        });
    }

    pub(super) fn draw_mini_player_body(
        &mut self,
        root_ui: &mut Ui,
        snap: &PlaybackSnapshot,
        accent: Color32,
    ) {
        let is_light = self.theme.classic_variant == ClassicVariant::Light
            && self.theme.mode == UiMode::CustomGlassStudio;
        let bg_col = if is_light {
            Color32::from_rgba_unmultiplied(245, 248, 255, 236)
        } else {
            Color32::from_rgba_unmultiplied(18, 22, 32, 238)
        };
        let border_col = if is_light {
            Color32::from_rgba_unmultiplied(15, 23, 42, 28)
        } else {
            Color32::from_rgba_unmultiplied(255, 255, 255, 34)
        };
        let fg_pri = if is_light { Color32::from_rgb(18, 22, 32) } else { Color32::from_rgb(245, 246, 250) };
        let fg_sec = if is_light { Color32::from_rgb(92, 100, 120) } else { Color32::from_rgb(154, 162, 180) };
        CentralPanel::default()
            .frame(
                Frame::new()
                    .fill(bg_col)
                    .stroke(Stroke::new(1.0, border_col))
                    .corner_radius(CornerRadius::same(18))
                    .inner_margin(Margin::symmetric(14, 12)),
            )
            .show(root_ui, |ui| {
                let Some(ref tr) = snap.current_track else {
                    ui.centered_and_justified(|ui| {
                        ui.label(txt_reg(
                            loc("No active track", "Нет активного трека"),
                            13.0,
                            fg_sec,
                        ));
                    });
                    return;
                };

                ui.horizontal(|ui| {
                    draw_artwork(
                        ui,
                        &mut self.images,
                        tr.small_artwork_url().as_deref(),
                        66.0,
                        12.0,
                        accent,
                        snap.state.is_active(),
                    );
                    ui.add_space(12.0);
                    ui.vertical(|ui| {
                        ui.horizontal(|ui| {
                            ui.add(egui::Label::new(txt_semi(&tr.title, 13.5, fg_pri)).truncate());
                            // Mini live spectrum bars on the right when playing and not in Game Mode
                            if snap.state.is_active() && !self.game_mode.is_active() {
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    let (sr, _) = ui
                                        .allocate_exact_size(Vec2::new(42.0, 14.0), Sense::hover());
                                    for b in 0..8usize {
                                        let amp = snap.spectrum[b * 4].clamp(0.12, 1.0);
                                        let bh = amp * 13.0;
                                        let bx = sr.left() + b as f32 * 5.0;
                                        ui.painter().rect_filled(
                                            Rect::from_min_size(
                                                Pos2::new(bx, sr.bottom() - bh),
                                                Vec2::new(3.0, bh),
                                            ),
                                            CornerRadius::same(1),
                                            fg_pri,
                                        );
                                    }
                                });
                            }
                        });
                        ui.add(egui::Label::new(txt_reg(tr.user.display_name(), 12.0, fg_sec)).truncate());
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            if icon_btn(
                                ui,
                                "mp_pr",
                                Icon::SkipBack,
                                Vec2::splat(26.0),
                                13.0,
                                Color32::TRANSPARENT,
                                SC_SURFACE_DARK,
                                Color32::WHITE,
                                Color32::WHITE,
                                13.0,
                            )
                            .clicked()
                            {
                                self.audio.prev_track();
                            }
                            if circle_play_btn(
                                ui,
                                "mp_pl",
                                snap.state.is_active(),
                                30.0,
                                Color32::WHITE,
                                SC_BG_DARK,
                            )
                            .clicked()
                            {
                                self.audio.toggle_play_pause();
                            }
                            if icon_btn(
                                ui,
                                "mp_nx",
                                Icon::SkipForward,
                                Vec2::splat(26.0),
                                13.0,
                                Color32::TRANSPARENT,
                                SC_SURFACE_DARK,
                                Color32::WHITE,
                                Color32::WHITE,
                                13.0,
                            )
                            .clicked()
                            {
                                self.audio.next_track();
                            }
                            ui.add_space(6.0);
                            let avail = ui.available_width();
                            let show_vol = avail >= 118.0;
                            let scr_w = if show_vol {
                                (avail - 64.0).max(52.0)
                            } else {
                                avail.max(64.0)
                            };
                            let prog = if snap.duration_secs > 0.1 {
                                (snap.position_secs / snap.duration_secs).clamp(0.0, 1.0) as f32
                            } else {
                                0.0
                            };
                            if let Some(sf) = sc_scrubber(
                                ui,
                                "mp_scr",
                                prog,
                                snap.buffered_fraction,
                                scr_w,
                                accent,
                            ) {
                                self.audio.seek_fraction(sf);
                            }
                            if show_vol {
                                ui.add_space(6.0);
                                let mut vol = snap.volume;
                                if sleek_slider(
                                    ui,
                                    "mp_vol",
                                    &mut vol,
                                    0.0..=1.0,
                                    52.0,
                                    Color32::WHITE,
                                ) {
                                    self.audio.set_volume(vol);
                                }
                            }
                        });
                    });
                });
            });
    }
}

/// Exact right-side width calculation for `draw_soundcloud_bottom_player`:
/// accounts for ALL 5 left-to-right controls (`mute`, `vol_sl`, `lyrics`, `dsp`, `sleep`)
/// PLUS track info (`artwork`, `title/artist`, `add_to_playlist`, `like`) so icons never overlap.
fn compute_bottom_player_right_width(
    narrow: bool,
    button: f32,
    transport_button: f32,
    vol_w: f32,
    spacing: f32,
    track_w: f32,
    has_track: bool,
) -> f32 {
    // Left cluster inside `right_rect`: mute(button) + vol_sl(vol_w) + lyrics(transport_button)
    // + dsp(transport_button) + sleep(button) + 4 inner gaps + breathing gap before track art
    let left_cluster =
        2.0 * button + 2.0 * transport_button + vol_w + 5.0 * spacing + 8.0;
    let track_cluster = if has_track {
        // Right-to-left cluster: like(transport_button) + add_pl(button) + [4 + track_w + 6] + art(30/26) + gaps
        transport_button
            + button
            + if narrow {
                26.0 + 3.0 * spacing
            } else {
                30.0 + track_w + 10.0 + 4.0 * spacing
            }
    } else {
        0.0
    };
    left_cluster + track_cluster + 4.0
}

#[cfg(test)]
mod bottom_player_layout_tests {
    use super::*;

    #[test]
    fn right_width_never_overlaps_sleep_icon_and_artwork() {
        for (narrow, button, transport_button, vol_w, spacing, track_w) in [
            (false, 26.0, 28.0, 60.0, 4.0, 156.0),
            (false, 26.0, 28.0, 60.0, 4.0, 124.0),
            (false, 26.0, 28.0, 42.0, 4.0, 76.0),
            (true, 22.0, 24.0, 30.0, 3.0, 0.0),
        ] {
            let total = compute_bottom_player_right_width(
                narrow,
                button,
                transport_button,
                vol_w,
                spacing,
                track_w,
                true,
            );
            let left_drawn = button + spacing + vol_w + spacing + transport_button + spacing + transport_button + spacing + button;
            let right_drawn = transport_button + spacing + button + spacing + if narrow {
                26.0
            } else {
                4.0 + track_w + 6.0 + 30.0 + 2.0 * spacing
            };
            assert!(
                total >= left_drawn + right_drawn + 6.0,
                "Overlap detected: total={total}, left={left_drawn}, right={right_drawn}"
            );
        }
    }
}
