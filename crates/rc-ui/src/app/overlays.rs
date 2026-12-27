use super::*;

impl RustsoundApp {

    pub(super) fn draw_overlays(&mut self, ctx: &Context, accent: Color32) {
        let screen = ctx.content_rect();

        if self.hub.show_search_preview && !self.cmd_palette.open && !self.mini_mode && !self.zen_mode {
            self.draw_live_search_preview(ctx, accent);
        }

        let dsp_t = self.anims.value(AnimSlot::DspDrawer, if self.dsp_open { 1.0 } else { 0.0 });
        if (self.dsp_open || dsp_t > 0.01) && !self.mini_mode && !self.zen_mode {
            let w = (screen.width() - 48.0).min(880.0);
            let slide_y = (1.0 - dsp_t) * 32.0;
            Area::new(Id::unique("rc_dsp_overlay"))
                .order(Order::Foreground)
                .interactable(self.dsp_open)
                .anchor(Align2::CENTER_BOTTOM, Vec2::new(0.0, -76.0 + slide_y))
                .show(ctx, |ui| {
                    ui.set_opacity(dsp_t.clamp(0.0, 1.0));
                    ui.set_width(w);
                    let sz_id = Id::unique("rc_dsp_measured_size");
                    let prev_h = ctx
                        .data(|d| d.get_temp::<f32>(sz_id))
                        .unwrap_or(360.0)
                        .clamp(120.0, (screen.height() - 120.0).max(200.0));
                    let dsp_rect = Rect::from_min_size(ui.cursor().min, Vec2::new(w, prev_h));
                    crate::gpu_glass::paint_liquid_glass_rect(
                        ctx,
                        ui.painter(),
                        dsp_rect,
                        crate::gpu_glass::LiquidGlassParams::obsidian_panel(
                            0x00A1_7A0E_0040,
                            18.0,
                            accent,
                            0.66,
                        ),
                    );
                    let start_y = ui.cursor().min.y;
                    render_dsp_drawer(
                        ui,
                        &self.audio,
                        &self.hub.api.storage(),
                        accent,
                        &mut self.dsp_open,
                    );
                    let actual_h = (ui.min_rect().bottom() - start_y).max(120.0);
                    ctx.data_mut(|d| d.insert_temp(sz_id, actual_h));
                });
        }

        let lyrics_t = self.anims.value(AnimSlot::LyricsDrawer, if self.lyrics_open { 1.0 } else { 0.0 });
        if (self.lyrics_open || lyrics_t > 0.01) && !self.mini_mode && !self.zen_mode {
            let snap_lyr = self.audio.snapshot();
            let hydrated_lyr: Option<rc_core::Track> = snap_lyr.current_track.as_ref().map(|tr_raw| {
                if tr_raw.title.trim().is_empty() || tr_raw.user.username.trim().is_empty() {
                    self.hub
                        .likes
                        .iter()
                        .chain(self.hub.history.iter())
                        .chain(self.hub.reels_tracks.iter())
                        .find(|c| c.id == tr_raw.id)
                        .cloned()
                        .or_else(|| {
                            ctx.data(|d| {
                                d.get_temp::<std::collections::HashMap<u64, rc_core::Track>>(
                                    Id::unique("rc_hydrated_tracks"),
                                )
                                .and_then(|m| m.get(&tr_raw.id).cloned())
                            })
                        })
                        .unwrap_or_else(|| tr_raw.clone())
                } else {
                    tr_raw.clone()
                }
            });
            let mut snap_lyr_view = snap_lyr.clone();
            snap_lyr_view.current_track = hydrated_lyr.clone();
            if self.lyrics_open
                && let Some(ref trk) = hydrated_lyr
            {
                self.hub.ensure_lyrics_for_track(trk, false);
            }
            let is_light_lyr = self.theme.classic_variant == crate::theme::ClassicVariant::Light
                && self.theme.mode == crate::theme::UiMode::CustomGlassStudio;
            let w = (screen.width() - 48.0).min(680.0);
            let h = (screen.height() - 150.0).clamp(320.0, 580.0);
            let slide_y = (1.0 - lyrics_t) * 36.0;
            let mut lyr_action = LyricsUiAction::None;
            // Adaptive subtle dim scrim matching active theme (no pitch-black wash on Light mode!)
            Area::new(Id::unique("rc_lyrics_scrim"))
                .order(Order::Foreground)
                .interactable(self.lyrics_open)
                .fixed_pos(screen.min)
                .show(ctx, |ui| {
                    let (sr, sresp) = ui.allocate_exact_size(screen.size(), Sense::click());
                    let scrim_col = if is_light_lyr {
                        Color32::from_rgba_unmultiplied(15, 23, 42, (58.0 * lyrics_t.clamp(0.0, 1.0)) as u8)
                    } else {
                        Color32::from_rgba_unmultiplied(5, 7, 12, (148.0 * lyrics_t.clamp(0.0, 1.0)) as u8)
                    };
                    ui.painter().rect_filled(sr, CornerRadius::ZERO, scrim_col);
                    if self.lyrics_open && sresp.clicked() {
                        self.lyrics_open = false;
                    }
                });
            Area::new(Id::unique("rc_lyrics_overlay"))
                .order(Order::Foreground)
                .interactable(self.lyrics_open)
                .anchor(Align2::CENTER_BOTTOM, Vec2::new(0.0, -82.0 + slide_y))
                .show(ctx, |ui| {
                    ui.set_opacity(lyrics_t.clamp(0.0, 1.0));
                    ui.set_width(w);
                    ui.set_max_height(h);
                    let lyr_rect = Rect::from_min_size(ui.cursor().min, Vec2::new(w, h));
                    ui.painter().add(egui::epaint::Shadow {
                        offset: [0, 18],
                        blur: 40,
                        spread: 0,
                        color: Color32::from_rgba_unmultiplied(0, 0, 0, (if is_light_lyr { 52.0 } else { 150.0 } * lyrics_t) as u8),
                    }.as_shape(lyr_rect, CornerRadius::same(20)));
                    // Adaptive opaque frosted panel — crisp on BOTH New Dark and New Light!
                    let panel_fill = if is_light_lyr {
                        Color32::from_rgba_unmultiplied(247, 249, 253, (244.0 * lyrics_t) as u8)
                    } else {
                        Color32::from_rgba_unmultiplied(12, 14, 20, (238.0 * lyrics_t) as u8)
                    };
                    let panel_rim = if is_light_lyr {
                        Color32::from_rgba_unmultiplied(15, 23, 42, 24)
                    } else {
                        Color32::from_rgba_unmultiplied(255, 255, 255, 28)
                    };
                    ui.painter().rect_filled(lyr_rect, CornerRadius::same(20), panel_fill);
                    ui.painter().rect_stroke(
                        lyr_rect,
                        CornerRadius::same(20),
                        Stroke::new(1.0, panel_rim),
                        egui::StrokeKind::Inside,
                    );
                    Frame::new()
                        .fill(Color32::TRANSPARENT)
                        .corner_radius(CornerRadius::same(20))
                        .inner_margin(Margin::symmetric(22, 16))
                        .show(ui, |ui| {
                            ui.set_min_height((h - 28.0).max(240.0));
                            ui.horizontal(|ui| {
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if icon_btn(
                                        ui,
                                        "lyr_drawer_close",
                                        Icon::Close,
                                        Vec2::splat(26.0),
                                        13.0,
                                        Color32::TRANSPARENT,
                                        if is_light_lyr { Color32::from_rgba_unmultiplied(15, 23, 42, 18) } else { Color32::from_rgba_unmultiplied(255, 255, 255, 24) },
                                        if is_light_lyr { Color32::from_rgb(72, 82, 102) } else { Color32::from_rgb(165, 170, 184) },
                                        if is_light_lyr { Color32::from_rgb(18, 22, 32) } else { Color32::WHITE },
                                        6.0,
                                    )
                                    .clicked()
                                    {
                                        self.lyrics_open = false;
                                    }
                                    if icon_btn(
                                        ui,
                                        "lyr_drawer_zen",
                                        Icon::Expand,
                                        Vec2::splat(26.0),
                                        13.0,
                                        Color32::TRANSPARENT,
                                        Color32::from_rgba_unmultiplied(255, 255, 255, 24),
                                        Color32::from_rgb(165, 170, 184),
                                        Color32::WHITE,
                                        6.0,
                                    )
                                    .on_hover_text(loc("Fullscreen Zen (F11)", "Полноэкранный режим (F11)"))
                                    .clicked()
                                    {
                                        self.lyrics_open = false;
                                        self.set_zen_mode(true, ctx);
                                    }
                                });
                            });
                            let whisper_state = crate::views::lyrics_view::WhisperPanelState {
                                running: self.hub.lyrics_whisper_running,
                                progress: self.hub.lyrics_whisper_progress.lock().clone(),
                                error: self.hub.lyrics_whisper_error.clone(),
                            };
                            lyr_action = render_lyrics_panel(
                                ui,
                                &snap_lyr_view,
                                &self.audio,
                                self.hub.current_lyrics.as_ref(),
                                self.hub.lyrics_loading,
                                accent,
                                false,
                                &whisper_state,
                                &mut self.lyrics_show_versions,
                            );
                        });
                });
            self.apply_lyrics_action(lyr_action, &snap_lyr);
        }

        render_add_to_playlist_modal(ctx, &mut self.hub, accent);
        let snap_now = self.audio.snapshot();
        render_sleep_timer_popup(
            ctx,
            &self.audio,
            &snap_now,
            &mut self.hub,
            &mut self.sleep_timer_open,
            self.sleep_timer_anchor,
        );
        render_close_confirm_modal(ctx, &mut self.close_ask_open, &self.audio);

        if !self.hub.toasts.is_empty() {
            let is_light_t = self.theme.classic_variant == crate::theme::ClassicVariant::Light
                && self.theme.mode == crate::theme::UiMode::CustomGlassStudio;
            // Sleek centered pill above bottom player bar (never covers "Сейчас играет" header!).
            Area::new(Id::unique("rc_toasts"))
                .order(Order::Tooltip)
                .interactable(false)
                .anchor(Align2::CENTER_BOTTOM, Vec2::new(0.0, -96.0))
                .show(ctx, |ui| {
                    ui.with_layout(Layout::bottom_up(Align::Center), |ui| {
                        for toast in self.hub.toasts.iter().rev().take(2) {
                            let age = toast.created.elapsed().as_secs_f32();
                            let entry = (toast.entered.elapsed().as_secs_f32() / 0.18).clamp(0.0, 1.0);
                            let exit = ((3.0 - age) / 0.28).clamp(0.0, 1.0);
                            let opacity = (entry * entry * (3.0 - 2.0 * entry)) * exit;
                            if entry < 1.0 || exit < 1.0 {
                                crate::anim::request_paced_repaint(ctx);
                            } else {
                                ctx.request_repaint_after(std::time::Duration::from_secs_f32((2.72 - age).max(0.0)));
                            }
                            let clean = toast
                                .text
                                .replace("Related tracks: ", "")
                                .replace("Stations based on ", "");
                            let bg = if is_light_t {
                                Color32::from_rgba_unmultiplied(248, 250, 254, 244)
                            } else {
                                Color32::from_rgba_unmultiplied(22, 26, 36, 238)
                            };
                            let rim = if is_light_t {
                                Color32::from_rgba_unmultiplied(15, 23, 42, 24)
                            } else {
                                Color32::from_rgba_unmultiplied(255, 255, 255, 30)
                            };
                            let fg = if is_light_t {
                                Color32::from_rgb(18, 22, 32)
                            } else {
                                Color32::from_rgb(245, 247, 252)
                            };
                            ui.scope(|ui| {
                                ui.set_opacity(opacity);
                                ui.add_space((1.0 - entry) * 6.0);
                                Frame::new()
                                    .fill(bg)
                                    .stroke(Stroke::new(1.0, rim))
                                    .corner_radius(CornerRadius::same(18))
                                    .inner_margin(Margin::symmetric(16, 8))
                                    .shadow(egui::epaint::Shadow {
                                        offset: [0, 6],
                                        blur: 18,
                                        spread: 0,
                                        color: Color32::from_rgba_unmultiplied(0, 0, 0, if is_light_t { 26 } else { 88 }),
                                    })
                                    .show(ui, |ui| {
                                        ui.set_max_width(380.0);
                                        ui.label(txt_med(clean, 13.0, fg));
                                    });
                            });
                            ui.add_space(6.0);
                        }
                    });
                });
        }
        if self.hub.security_challenge.is_some() {
            Area::new(Id::unique("sc_action_notice"))
                .order(Order::Foreground)
                .anchor(Align2::RIGHT_BOTTOM, Vec2::new(-16.0,-96.0))
                .show(ctx, |ui| {
                    Frame::new()
                        .fill(Color32::from_rgb(25, 26, 31))
                        .corner_radius(CornerRadius::same(16))
                        .inner_margin(Margin::same(24))
                        .show(ui, |ui| {
                            ui.set_width((screen.width() - 80.0).clamp(200.0, 480.0));
                            ui.heading("SoundCloud не подтвердил действие");
                            ui.add_space(12.0);
                            ui.label("Сервис запросил проверку. Пройди её в том же аккаунте на сайте и повтори действие.");
                            ui.add_space(16.0);
                            if ui.button("Открыть SoundCloud").clicked() {
                                self.hub.open_challenge_browser();
                            }
                            ui.horizontal_wrapped(|ui| {
                                if ui.button("Повторить операцию").clicked() {
                                    self.hub.retry_security_challenge();
                                }
                                if ui.button("Закрыть").clicked() || ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
                                    self.hub.security_challenge = None;
                                    ctx.request_repaint();
                                }
                            });
                        });
                });
        }
        if let Some((ref failed_track, _)) = self.hub.last_failed_like.clone() {
            Area::new(Id::unique("rc_failed_like_retry"))
                .order(Order::Tooltip)
                .anchor(Align2::RIGHT_BOTTOM, Vec2::new(-20.0, -138.0))
                .show(ctx, |ui| {
                    Frame::new()
                        .fill(Color32::from_rgba_unmultiplied(36, 20, 24, 248))
                        .stroke(Stroke::new(
                            1.0,
                            Color32::from_rgba_unmultiplied(248, 113, 113, 140),
                        ))
                        .corner_radius(CornerRadius::same(10))
                        .inner_margin(Margin::symmetric(12, 8))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                let short: String = failed_track.title.chars().take(24).collect();
                                ui.label(txt_med(
                                    format!(
                                        "{}: {short}",
                                        loc("Like sync failed", "Ошибка лайка")
                                    ),
                                    11.8,
                                    Color32::from_rgb(252, 165, 165),
                                ));
                                if ui.small_button(loc("Retry", "Повторить")).clicked() {
                                    self.hub.retry_last_failed_like();
                                }
                                if ui.small_button("×").clicked() {
                                    self.hub.last_failed_like = None;
                                }
                            });
                        });
                });
        }

        if self.hub.prefs.perf_hud_open {
            let m = self.perf.metrics();
            Area::new(Id::unique("rc_perf_monitor_hud"))
                .order(Order::Foreground)
                .anchor(Align2::RIGHT_TOP, Vec2::new(-14.0, 44.0))
                .show(ctx, |ui| {
                    Frame::new()
                        .fill(Color32::from_rgba_unmultiplied(12, 14, 18, 228))
                        .stroke(Stroke::new(
                            1.0,
                            Color32::from_rgba_unmultiplied(255, 255, 255, 36),
                        ))
                        .corner_radius(CornerRadius::same(10))
                        .inner_margin(Margin::symmetric(10, 8))
                        .show(ui, |ui| {
                            ui.set_width(248.0);
                            ui.horizontal(|ui| {
                                ui.label(txt_bold("Perf HUD", 11.5, accent));
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    if ui.small_button("×").clicked() {
                                        self.hub.prefs.perf_hud_open = false;
                                        self.hub.save_prefs();
                                    }
                                    if ui.small_button(loc("Reset", "Сброс")).clicked() {
                                        self.perf.reset_frame_peaks();
                                    }
                                });
                            });
                            let fps_col = if m.p95_frame_ms > 33.0 {
                                Color32::from_rgb(245, 180, 65)
                            } else {
                                Color32::from_rgb(52, 211, 153)
                            };
                            ui.label(txt_reg(
                                format!(
                                    "FPS: {:.0}  ({:.1}ms | p95 {:.1} | p99 {:.1} | max {:.1})",
                                    m.fps, m.current_frame_ms, m.p95_frame_ms, m.p99_frame_ms, m.max_frame_ms
                                ),
                                10.5,
                                fps_col,
                            ));
                            ui.label(txt_reg(
                                format!(
                                    "Hitches >50:{} >100:{} >250:{} >500:{}",
                                    m.hitch_50_count, m.hitch_100_count, m.hitch_250_count, m.hitch_500_count
                                ),
                                10.5,
                                Color32::from_rgb(205, 210, 220),
                            ));
                            ui.label(txt_reg(
                                format!(
                                    "Inbox: {}  ·  Img load: {}  ·  Tex: {} ({}h/{}ev)",
                                    m.inbox_queue_depth,
                                    m.active_image_loads,
                                    m.cached_textures,
                                    m.texture_cache_hits,
                                    m.texture_cache_evictions
                                ),
                                10.5,
                                Color32::from_rgb(185, 192, 206),
                            ));
                            ui.label(txt_reg(
                                format!(
                                    "SQLite: {:.1}/{:.1}ms  ·  RAM: {} MiB",
                                    m.sqlite_last_ms,
                                    m.sqlite_max_ms,
                                    m.ram_mib.map(|v| format!("{v:.0}")).unwrap_or_else(|| "—".into())
                                ),
                                10.5,
                                Color32::from_rgb(185, 192, 206),
                            ));
                            ui.label(txt_reg(
                                format!(
                                    "Audio buf: {:.1}s  ·  ur:{} lock:{} miss:{}",
                                    m.audio_buffered_secs,
                                    m.pcm_underruns,
                                    m.pcm_lock_misses,
                                    m.pcm_missing_pages
                                ),
                                10.5,
                                Color32::from_rgb(185, 192, 206),
                            ));
                        });
                });
        }

        if self.hub.show_auth_diagnostics {
            let mut open = true;
            egui::Window::new(loc("Diagnostics & Support Report", "Диагностика и отчёт поддержки"))
                .id(Id::unique("auth_diagnostics_window"))
                .open(&mut open)
                .collapsible(false)
                .default_width(660.0)
                .show(ctx, |ui| {
                    let ui_mode_label = match self.theme.mode {
                        UiMode::CustomGlassStudio => "Glass Studio",
                        _ => "Classic",
                    };
                    crate::views::settings_view::render_diagnostics_card(
                        ui,
                        &mut self.hub,
                        &self.audio,
                        &self.perf,
                        ui_mode_label,
                        accent,
                        Color32::from_rgb(24, 26, 33),
                        Color32::from_rgb(52, 57, 72),
                        Color32::WHITE,
                        Color32::from_rgb(174, 178, 191),
                        10.0,
                        Color32::from_rgba_unmultiplied(128, 132, 146, 28),
                        Color32::from_rgba_unmultiplied(128, 132, 146, 64),
                    );
                });
            if !open {
                self.hub.show_auth_diagnostics = false;
            }
        }

        if self.splash_reveal_veil > 0.005 {
            Area::new(Id::unique("splash_reveal_veil"))
                .order(Order::Tooltip)
                .interactable(false)
                .fixed_pos(screen.min)
                .show(ctx, |ui| {
                    let a = (self.splash_reveal_veil.clamp(0.0, 1.0) * 255.0).round() as u8;
                    ui.painter()
                        .rect_filled(screen, 0.0, Color32::from_rgba_unmultiplied(8, 9, 12, a));
                });
        }
    }

    /// Live Search Preview v2: tabs (Top/Tracks/Artists/Playlists), recent queries with delete ×,
    /// keyboard Up/Down + Enter navigation, and 1-click Track Radio!
    pub(super) fn draw_live_search_preview(&mut self, ctx: &Context, accent: Color32) {
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.hub.show_search_preview = false;
            return;
        }
        let tracks = self.hub.live_search_results.tracks.clone();
        let artists = self.hub.live_search_results.artists.clone();
        let playlists = self.hub.live_search_results.playlists.clone();
        let query_len = self.hub.search_query.trim().chars().count();

        // Keyboard Up/Down/Enter navigation across preview tracks
        let visible_track_count = tracks.len().min(6);
        if query_len >= 2 && visible_track_count > 0 {
            ctx.input(|i| {
                if i.key_pressed(egui::Key::ArrowDown) {
                    self.hub.live_search_cursor =
                        (self.hub.live_search_cursor + 1) % visible_track_count;
                } else if i.key_pressed(egui::Key::ArrowUp) {
                    self.hub.live_search_cursor = if self.hub.live_search_cursor == 0 {
                        visible_track_count - 1
                    } else {
                        self.hub.live_search_cursor - 1
                    };
                }
            });
            if ctx.input(|i| i.key_pressed(egui::Key::Enter) && i.modifiers.ctrl) {
                let idx = self.hub.live_search_cursor.min(visible_track_count - 1);
                self.audio.play_queue(tracks.clone(), idx);
                self.hub.show_search_preview = false;
                return;
            }
        }

        let screen = ctx.content_rect();
        let anchor = self.hub.search_anchor_rect.unwrap_or_else(|| {
            Rect::from_min_size(
                Pos2::new(screen.center().x - 210.0, 48.0),
                Vec2::new(420.0, 32.0),
            )
        });
        let popup_w = 456.0_f32.min(screen.width() - 32.0);
        let popup_x = anchor
            .left()
            .clamp(14.0, (screen.right() - popup_w - 14.0).max(14.0));
        let popup_y = (anchor.bottom() + 6.0).min(screen.bottom() - 120.0);

        let area_resp = Area::new(Id::unique("rc_live_search_popup"))
            .order(Order::Foreground)
            .fixed_pos(Pos2::new(popup_x, popup_y))
            .show(ctx, |ui| {
                let h_id = Id::unique("rc_live_search_h");
                let prev_h = ctx.data(|d| d.get_temp::<f32>(h_id)).unwrap_or(320.0).clamp(120.0, (screen.height() - popup_y - 24.0).max(160.0));
                let pr = Rect::from_min_size(Pos2::new(popup_x, popup_y), Vec2::new(popup_w, prev_h));
                ui.painter().add(egui::epaint::Shadow {
                    offset: [0, 14],
                    blur: 32,
                    spread: 0,
                    color: Color32::from_rgba_unmultiplied(0, 0, 0, 140),
                }.as_shape(pr, CornerRadius::same(16)));
                let lp = crate::gpu_glass::LiquidGlassParams::obsidian_panel(
                    0x00A1_7A0E_0084,
                    16.0,
                    Color32::from_rgb(245, 246, 250),
                    0.90,
                );
                crate::gpu_glass::paint_liquid_glass_rect(ctx, ui.painter(), pr, lp);
                let fr = Frame::new()
                    .fill(Color32::TRANSPARENT)
                    .corner_radius(CornerRadius::same(16))
                    .inner_margin(Margin::same(14))
                    .show(ui, |ui| {
                        ui.set_width(popup_w - 24.0);
                        ui.horizontal(|ui| {
                            ui.label(txt_semi(
                                if query_len < 2 {
                                    tr("search.recent")
                                } else {
                                    tr("search.closest_results")
                                },
                                12.0,
                                SC_TEXT_SECONDARY_DARK,
                            ));
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if icon_btn(
                                    ui,
                                    "lsp_close",
                                    Icon::Close,
                                    Vec2::splat(22.0),
                                    12.0,
                                    Color32::TRANSPARENT,
                                    SC_HOVER_DARK,
                                    SC_TEXT_SECONDARY_DARK,
                                    Color32::WHITE,
                                    5.0,
                                )
                                .clicked()
                                {
                                    self.hub.show_search_preview = false;
                                }
                                if self.hub.live_search_loading {
                                    ui.spinner();
                                }
                            });
                        });

                        // Recent search history when query is empty/short
                        if query_len < 2 {
                            ui.add_space(6.0);
                            let recents = self.hub.recent_searches.clone();
                            if recents.is_empty() {
                                ui.label(txt_reg(
                                    tr("search.placeholder"),
                                    12.0,
                                    SC_TEXT_SECONDARY_DARK,
                                ));
                                return;
                            }
                            for (i, q_hist) in recents.iter().enumerate() {
                                ui.horizontal(|ui| {
                                    if ui
                                        .add(
                                            egui::Button::new(txt_med(
                                                q_hist,
                                                12.5,
                                                Color32::WHITE,
                                            ))
                                            .frame(false),
                                        )
                                        .clicked()
                                    {
                                        self.hub.search_query = q_hist.clone();
                                        self.hub.run_search();
                                    }
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        if icon_btn(
                                            ui,
                                            ("lsp_del_h", i),
                                            Icon::Close,
                                            Vec2::splat(20.0),
                                            10.0,
                                            Color32::TRANSPARENT,
                                            SC_HOVER_DARK,
                                            SC_TEXT_SECONDARY_DARK,
                                            Color32::WHITE,
                                            5.0,
                                        )
                                        .clicked()
                                        {
                                            self.hub.delete_recent_search(q_hist);
                                        }
                                    });
                                });
                            }
                            return;
                        }

                        // Filter tabs: Top / Tracks / Artists / Playlists
                        ui.add_space(6.0);
                        let tabs = [
                            tr("search.tab_best"),
                            tr("search.tab_tracks"),
                            tr("search.tab_artists"),
                            tr("search.tab_playlists"),
                        ];
                        ui.horizontal(|ui| {
                            for (ti, tl) in tabs.iter().enumerate() {
                                let act = self.hub.live_search_tab == ti;
                                if pill_btn(
                                    ui,
                                    ("lsp_tab", ti),
                                    tl,
                                    None,
                                    Vec2::new(72.0, 24.0),
                                    if act {
                                        accent
                                    } else {
                                        Color32::from_rgba_unmultiplied(255, 255, 255, 14)
                                    },
                                    Color32::from_rgba_unmultiplied(255, 255, 255, 28),
                                    Color32::WHITE,
                                    None,
                                    12.0,
                                )
                                .clicked()
                                {
                                    self.hub.live_search_tab = ti;
                                }
                            }
                        });
                        ui.add_space(8.0);

                        if tracks.is_empty() && artists.is_empty() && playlists.is_empty() {
                            if self.hub.live_search_loading {
                                ui.label(txt_reg(
                                    tr("search.searching"),
                                    12.5,
                                    SC_TEXT_SECONDARY_DARK,
                                ));
                            } else {
                                ui.label(txt_reg(
                                    tr("search.no_results"),
                                    12.5,
                                    SC_TEXT_SECONDARY_DARK,
                                ));
                            }
                            return;
                        }

                        let show_tracks =
                            self.hub.live_search_tab == 0 || self.hub.live_search_tab == 1;
                        let show_artists =
                            self.hub.live_search_tab == 0 || self.hub.live_search_tab == 2;
                        let show_playlists =
                            self.hub.live_search_tab == 0 || self.hub.live_search_tab == 3;

                        ScrollArea::vertical()
                            .max_height(350.0)
                            .auto_shrink([false, true])
                            .show(ui, |ui| {
                                if show_tracks && !tracks.is_empty() {
                                    let limit = if self.hub.live_search_tab == 1 { 7 } else { 4 };
                                    for (idx, trk) in tracks.iter().take(limit).enumerate() {
                                        let selected = idx == self.hub.live_search_cursor;
                                        let row_resp = Frame::new()
                                            .fill(if selected {
                                                Color32::from_rgba_unmultiplied(255, 255, 255, 18)
                                            } else {
                                                Color32::TRANSPARENT
                                            })
                                            .corner_radius(CornerRadius::same(7))
                                            .inner_margin(Margin::symmetric(6, 5))
                                            .show(ui, |ui| {
                                                ui.horizontal(|ui| {
                                                    draw_artwork(
                                                        ui,
                                                        &mut self.images,
                                                        trk.small_artwork_url().as_deref(),
                                                        36.0,
                                                        4.0,
                                                        accent,
                                                        false,
                                                    );
                                                    ui.add_space(8.0);
                                                    ui.vertical(|ui| {
                                                        let t_short: String =
                                                            trk.title.chars().take(30).collect();
                                                        ui.label(txt_semi(
                                                            t_short,
                                                            12.5,
                                                            Color32::WHITE,
                                                        ));
                                                        let a_short: String = trk
                                                            .user
                                                            .display_name()
                                                            .chars()
                                                            .take(24)
                                                            .collect();
                                                        ui.label(txt_reg(
                                                            a_short,
                                                            11.0,
                                                            SC_TEXT_SECONDARY_DARK,
                                                        ));
                                                    });
                                                    ui.with_layout(
                                                        Layout::right_to_left(Align::Center),
                                                        |ui| {
                                                            if icon_btn(
                                                                ui,
                                                                ("lsp_info", trk.id),
                                                                Icon::ChevronRight,
                                                                Vec2::splat(24.0),
                                                                13.0,
                                                                Color32::TRANSPARENT,
                                                                SC_SURFACE_DARK,
                                                                SC_TEXT_SECONDARY_DARK,
                                                                Color32::WHITE,
                                                                5.0,
                                                            )
                                                            .clicked()
                                                            {
                                                                self.hub.show_search_preview =
                                                                    false;
                                                                self.hub
                                                                    .open_track_hero(trk.clone());
                                                            }
                                                            if pill_btn(
                                                                ui,
                                                                ("lsp_rad", trk.id),
                                                                &tr("search.start_radio"),
                                                                None,
                                                                Vec2::new(50.0, 22.0),
                                                                Color32::from_rgba_unmultiplied(
                                                                    255, 255, 255, 14,
                                                                ),
                                                                Color32::from_rgba_unmultiplied(
                                                                    255, 255, 255, 30,
                                                                ),
                                                                accent,
                                                                None,
                                                                10.0,
                                                            )
                                                            .clicked()
                                                            {
                                                                self.hub.show_search_preview =
                                                                    false;
                                                                self.hub.start_track_radio(
                                                                    trk.clone(),
                                                                    self.audio.clone(),
                                                                );
                                                            }
                                                        },
                                                    );
                                                });
                                            })
                                            .response;
                                        let click = ui.interact(
                                            row_resp.rect,
                                            ui.scope_id().with(("lsp_tr_clk", trk.id, idx)),
                                            Sense::click(),
                                        );
                                        if click.hovered() {
                                            ui.ctx()
                                                .set_cursor_icon(egui::CursorIcon::PointingHand);
                                            self.hub.live_search_cursor = idx;
                                        }
                                        if click.clicked() {
                                            self.audio.play_queue(tracks.clone(), idx);
                                            self.hub.show_search_preview = false;
                                        }
                                    }
                                }

                                if show_artists && !artists.is_empty() {
                                    ui.add_space(6.0);
                                    ui.label(txt_semi(
                                        tr("search.tab_artists"),
                                        11.0,
                                        SC_TEXT_SECONDARY_DARK,
                                    ));
                                    ui.add_space(4.0);
                                    let lim = if self.hub.live_search_tab == 2 { 6 } else { 2 };
                                    for art in artists.iter().take(lim) {
                                        let r = Frame::new()
                                            .inner_margin(Margin::symmetric(6, 4))
                                            .show(ui, |ui| {
                                                ui.horizontal(|ui| {
                                                    draw_artwork(
                                                        ui,
                                                        &mut self.images,
                                                        art.avatar_hq().as_deref(),
                                                        28.0,
                                                        14.0,
                                                        accent,
                                                        false,
                                                    );
                                                    ui.add_space(8.0);
                                                    ui.label(txt_med(
                                                        art.display_name(),
                                                        12.5,
                                                        Color32::WHITE,
                                                    ));
                                                });
                                            })
                                            .response;
                                        let clk = ui.interact(
                                            r.rect,
                                            ui.scope_id().with(("lsp_a", art.id)),
                                            Sense::click(),
                                        );
                                        if clk.clicked() {
                                            self.hub.show_search_preview = false;
                                            self.hub.open_artist(art.id);
                                        }
                                    }
                                }

                                if show_playlists && !playlists.is_empty() {
                                    ui.add_space(6.0);
                                    ui.label(txt_semi(
                                        tr("search.tab_playlists"),
                                        11.0,
                                        SC_TEXT_SECONDARY_DARK,
                                    ));
                                    ui.add_space(4.0);
                                    let lim = if self.hub.live_search_tab == 3 { 6 } else { 2 };
                                    for pl in playlists.iter().take(lim) {
                                        let r = Frame::new()
                                            .inner_margin(Margin::symmetric(6, 4))
                                            .show(ui, |ui| {
                                                ui.horizontal(|ui| {
                                                    draw_artwork(
                                                        ui,
                                                        &mut self.images,
                                                        pl.best_artwork_url().as_deref(),
                                                        28.0,
                                                        4.0,
                                                        accent,
                                                        false,
                                                    );
                                                    ui.add_space(8.0);
                                                    let pshort: String =
                                                        pl.title.chars().take(34).collect();
                                                    ui.label(txt_med(pshort, 12.5, Color32::WHITE));
                                                });
                                            })
                                            .response;
                                        let clk = ui.interact(
                                            r.rect,
                                            ui.scope_id().with(("lsp_p", pl.id)),
                                            Sense::click(),
                                        );
                                        if clk.clicked() {
                                            self.hub.show_search_preview = false;
                                            self.hub.open_playlist(pl.id);
                                        }
                                    }
                                }
                            });

                        ui.add_space(8.0);
                        let all_lbl = format!(
                            "{} «{}»",
                            tr("search.show_all"),
                            self.hub.search_query.trim()
                        );
                        if pill_btn(
                            ui,
                            "lsp_show_all",
                            &all_lbl,
                            Some(Icon::Search),
                            Vec2::new(popup_w - 28.0, 32.0),
                            SC_SURFACE_DARK,
                            Color32::from_rgb(64, 64, 70),
                            Color32::WHITE,
                            None,
                            6.0,
                        )
                        .clicked()
                        {
                            self.hub.run_search();
                        }
                    });
                ctx.data_mut(|d| d.insert_temp(h_id, fr.response.rect.height()));
            });

        if ctx.input(|i| i.pointer.primary_clicked())
            && let Some(pos) = ctx.input(|i| i.pointer.interact_pos())
            && !area_resp.response.rect.contains(pos)
            && !anchor.contains(pos)
        {
            self.hub.show_search_preview = false;
        }
    }
}
