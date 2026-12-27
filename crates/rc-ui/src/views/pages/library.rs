use super::*;

/// Единая страница `Library` (`Лайки`, `Плейлисты`, `История`, `Оффлайн`, `Локальные ПК`).
pub(super) fn render_library_page(
    ui: &mut Ui,
    hub: &mut DataHub,
    audio: &Arc<AudioEngine>,
    snap: &PlaybackSnapshot,
    images: &mut ImageStore,
    vis: &PageVisuals,
) {
    ui.add_space(6.0);
    // Unified Apple / Yandex Music gliding pill tabs (zero harsh 1px line, zero raw selectable_label!).
    let lib_labels = [
        LibraryTab::Likes.title(),
        LibraryTab::Playlists.title(),
        LibraryTab::History.title(),
        LibraryTab::Offline.title(),
        LibraryTab::Local.title(),
        loc("My reposts", "Мои репосты"),
    ];
    let lib_active = if hub.archive_open {
        Some(5)
    } else {
        Some(match hub.library_tab {
            LibraryTab::Likes => 0,
            LibraryTab::Playlists => 1,
            LibraryTab::History => 2,
            LibraryTab::Offline => 3,
            LibraryTab::Local => 4,
        })
    };
    let bar_w = ui.available_width().min(620.0);
    let bar_rect = ui.allocate_exact_size(Vec2::new(bar_w, 38.0), Sense::hover()).0;
    ui.painter().rect_filled(
        bar_rect,
        CornerRadius::same(19),
        Color32::from_rgba_unmultiplied(255, 255, 255, 14),
    );
    ui.painter().rect_stroke(
        bar_rect,
        CornerRadius::same(19),
        Stroke::new(0.8, Color32::from_rgba_unmultiplied(255, 255, 255, 20)),
        egui::StrokeKind::Inside,
    );
    let (lib_clicked, _) = crate::kit::liquid_sliding_pill_bar(
        ui,
        "lib_top_slide_tabs",
        bar_rect.shrink2(Vec2::new(3.0, 3.0)),
        &lib_labels,
        lib_active,
        12.5,
        Color32::from_rgba_unmultiplied(255, 255, 255, 44),
        Color32::WHITE,
        Color32::from_rgba_unmultiplied(212, 216, 226, 195),
        true,
    );
    if let Some(ci) = lib_clicked {
        if ci == 5 {
            hub.archive_open = true;
            hub.play_all_pending = None;
            if hub.archive.is_none() {
                hub.load_archive();
            }
        } else {
            let tab = match ci {
                0 => LibraryTab::Likes,
                1 => LibraryTab::Playlists,
                2 => LibraryTab::History,
                3 => LibraryTab::Offline,
                _ => LibraryTab::Local,
            };
            hub.archive_open = false;
            hub.library_tab = tab;
            match tab {
                LibraryTab::History if hub.history.is_empty() => hub.load_history(),
                LibraryTab::Offline => hub.reload_offline_list(),
                LibraryTab::Local => hub.rescan_local_tracks(),
                _ => {}
            }
        }
    }
    if hub.archive_open {
        ui.add_space(14.0);
        let list = hub.archive.clone().unwrap_or_default();
        ui.horizontal_wrapped(|ui| {
            ui.label(txt_bold(
                format!("{} ({})", loc("Reposted tracks", "Репосты треков"), list.len()),
                20.0,
                vis.text_primary,
            ));
            if hub.archive_loading {
                ui.spinner();
            } else if pill_btn(
                ui,
                "arch_ref",
                loc("Refresh", "Обновить"),
                Some(Icon::Refresh),
                Vec2::new(108.0, 30.0),
                Color32::from_rgba_unmultiplied(255, 255, 255, 16),
                Color32::from_rgba_unmultiplied(255, 255, 255, 30),
                vis.text_primary,
                None,
                15.0,
            )
            .clicked()
            {
                hub.load_archive();
            }
            if !list.is_empty()
                && pill_btn(
                    ui,
                    "arch_play_all",
                    loc("Play all", "Слушать всё"),
                    Some(Icon::Play),
                    Vec2::new(124.0, 30.0),
                    Color32::from_rgb(245, 246, 250),
                    Color32::from_rgb(228, 230, 236),
                    Color32::from_rgb(13, 15, 20),
                    None,
                    15.0,
                )
                .clicked()
            {
                audio.play_queue(list.as_ref().clone(), 0);
            }
        });
        ui.add_space(12.0);
        ScrollArea::vertical().id_salt("my_reposts").show(ui, |ui| {
            let sets = hub.archive_sets.clone();
            if !sets.is_empty() {
                ui.label(txt_semi(
                    format!("{} ({})", loc("Playlists", "Плейлисты"), sets.len()),
                    16.0,
                    vis.text_primary,
                ));
                ui.add_space(8.0);
                draw_borderless_playlist_row(ui, 8801, &sets, hub, images, vis);
                ui.add_space(18.0);
            }
            draw_track_collection(ui, &list, hub, audio, snap, images, vis);
            ui.add_space(120.0);
        });
        return;
    }
    ui.add_space(18.0);

    ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| match hub.library_tab {
            LibraryTab::Likes => {
                ui.horizontal_wrapped(|ui| {
                    ui.label(txt_bold(
                        format!("{} ({})", loc("Liked Tracks", "Лайкнутые треки"), hub.likes.len()),
                        22.0,
                        vis.text_primary,
                    ));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if hub.play_all_pending.is_some() {
                            if pill_btn(
                                ui,
                                "likes_cancel_all",
                                loc("Cancel", "Отмена"),
                                Some(Icon::Close),
                                Vec2::new(96.0, 32.0),
                                Color32::from_rgba_unmultiplied(255, 255, 255, 18),
                                Color32::from_rgba_unmultiplied(255, 255, 255, 34),
                                vis.text_primary,
                                None,
                                16.0,
                            )
                            .clicked()
                            {
                                hub.play_all_pending = None;
                            }
                            ui.spinner();
                        } else if !hub.likes.is_empty()
                            && pill_btn(
                                ui,
                                "likes_play_all",
                                loc("Play all", "Слушать всё"),
                                Some(Icon::Play),
                                Vec2::new(132.0, 32.0),
                                Color32::from_rgb(245, 246, 250),
                                Color32::from_rgb(228, 230, 236),
                                Color32::from_rgb(13, 15, 20),
                                None,
                                16.0,
                            )
                            .clicked()
                        {
                            hub.play_all_pending = Some((audio.radio_generation(), hub.likes_filter_query.clone(), hub.likes_sort));
                            hub.tick_play_all(audio);
                        }
                    });
                });

                // Calm rounded filter bar + subtle smoked-glass sort pills (no blinding solid white box!)
                ui.add_space(12.0);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 10.0;
                    sc_search_box(
                        ui,
                        &mut hub.likes_filter_query,
                        loc("Filter in likes...", "Поиск в лайках..."),
                        250.0,
                        Color32::from_rgba_unmultiplied(255, 255, 255, 14),
                        vis.text_primary,
                        vis.text_secondary,
                        16.0,
                    );
                    let modes = [
                        TrackSortMode::Newest,
                        TrackSortMode::Oldest,
                        TrackSortMode::Title,
                        TrackSortMode::Artist,
                        TrackSortMode::Duration,
                    ];
                    let labels = [
                        loc("Newest", "Новые"),
                        loc("Oldest", "Старые"),
                        loc("A–Z", "Название"),
                        loc("Artist", "Артист"),
                        loc("Length", "Длительность"),
                    ];
                    let cur = modes.iter().position(|m| *m == hub.likes_sort);
                    let sort_w = 408.0_f32.min(ui.available_width().max(260.0));
                    let sort_rect = ui.allocate_exact_size(Vec2::new(sort_w, 32.0), Sense::hover()).0;
                    ui.painter().rect_filled(
                        sort_rect,
                        CornerRadius::same(16),
                        Color32::from_rgba_unmultiplied(255, 255, 255, 12),
                    );
                    let (sc, _) = crate::kit::liquid_sliding_pill_bar(
                        ui,
                        "likes_sort_slide",
                        sort_rect.shrink2(Vec2::new(3.0, 3.0)),
                        &labels,
                        cur,
                        12.0,
                        Color32::from_rgba_unmultiplied(255, 255, 255, 42),
                        Color32::WHITE,
                        Color32::from_rgba_unmultiplied(208, 212, 224, 190),
                        true,
                    );
                    if let Some(i) = sc {
                        hub.likes_sort = modes[i];
                    }
                });

                ui.add_space(14.0);
                if hub.loading_likes && hub.likes.is_empty() {
                    ui.spinner();
                } else {
                    let list = hub.filtered_likes_arc();
                    draw_track_collection(ui, &list, hub, audio, snap, images, vis);

                    if hub.likes_next_href.is_some() {
                        ui.add_space(14.0);
                        ui.vertical_centered(|ui| {
                            if pill_btn(
                                ui,
                                "likes_load_more",
                                if hub.loading_likes { loc("Loading...", "Загружаем...") } else { loc("Load more likes", "Загрузить ещё лайки") },
                                None,
                                Vec2::new(180.0, 34.0),
                                vis.surface_btn,
                                vis.surface_hover,
                                vis.text_primary,
                                None,
                                17.0,
                            )
                            .clicked()
                            {
                                hub.load_more_likes();
                            }
                        });
                    }
                }
                ui.add_space(120.0);
            }
            LibraryTab::Playlists => {
                ui.horizontal_wrapped(|ui| {
                    ui.label(txt_bold(
                        format!("{} ({})", loc("Playlists & Albums", "Плейлисты и альбомы"), hub.playlists.len()),
                        19.0,
                        vis.text_primary,
                    ));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if pill_btn(
                            ui,
                            "lib_create_local_pl_go",
                            loc("Local Playlist (Offline)", "Локальный плейлист"),
                            Some(Icon::Folder),
                            Vec2::new(168.0, 30.0),
                            vis.surface_btn,
                            vis.surface_hover,
                            vis.text_primary,
                            None,
                            15.0,
                        )
                        .clicked()
                            && !hub.new_playlist_title.trim().is_empty()
                        {
                            let title = std::mem::take(&mut hub.new_playlist_title);
                            hub.create_local_playlist(title, Vec::new());
                        }
                        if pill_btn(
                            ui,
                            "lib_create_pl_go",
                            loc("Create Playlist", "Создать в SoundCloud"),
                            Some(Icon::Plus),
                            Vec2::new(168.0, 30.0),
                            Color32::WHITE,
                            Color32::from_rgb(232, 232, 238),
                            contrast_fg(Color32::WHITE),
                            None,
                            15.0,
                        )
                        .clicked()
                            && !hub.new_playlist_title.trim().is_empty()
                        {
                            let title = hub.new_playlist_title.clone();
                            hub.create_playlist_with_tracks(title, Vec::new(), hub.new_playlist_public);
                        }
                        ui.add(
                            egui::TextEdit::singleline(&mut hub.new_playlist_title)
                                .desired_width(190.0)
                                .hint_text(loc("New playlist name...", "Название нового плейлиста...")),
                        );
                    });
                });
                ui.add_space(14.0);
                if hub.loading_playlists && hub.playlists.is_empty() {
                    ui.spinner();
                } else {
                    let pls = hub.playlists.clone();
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(18.0, 22.0);
                        for pl in pls {
                            draw_borderless_playlist_tile(ui, &pl, hub, images, vis);
                        }
                    });
                }
                if let Some(ref corrupt_err) = hub.local_playlists_corrupt_error.clone() {
                    ui.add_space(12.0);
                    Frame::new()
                        .fill(Color32::from_rgba_unmultiplied(248, 113, 113, 28))
                        .stroke(Stroke::new(
                            1.0,
                            Color32::from_rgba_unmultiplied(248, 113, 113, 120),
                        ))
                        .corner_radius(CornerRadius::same(10))
                        .inner_margin(Margin::same(12))
                        .show(ui, |ui| {
                            ui.label(txt_semi(
                                loc(
                                    "Corrupted local playlists storage detected (backup saved)",
                                    "Обнаружено повреждение локальных плейлистов (резервная копия сохранена)",
                                ),
                                13.0,
                                Color32::from_rgb(252, 165, 165),
                            ));
                            ui.label(txt_reg(corrupt_err, 11.5, vis.text_secondary));
                            ui.add_space(6.0);
                            if ui
                                .button(loc(
                                    "Reset corrupted local playlists list",
                                    "Сбросить повреждённый список (после бэкапа)",
                                ))
                                .clicked()
                            {
                                hub.reset_corrupt_local_playlists();
                            }
                        });
                }
                if !hub.local_playlists.is_empty() {
                    ui.add_space(18.0);
                    ui.label(txt_bold(
                        format!(
                            "{} ({})",
                            loc("Local Playlists (Offline)", "Локальные плейлисты (офлайн)"),
                            hub.local_playlists.len()
                        ),
                        16.0,
                        vis.text_primary,
                    ));
                    ui.add_space(8.0);
                    let local_pls = hub.local_playlists.clone();
                    for lp in local_pls {
                        Frame::new()
                            .fill(vis.surface_btn)
                            .corner_radius(CornerRadius::same(10))
                            .inner_margin(Margin::symmetric(12, 8))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.label(txt_semi(&lp.title, 13.5, vis.text_primary));
                                    ui.label(txt_reg(
                                        format!("· Локальный · {} треков", lp.tracks.len()),
                                        11.5,
                                        vis.text_secondary,
                                    ));
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        if pill_btn(
                                            ui,
                                            ("lp_del", lp.id),
                                            loc("Delete", "Удалить"),
                                            None,
                                            Vec2::new(78.0, 26.0),
                                            Color32::from_rgba_unmultiplied(220, 65, 75, 42),
                                            Color32::from_rgba_unmultiplied(220, 65, 75, 80),
                                            Color32::from_rgb(248, 130, 138),
                                            None,
                                            6.0,
                                        )
                                        .clicked()
                                        {
                                            hub.delete_local_playlist(lp.id);
                                        }
                                        if pill_btn(
                                            ui,
                                            ("lp_sync", lp.id),
                                            loc("Sync to SC", "В SoundCloud"),
                                            None,
                                            Vec2::new(104.0, 26.0),
                                            vis.surface_hover,
                                            vis.surface_hover,
                                            vis.text_primary,
                                            None,
                                            6.0,
                                        )
                                        .clicked()
                                        {
                                            hub.sync_local_playlist_to_soundcloud(lp.id);
                                        }
                                        if !lp.tracks.is_empty()
                                            && pill_btn(
                                                ui,
                                                ("lp_play", lp.id),
                                                loc("Play", "Слушать"),
                                                Some(Icon::Play),
                                                Vec2::new(92.0, 26.0),
                                                vis.wave_accent,
                                                vis.wave_accent,
                                                Color32::WHITE,
                                                None,
                                                6.0,
                                            )
                                            .clicked()
                                        {
                                            audio.play_queue(lp.tracks.clone(), 0);
                                        }
                                    });
                                });
                            });
                        ui.add_space(6.0);
                    }
                }
                ui.add_space(120.0);
            }
            LibraryTab::History => {
                ui.label(txt_bold(loc("Recently Played", "Недавно прослушанные"), 19.0, vis.text_primary));
                ui.add_space(14.0);
                if hub.loading_history && hub.history.is_empty() {
                    ui.spinner();
                } else {
                    let h = hub.history_arc();
                    let key = ui.scope_id().with("history_mix");
                    let mut mode = ui.data(|d| d.get_temp::<usize>(key)).unwrap_or_default();
                    ui.horizontal_wrapped(|ui| {
                        for (n, name) in [loc("All", "Все"), loc("Liked", "Любимые"),
                            loc("Rediscover", "Не в лайках"), loc("Long mixes", "Миксы от 15 мин"),
                            loc("Artist mix", "По одному от артиста")].iter().enumerate() {
                            ui.selectable_value(&mut mode, n, *name);
                        }
                    });
                    ui.data_mut(|d| d.insert_temp(key,mode));
                    ui.add_space(10.0);
                    if mode == 0 {
                        draw_track_collection(ui, &h, hub, audio, snap, images, vis);
                    } else {
                        let mut artists = std::collections::HashSet::new();
                        let tracks: Vec<_> = h.iter().filter(|t| match mode {
                            1 => hub.liked_ids.contains(&t.id),
                            2 => !hub.liked_ids.contains(&t.id),
                            3 => t.duration >= 900_000,
                            _ => artists.insert(t.user.id),
                        }).cloned().collect();
                        if tracks.is_empty() { ui.label(loc("No matches", "Нет подходящих треков")); }
                        draw_track_collection(ui, &tracks, hub, audio, snap, images, vis);
                    }
                }
                ui.add_space(120.0);
            }
            LibraryTab::Offline => {
                let total_bytes: u64 = hub.offline.iter().map(|e| e.file_size_bytes).sum();
                let total_mb = total_bytes as f64 / (1024.0 * 1024.0);
                ui.horizontal(|ui| {
                    ui.label(txt_bold(
                        format!(
                            "{} ({} · {:.1} MB)",
                            loc("Saved Offline", "Скачано для оффлайна"),
                            hub.offline.len(),
                            total_mb
                        ),
                        19.0,
                        vis.text_primary,
                    ));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if pill_btn(
                            ui,
                            "off_open_dir",
                            loc("Open Folder", "Открыть папку"),
                            Some(Icon::Folder),
                            Vec2::new(138.0, 30.0),
                            vis.surface_btn,
                            vis.surface_hover,
                            vis.text_primary,
                            None,
                            6.0,
                        )
                        .clicked()
                        {
                            let _ = std::process::Command::new("explorer")
                                .arg(&hub.api.storage().paths().downloads_dir)
                                .spawn();
                        }
                    });
                });
                ui.add_space(14.0);
                if hub.offline.is_empty() {
                    ui.label(txt_reg(
                        loc("No saved tracks", "Нет сохранённых треков"),
                        13.0,
                        vis.text_secondary,
                    ));
                } else {
                    let queue = hub.offline_queue_arc();
                    let sizes: Vec<u64> = hub.offline.iter().map(|e| e.file_size_bytes).collect();
                    let mut remove_id = None;
                    draw_virtualized_clean_rows_with_sizes(
                        ui,
                        &queue,
                        Some(&sizes),
                        hub,
                        audio,
                        snap,
                        images,
                        vis,
                        Some(&mut remove_id),
                    );
                    if let Some(tid) = remove_id {
                        hub.remove_offline_track(tid);
                    }
                }
                ui.add_space(120.0);
            }
            LibraryTab::Local => {
                ui.horizontal(|ui| {
                    ui.label(txt_bold(
                        format!("{} ({})", loc("Local PC Music", "Локальные треки с ПК"), hub.local_tracks.len()),
                        19.0,
                        vis.text_primary,
                    ));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if !hub.local_tracks.is_empty()
                            && pill_btn(
                                ui,
                                "play_all_local",
                                loc("Play All", "Слушать всё"),
                                Some(Icon::Play),
                                Vec2::new(124.0, 30.0),
                                Color32::WHITE,
                                Color32::from_rgb(232, 232, 238),
                                contrast_fg(Color32::WHITE),
                                None,
                                15.0,
                            )
                            .clicked()
                        {
                            audio.play_queue(hub.local_tracks.clone(), 0);
                        }
                        if pill_btn(
                            ui,
                            "lib_add_local_dir",
                            loc("Add Folder...", "Добавить папку..."),
                            Some(Icon::Folder),
                            Vec2::new(146.0, 30.0),
                            vis.surface_btn,
                            vis.surface_hover,
                            vis.text_primary,
                            None,
                            15.0,
                        )
                        .clicked()
                            && let Some(dir) = rfd::FileDialog::new().pick_folder() {
                                let p = dir.to_string_lossy().to_string();
                                if !hub.prefs.local_music_folders.contains(&p) {
                                    hub.prefs.local_music_folders.push(p);
                                    hub.save_prefs();
                                    hub.rescan_local_tracks();
                                }
                            }
                    });
                });
                ui.add_space(14.0);
                if hub.local_tracks.is_empty() {
                    ui.label(txt_reg(
                        loc(
                            "Click «Add Folder...» to include your local MP3 / FLAC / WAV / M4A files in Rustsound.",
                            "Нажми «Добавить папку...», чтобы подключить локальные MP3 / FLAC / WAV / M4A с компьютера и слушать их с DSP.",
                        ),
                        13.0,
                        vis.text_secondary,
                    ));
                } else {
                    let list = hub.local_tracks_arc();
                    draw_virtualized_clean_rows(ui, &list, hub, audio, snap, images, vis, None);
                }
                ui.add_space(120.0);
            }
        });
}

/// Поиск SoundCloud.
pub(super) fn render_search_page(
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
            ui.label(txt_bold("Поиск", 24.0, vis.text_primary));
            ui.add_space(12.0);
            let s_out = sc_search_box(
                ui,
                &mut hub.search_query,
                "Искать треки, артистов, плейлисты...",
                ui.available_width().min(540.0),
                vis.surface_btn,
                vis.text_primary,
                vis.text_secondary,
                if vis.is_classic { 4.0 } else { 10.0 },
            );
            if s_out.changed {
                hub.notify_search_edited();
                hub.search_anchor_rect = Some(s_out.rect);
            }
            if s_out.submitted {
                hub.run_search();
            }

            let history = hub.recent_searches.clone();
            if !history.is_empty() && hub.search_results.tracks.is_empty() {
                ui.add_space(12.0);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
                    for q in history {
                        if pill_btn(
                            ui,
                            ("sh_q", &q),
                            &q,
                            None,
                            Vec2::new(40.0, 26.0),
                            vis.surface_btn,
                            vis.surface_hover,
                            vis.text_secondary,
                            None,
                            13.0,
                        )
                        .clicked()
                        {
                            hub.search_query = q;
                            hub.run_search();
                        }
                    }
                });
            }

            ui.add_space(18.0);
            if hub.loading_search {
                ui.spinner();
                return;
            }

            let filter_id = ui.make_persistent_id("search_result_filters");
            let (mut category, mut playable_only) = ui.ctx().data_mut(|data| {
                data.get_temp::<(usize, bool)>(filter_id)
                    .unwrap_or_default()
            });
            ui.horizontal_wrapped(|ui| {
                let cats = [
                    loc("All", "Всё"),
                    loc("Tracks", "Треки"),
                    loc("Artists", "Исполнители"),
                    loc("Playlists", "Плейлисты"),
                ];
                let cat_w = 344.0_f32.min(ui.available_width().max(240.0));
                let cat_r = ui.allocate_exact_size(Vec2::new(cat_w, 34.0), Sense::hover()).0;
                ui.painter().rect_filled(
                    cat_r,
                    CornerRadius::same(17),
                    Color32::from_rgba_unmultiplied(255, 255, 255, 14),
                );
                let (cc, _) = crate::kit::liquid_sliding_pill_bar(
                    ui,
                    "srch_cat_slide",
                    cat_r.shrink2(Vec2::new(3.0, 3.0)),
                    &cats,
                    Some(category),
                    12.5,
                    Color32::from_rgba_unmultiplied(255, 255, 255, 44),
                    Color32::WHITE,
                    Color32::from_rgba_unmultiplied(210, 214, 226, 195),
                    true,
                );
                if let Some(i) = cc {
                    category = i;
                }
                if category <= 1 {
                    ui.add_space(12.0);
                    crate::kit::toggle_switch(ui, "srch_full_only", &mut playable_only, Color32::from_rgb(245, 246, 250));
                    ui.label(txt_reg(
                        loc("Full tracks only", "Только полные треки"),
                        12.5,
                        vis.text_secondary,
                    ));
                }
            });
            ui.ctx()
                .data_mut(|data| data.insert_temp(filter_id, (category, playable_only)));
            ui.add_space(12.0);

            let artists = hub.search_results.artists.clone();
            if (category == 0 || category == 2) && !artists.is_empty() {
                ui.label(txt_bold("Артисты", 17.5, vis.text_primary));
                ui.add_space(10.0);
                ScrollArea::horizontal().id_salt("srch_art").show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 18.0;
                        for art in artists {
                            ui.vertical_centered(|ui| {
                                ui.set_width(116.0);
                                let r = draw_artwork(
                                    ui,
                                    images,
                                    art.avatar_hq().as_deref(),
                                    96.0,
                                    48.0,
                                    vis.accent,
                                    false,
                                );
                                ui.add_space(8.0);
                                let resp = ui.interact(
                                    r,
                                    ui.scope_id().with(("sa", art.id)),
                                    Sense::click(),
                                );
                                if resp.hovered() {
                                    ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                                }
                                let short: String = art.display_name().chars().take(16).collect();
                                let lbl_click = ui
                                    .add(
                                        egui::Button::new(txt_semi(short, 12.5, vis.text_primary))
                                            .frame(false),
                                    )
                                    .clicked();
                                if resp.clicked() || lbl_click {
                                    hub.open_artist(art.id);
                                }
                                ui.label(txt_reg(
                                    format!("{} подп.", format_compact_num(art.followers_count)),
                                    11.0,
                                    vis.text_secondary,
                                ));
                            });
                        }
                    });
                });
                ui.add_space(22.0);
            }

            let pls = hub.search_results.playlists.clone();
            if (category == 0 || category == 3) && !pls.is_empty() {
                ui.label(txt_bold("Плейлисты и альбомы", 17.5, vis.text_primary));
                ui.add_space(10.0);
                draw_borderless_playlist_row(ui, 777, &pls, hub, images, vis);
                ui.add_space(22.0);
            }

            let mut tracks = hub.search_results.tracks.clone();
            if playable_only {
                tracks.retain(|track| !track.is_snip() && !track.is_geo_blocked());
            }
            if (category == 0 || category == 1) && !tracks.is_empty() {
                ui.label(txt_bold(
                    format!("Треки ({})", tracks.len()),
                    17.5,
                    vis.text_primary,
                ));
                ui.add_space(12.0);
                draw_track_collection(ui, &tracks, hub, audio, snap, images, vis);
            }
            let has_tracks = category <= 1 && !tracks.is_empty();
            let has_artists =
                (category == 0 || category == 2) && !hub.search_results.artists.is_empty();
            let has_playlists = (category == 0 || category == 3) && !pls.is_empty();
            if !has_tracks && !has_artists && !has_playlists && !hub.search_results.query.is_empty()
            {
                ui.label(loc(
                    "No matches for these filters",
                    "По этим фильтрам ничего не найдено",
                ));
            }
            ui.add_space(120.0);
        });
}

