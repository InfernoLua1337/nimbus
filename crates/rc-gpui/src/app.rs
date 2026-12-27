use crate::images::GpuiImageStore;
use crate::island::{IslandState, SharedIslandState, ensure_island_thread};
use crate::smooth_scroll::SmoothScrollBank;
use crate::text_input::{ActiveTextField, apply_key_to_buffer};
use crate::theme::{backdrop_appearance, palette_from_theme, rgba_u8};
use crate::views::{auth, overlays, pages, shell};
use gpui::{Context, FocusHandle, KeyDownEvent, SharedString, Window, div, prelude::*, px};
use parking_lot::Mutex;
use rc_audio::{AudioEngine, PlaybackSnapshot};
use rc_core::WaveFilter;
use rc_ui_core::anim::{AnimKind, AnimSlot, FramePacing, FrameScheduleInput, TransitionManager, compute_frame_pacing};
use rc_ui_core::hub::{AuthPhase, CoreHub};
use rc_ui_core::i18n::{LanguageSetting, is_russian};
use rc_ui_core::perf::{PerfTelemetry, SupportReportContext};
use rc_ui_core::prefs::{CloseBehavior, NavPage, NowPlayingSide};
use rc_ui_core::theme::{UiMode, UiThemeState};
use rc_ui_core::{TrayCommand, TrayMenuSnapshot};
use std::sync::Arc;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

pub struct RustsoundGpuiApp {
    pub hub: CoreHub,
    pub audio: Arc<AudioEngine>,
    pub images: GpuiImageStore,
    pub theme: UiThemeState,
    pub language: LanguageSetting,
    pub perf: PerfTelemetry,
    pub anims: TransitionManager,
    pub focus_handle: FocusHandle,
    pub active_field: ActiveTextField,
    pub safe_mode: bool,
    pub warp_mode: bool,
    pub gpu_info: SharedString,
    pub zen_mode: bool,
    pub mini_mode: bool,
    pub queue_open: bool,
    pub dsp_open: bool,
    pub lyrics_open: bool,
    pub sleep_open: bool,
    pub studio_drawer_open: bool,
    pub command_palette_open: bool,
    pub command_palette_query: String,
    pub import_review_filter: u8,
    pub discord_enabled: bool,
    pub wave_filter: WaveFilter,
    pub profile_tab: u8,
    pub friends_tab: u8,
    pub feed_only_reposts: bool,
    pub lib_cards_view: bool,
    pub mouse_pos: [f32; 2],
    pub animated_accent: [f32; 3],
    pub smooth_scroll: SmoothScrollBank,
    pub island_enabled: bool,
    pub island_state: SharedIslandState,
    island_spawned: bool,
    last_toast_count: usize,
    last_auto_track_id: u64,
    start_instant: Instant,
    pub cached_output_devices: Vec<String>,
    tray_rx: Option<Receiver<TrayCommand>>,
    tray_snapshot: Arc<Mutex<TrayMenuSnapshot>>,
    last_ipc_check: Instant,
    last_tray_sync: Instant,
    startup_confirmed: bool,
    last_window_size_save: Instant,
    last_saved_size: [f32; 2],
    last_frame_instant: Instant,
    ticker_scheduled: bool,
}

impl RustsoundGpuiApp {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        hub: CoreHub,
        audio: Arc<AudioEngine>,
        images: GpuiImageStore,
        theme: UiThemeState,
        language: LanguageSetting,
        perf: PerfTelemetry,
        focus_handle: FocusHandle,
        safe_mode: bool,
        warp_mode: bool,
        gpu_info: String,
        discord_enabled: bool,
        tray_rx: Option<Receiver<TrayCommand>>,
        tray_snapshot: Arc<Mutex<TrayMenuSnapshot>>,
    ) -> Self {
        let cached_output_devices = audio.list_output_devices();
        let st = hub.api.storage();
        let wave_filter: WaveFilter = st.get_json("wave_filter_v1").unwrap_or_default();
        let lib_cards_view: bool = st.get_json("lib_cards_view_v1").unwrap_or(true);
        let island_enabled: bool = st.get_json("dynamic_island_enabled_v1").unwrap_or(false);
        let mut theme = theme;
        if !st.get_json::<bool>("ui_new_glass_v4").unwrap_or(false) {
            theme.mode = UiMode::CustomGlassStudio;
            let _ = st.set_json("ui_theme_state_v2", &theme);
            let _ = st.set_json("ui_new_glass_v4", &true);
        }
        audio.set_wave_filter(wave_filter.clone());
        let mut anims = TransitionManager::new(hub.prefs.animations_enabled);
        anims.trigger(AnimSlot::AppReveal, 0.0, 1.0, AnimKind::AppReveal);
        let island_state = Arc::new(Mutex::new(IslandState::default()));
        Self {
            hub,
            audio,
            images,
            theme,
            language,
            perf,
            anims,
            focus_handle,
            active_field: ActiveTextField::None,
            safe_mode,
            warp_mode,
            gpu_info: gpu_info.into(),
            zen_mode: false,
            mini_mode: false,
            queue_open: false,
            dsp_open: false,
            lyrics_open: false,
            sleep_open: false,
            studio_drawer_open: false,
            command_palette_open: false,
            command_palette_query: String::new(),
            import_review_filter: 0,
            discord_enabled,
            wave_filter,
            profile_tab: 0,
            friends_tab: 0,
            feed_only_reposts: false,
            lib_cards_view,
            mouse_pos: [680.0, 260.0],
            animated_accent: [110.0, 138.0, 224.0],
            smooth_scroll: SmoothScrollBank::default(),
            island_enabled,
            island_state,
            island_spawned: false,
            last_toast_count: 0,
            last_auto_track_id: 0,
            start_instant: Instant::now(),
            cached_output_devices,
            tray_rx,
            tray_snapshot,
            last_ipc_check: Instant::now(),
            last_tray_sync: Instant::now(),
            startup_confirmed: false,
            last_window_size_save: Instant::now(),
            last_saved_size: [0.0, 0.0],
            last_frame_instant: Instant::now(),
            ticker_scheduled: false,
        }
    }

    pub fn save_theme(&self) {
        let st = self.hub.api.storage();
        let theme = self.theme.clone();
        self.hub.rt.spawn_blocking(move || {
            let _ = st.set_json("ui_theme_state_v2", &theme);
        });
    }

    pub fn save_wave_filter(&self) {
        let st = self.hub.api.storage();
        let wf = self.wave_filter.clone();
        self.audio.set_wave_filter(wf.clone());
        self.hub.rt.spawn_blocking(move || {
            let _ = st.set_json("wave_filter_v1", &wf);
        });
    }

    pub fn set_lib_cards_view(&mut self, cards: bool) {
        self.lib_cards_view = cards;
        let st = self.hub.api.storage();
        self.hub.rt.spawn_blocking(move || {
            let _ = st.set_json("lib_cards_view_v1", &cards);
        });
    }

    pub fn toggle_dynamic_island(&mut self, _cx: &mut Context<Self>) {
        self.island_enabled = !self.island_enabled;
        let st = self.hub.api.storage();
        let on = self.island_enabled;
        self.hub.rt.spawn_blocking(move || {
            let _ = st.set_json("dynamic_island_enabled_v1", &on);
        });
        if self.island_enabled && !self.island_spawned {
            self.ensure_island_window();
        }
        self.island_state.lock().enabled = self.island_enabled;
    }

    fn ensure_island_window(&mut self) {
        if self.island_spawned {
            return;
        }
        self.island_spawned = true;
        ensure_island_thread(self.island_state.clone(), self.audio.clone());
    }

    fn sync_island_state(&mut self, snap: &PlaybackSnapshot, pal: &crate::theme::GpuiPalette, window: &mut Window, cx: &mut Context<Self>) {
        let (want_open, want_like) = {
            let mut st = self.island_state.lock();
            let o = std::mem::take(&mut st.pending_open_main);
            let l = std::mem::take(&mut st.pending_toggle_like);
            (o, l)
        };
        if want_open {
            window.activate_window();
            cx.activate(true);
        }
        if want_like
            && let Some(tr) = self.audio.current_track()
        {
            self.hub.toggle_like(&tr);
            let mut st = self.island_state.lock();
            st.notif_seq = st.notif_seq.wrapping_add(1);
            st.notif_title = tr.title.clone();
            st.notif_sub = if self.hub.liked_ids.contains(&tr.id) {
                "Добавлено в лайки".into()
            } else {
                "Убрано из лайков".into()
            };
        }
        if self.hub.toasts.len() > self.last_toast_count
            && let Some(t) = self.hub.toasts.last()
        {
            let mut st = self.island_state.lock();
            st.notif_seq = st.notif_seq.wrapping_add(1);
            st.notif_title = "Nimbus".into();
            st.notif_sub = crate::views::clean_toast_text(&t.text);
        }
        self.last_toast_count = self.hub.toasts.len();
        if !self.island_enabled {
            self.island_state.lock().enabled = false;
            return;
        }
        let cur = snap.current_track.as_ref();
        let cur_tid = cur.map(|t| t.id).unwrap_or(0);
        let need_cover = {
            let st = self.island_state.lock();
            st.track_id != cur_tid || st.cover_rgba.is_none()
        };
        let cover_rgba = if need_cover {
            self.images
                .get_or_load_current_track(cur.and_then(|t| t.small_artwork_url()).as_deref())
                .and_then(|img_arc| {
                    let dec = image::load_from_memory(img_arc.bytes()).ok()?.resize_exact(
                        64,
                        64,
                        image::imageops::FilterType::Triangle,
                    );
                    let rgba = dec.to_rgba8();
                    Some((rgba.width(), rgba.height(), Arc::new(rgba.into_raw())))
                })
        } else {
            None
        };
        let mut st = self.island_state.lock();
        st.enabled = true;
        st.hide_in_fullscreen = self.hub.prefs.hide_island_in_fullscreen;
        st.is_light = pal.is_light;
        st.is_playing = snap.state.is_active();
        st.is_liked = cur.is_some_and(|t| self.hub.liked_ids.contains(&t.id));
        if st.track_id != cur_tid {
            st.cover_rgba = cover_rgba;
        } else if st.cover_rgba.is_none() && cover_rgba.is_some() {
            st.cover_rgba = cover_rgba;
        }
        st.track_id = cur_tid;
        st.title = cur.map(|t| t.title.clone()).unwrap_or_default();
        st.artist = cur
            .map(|t| t.user.display_name().to_string())
            .unwrap_or_default();
        st.position_secs = snap.position_secs;
        st.duration_secs = snap.duration_secs;
        st.accent_rgb = pal.accent_rgb;
    }

    pub fn set_zen_mode(&mut self, enable: bool, window: &mut Window) {
        if self.zen_mode == enable {
            return;
        }
        self.zen_mode = enable;
        self.anims.enabled = self.hub.prefs.animations_enabled;
        self.anims.animate(
            AnimSlot::ZenOverlay,
            if enable { 1.0 } else { 0.0 },
            if enable { AnimKind::ZenEnter } else { AnimKind::ZenExit },
        );
        if enable && let Some(tr) = self.audio.current_track() {
            self.hub.ensure_lyrics_for_track(&tr);
        }
        window.toggle_fullscreen();
    }

    pub fn handle_close_request(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.hub.prefs.close_behavior {
            CloseBehavior::MinimizeToTray => {
                window.minimize_window();
            }
            CloseBehavior::QuitApp | CloseBehavior::AskEveryTime => {
                self.audio.flush_playback_storage();
                cx.quit();
            }
        }
    }

    pub fn execute_palette_command(&mut self, cmd: &str, window: &mut Window) {
        self.command_palette_open = false;
        self.command_palette_query.clear();
        self.active_field = ActiveTextField::None;
        match cmd {
            "play_pause" => self.audio.toggle_play_pause(),
            "next" => self.audio.next_track(),
            "prev" => self.audio.prev_track(),
            "shuffle" => self.audio.toggle_shuffle(),
            "repeat" => self.audio.cycle_repeat(),
            "zen" => self.set_zen_mode(!self.zen_mode, window),
            "mini" => self.mini_mode = !self.mini_mode,
            "dsp" => self.dsp_open = !self.dsp_open,
            "lyrics" => {
                self.lyrics_open = !self.lyrics_open;
                if self.lyrics_open && let Some(t) = self.audio.current_track() {
                    self.hub.ensure_lyrics_for_track(&t);
                }
            }
            "queue" => self.queue_open = !self.queue_open,
            "hud" => {
                self.hub.prefs.perf_hud_open = !self.hub.prefs.perf_hud_open;
                self.hub.save_prefs();
            }
            "settings" => self.hub.navigate_to(NavPage::Settings),
            "home" => self.hub.navigate_to(NavPage::Home),
            "library" => self.hub.navigate_to(NavPage::Library),
            _ => {}
        }
    }

    pub fn build_support_report_text(&self, snap: &PlaybackSnapshot) -> String {
        let cfg = self.hub.api.net().config();
        let telem = self.hub.api.net().telemetry_snapshot();
        let hz = rc_ui_core::win_sys::monitor_refresh_hz(0);
        let ui_mode = match self.theme.mode {
            UiMode::CustomGlassStudio => "Glass Studio",
            UiMode::SoundCloudClassic => "Classic",
        };
        let audio_device = match (&snap.actual_output_device, snap.output_is_fallback, &snap.device_health) {
            (Some(d), true, _) => format!("{d} (fallback -> default)"),
            (Some(d), false, _) => d.clone(),
            (None, _, h) => format!("none ({h:?})"),
        };
        let auth_stage = match &self.hub.auth {
            AuthPhase::Authenticated(_) => "Authenticated".to_string(),
            AuthPhase::CheckingSaved => "CheckingSaved".to_string(),
            AuthPhase::SigningIn => format!("SigningIn({:?})", self.hub.browser_login_stage),
            AuthPhase::Required { error } => {
                if error.is_some() { "Required(error)".into() } else { "Required".into() }
            }
        };
        let ctx = SupportReportContext {
            app_version: env!("CARGO_PKG_VERSION").to_string(),
            build_id: format!("{}-{}-gpui", std::env::consts::OS, std::env::consts::ARCH),
            windows_version: rc_ui_core::win_sys::windows_version_string(),
            ui_engine: format!("GPUI 0.3.0 / D3D11 ({ui_mode})"),
            launch_mode: if self.warp_mode {
                "safe-warp".into()
            } else if self.safe_mode {
                "safe".into()
            } else {
                "normal".into()
            },
            gpu_info: self.gpu_info.to_string(),
            display_info: format!("{}Hz", hz),
            performance_profile: format!(
                "{:?} | anim={} | fps_limit={}",
                self.hub.prefs.performance_profile,
                self.hub.prefs.animations_enabled,
                self.hub.prefs.fps_limit.map(|v| v.to_string()).unwrap_or_else(|| "auto".into())
            ),
            audio_device,
            audio_stage: format!("{:?} · {}", snap.state, snap.playback_stage.label_ru()),
            auth_stage,
            network_mode: format!(
                "{:?} | strategy={} | doh={}",
                cfg.mode, telem.active_strategy, telem.doh_provider
            ),
        };
        self.perf.build_support_report(&ctx)
    }

    fn drain_tray_and_ipc(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(ref rx) = self.tray_rx {
            let cmds: Vec<TrayCommand> = rx.try_iter().collect();
            for cmd in cmds {
                match cmd {
                    TrayCommand::ShowWindow => {
                        window.activate_window();
                        cx.activate(true);
                    }
                    TrayCommand::PrevTrack => self.audio.prev_track(),
                    TrayCommand::TogglePlayPause => self.audio.toggle_play_pause(),
                    TrayCommand::NextTrack => self.audio.next_track(),
                    TrayCommand::LikeCurrentTrack => {
                        if let Some(tr) = self.audio.current_track() {
                            self.hub.toggle_like(&tr);
                        }
                    }
                    TrayCommand::ToggleMiniPlayer => {
                        self.mini_mode = !self.mini_mode;
                        window.activate_window();
                    }
                    TrayCommand::Quit => {
                        self.audio.flush_playback_storage();
                        cx.quit();
                    }
                }
            }
        }
        if self.last_ipc_check.elapsed() >= Duration::from_millis(450) {
            self.last_ipc_check = Instant::now();
            for _ in 0..8 {
                let Ok(Some(url)) = rc_core::ipc::take_soundcloud_url() else {
                    break;
                };
                self.hub.search_query = url;
                self.hub.submit_search();
                window.activate_window();
            }
        }
    }

    fn sync_tray_snapshot(&mut self, snap: &PlaybackSnapshot) {
        if self.last_tray_sync.elapsed() < Duration::from_millis(350) {
            return;
        }
        self.last_tray_sync = Instant::now();
        let cur = snap.current_track.as_ref();
        let is_liked = cur.is_some_and(|t| self.hub.liked_ids.contains(&t.id));
        let mut guard = self.tray_snapshot.lock();
        guard.track_title = cur.map(|t| t.title.clone());
        guard.track_artist = cur.map(|t| t.user.display_name().to_string());
        guard.is_playing = snap.state.is_active();
        guard.is_liked = is_liked;
        guard.is_russian = is_russian();
        guard.accent_rgb = [255, 85, 0];
    }

    fn handle_key_down(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = ev.keystroke.key.as_str();
        let ctrl = ev.keystroke.modifiers.control;
        let shift = ev.keystroke.modifiers.shift;
        let alt = ev.keystroke.modifiers.alt;

        if ctrl && shift && key.eq_ignore_ascii_case("p") {
            self.hub.prefs.perf_hud_open = !self.hub.prefs.perf_hud_open;
            self.hub.save_prefs();
            cx.notify();
            return;
        }
        if ctrl && key.eq_ignore_ascii_case("k") {
            self.command_palette_open = !self.command_palette_open;
            self.active_field = if self.command_palette_open {
                ActiveTextField::CommandPalette
            } else {
                ActiveTextField::None
            };
            cx.notify();
            return;
        }
        if ctrl && key.eq_ignore_ascii_case("f") {
            self.active_field = ActiveTextField::Search;
            cx.notify();
            return;
        }
        if key.eq_ignore_ascii_case("f11") {
            self.set_zen_mode(!self.zen_mode, window);
            cx.notify();
            return;
        }
        if key.eq_ignore_ascii_case("escape") {
            if self.command_palette_open {
                self.command_palette_open = false;
                self.active_field = ActiveTextField::None;
            } else if self.active_field != ActiveTextField::None {
                self.active_field = ActiveTextField::None;
            } else if self.zen_mode {
                self.set_zen_mode(false, window);
            } else if self.dsp_open || self.lyrics_open || self.sleep_open || self.studio_drawer_open {
                self.dsp_open = false;
                self.lyrics_open = false;
                self.sleep_open = false;
                self.studio_drawer_open = false;
            }
            cx.notify();
            return;
        }
        if alt && key.eq_ignore_ascii_case("left") {
            self.hub.go_back();
            cx.notify();
            return;
        }
        if alt && key.eq_ignore_ascii_case("right") {
            self.hub.go_forward();
            cx.notify();
            return;
        }

        // Route typing to active text input field
        if self.active_field != ActiveTextField::None {
            if key.eq_ignore_ascii_case("enter") {
                match self.active_field {
                    ActiveTextField::Search => self.hub.submit_search(),
                    ActiveTextField::AuthToken => self.hub.submit_manual_token(),
                    ActiveTextField::ProxyUrl | ActiveTextField::RelayUrl => {
                        let _ = self.hub.apply_net_draft(Some("Настройки подключения сохранены"), false);
                    }
                    ActiveTextField::ImportUrl => self.hub.start_external_playlist_import(),
                    _ => {}
                }
                cx.notify();
                return;
            }
            let clip_text = if ctrl && key.eq_ignore_ascii_case("v") {
                cx.read_from_clipboard().and_then(|item| item.text())
            } else {
                None
            };
            let changed = match self.active_field {
                ActiveTextField::Search => apply_key_to_buffer(
                    &mut self.hub.search_query,
                    key,
                    ev.keystroke.key_char.as_deref(),
                    ctrl,
                    clip_text.as_deref(),
                ),
                ActiveTextField::AuthToken => apply_key_to_buffer(
                    &mut self.hub.token_input,
                    key,
                    ev.keystroke.key_char.as_deref(),
                    ctrl,
                    clip_text.as_deref(),
                ),
                ActiveTextField::ProxyUrl => {
                    let ch = apply_key_to_buffer(
                        &mut self.hub.net_draft.upstream_proxy,
                        key,
                        ev.keystroke.key_char.as_deref(),
                        ctrl,
                        clip_text.as_deref(),
                    );
                    if ch {
                        self.hub.net_draft.mark_dirty();
                    }
                    ch
                }
                ActiveTextField::RelayUrl => {
                    let ch = apply_key_to_buffer(
                        &mut self.hub.net_draft.api_relay_base,
                        key,
                        ev.keystroke.key_char.as_deref(),
                        ctrl,
                        clip_text.as_deref(),
                    );
                    if ch {
                        self.hub.net_draft.mark_dirty();
                    }
                    ch
                }
                ActiveTextField::NewPlaylistTitle => apply_key_to_buffer(
                    &mut self.hub.new_playlist_title,
                    key,
                    ev.keystroke.key_char.as_deref(),
                    ctrl,
                    clip_text.as_deref(),
                ),
                ActiveTextField::LikesFilter => apply_key_to_buffer(
                    &mut self.hub.likes_filter_query,
                    key,
                    ev.keystroke.key_char.as_deref(),
                    ctrl,
                    clip_text.as_deref(),
                ),
                ActiveTextField::PlaylistFilter => apply_key_to_buffer(
                    &mut self.hub.playlist_filter_query,
                    key,
                    ev.keystroke.key_char.as_deref(),
                    ctrl,
                    clip_text.as_deref(),
                ),
                ActiveTextField::CommentDraft => apply_key_to_buffer(
                    &mut self.hub.comment_draft,
                    key,
                    ev.keystroke.key_char.as_deref(),
                    ctrl,
                    clip_text.as_deref(),
                ),
                ActiveTextField::ImportUrl => apply_key_to_buffer(
                    &mut self.hub.import_playlist_url,
                    key,
                    ev.keystroke.key_char.as_deref(),
                    ctrl,
                    clip_text.as_deref(),
                ),
                ActiveTextField::ImportName => apply_key_to_buffer(
                    &mut self.hub.import_name,
                    key,
                    ev.keystroke.key_char.as_deref(),
                    ctrl,
                    clip_text.as_deref(),
                ),
                ActiveTextField::CommandPalette => apply_key_to_buffer(
                    &mut self.command_palette_query,
                    key,
                    ev.keystroke.key_char.as_deref(),
                    ctrl,
                    clip_text.as_deref(),
                ),
                ActiveTextField::None => false,
            };
            if changed {
                cx.notify();
            }
            return;
        }

        // Global playback shortcuts when no text field is focused
        if key == "/" {
            self.command_palette_open = true;
            self.active_field = ActiveTextField::CommandPalette;
            cx.notify();
            return;
        }
        if key == "space" {
            self.audio.toggle_play_pause();
            cx.notify();
        }
    }

    fn schedule_frame_ticker(&mut self, pacing: FramePacing, high_hz_active: bool, window: &mut Window, cx: &mut Context<Self>) {
        if high_hz_active || matches!(pacing, FramePacing::Immediate) {
            window.request_animation_frame();
            if self.ticker_scheduled {
                return;
            }
            let target_hz = match self.hub.prefs.fps_limit {
                Some(0) => 360,
                Some(cap) => cap.clamp(30, 360),
                None => rc_ui_core::win_sys::monitor_refresh_hz(0).clamp(60, 360),
            };
            let ms = (1000 / target_hz).clamp(2, 16) as u64;
            self.ticker_scheduled = true;
            let weak = cx.entity().downgrade();
            cx.spawn(async move |_entity, cx| {
                cx.background_executor().timer(Duration::from_millis(ms)).await;
                cx.update(|cx| {
                    if let Some(entity) = weak.upgrade() {
                        entity.update(cx, |this, cx| {
                            this.ticker_scheduled = false;
                            cx.notify();
                        });
                    }
                });
            })
            .detach();
            return;
        }
        if self.ticker_scheduled {
            return;
        }
        let delay = match pacing {
            FramePacing::Immediate => unreachable!(),
            FramePacing::AfterMs(ms) => Duration::from_millis(ms.clamp(4, 500)),
        };
        self.ticker_scheduled = true;
        let weak = cx.entity().downgrade();
        cx.spawn(async move |_entity, cx| {
            cx.background_executor().timer(delay).await;
            cx.update(|cx| {
                if let Some(entity) = weak.upgrade() {
                    entity.update(cx, |this, cx| {
                        this.ticker_scheduled = false;
                        cx.notify();
                    });
                }
            });
        })
        .detach();
    }
}

impl Drop for RustsoundGpuiApp {
    fn drop(&mut self) {
        self.audio.flush_playback_storage();
    }
}

impl gpui::Render for RustsoundGpuiApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let frame_start = Instant::now();
        let dt_ms = self.last_frame_instant.elapsed().as_secs_f32() * 1000.0;
        self.last_frame_instant = frame_start;
        self.perf.record_frame(dt_ms.clamp(1.0, 2000.0), "gpui_render");
        let scrolling_active = self.smooth_scroll.step(dt_ms * 0.001);
        self.anims.enabled = self.hub.prefs.animations_enabled;
        self.anims.begin_frame();

        if !self.startup_confirmed {
            self.startup_confirmed = true;
            self.perf.mark_first_frame();
            self.perf.mark_interactive_ready();
            if !self.safe_mode
                && !self.warp_mode
                && let Ok(exe) = std::env::current_exe()
                && let Some(dir) = exe.parent()
            {
                rc_core::mark_startup_ok(dir);
            }
            window.set_background_appearance(backdrop_appearance(
                &self.theme,
                self.hub.prefs.transparent_window,
                self.safe_mode,
            ));
            if self.island_enabled {
                self.ensure_island_window();
            }
        }

        // Save window size occasionally off UI thread
        let vp = window.viewport_size();
        let cur_sz = [f32::from(vp.width), f32::from(vp.height)];
        if !self.zen_mode
            && !self.mini_mode
            && cur_sz[0] >= 560.0
            && cur_sz[1] >= 460.0
            && ((cur_sz[0] - self.last_saved_size[0]).abs() > 8.0
                || (cur_sz[1] - self.last_saved_size[1]).abs() > 8.0)
            && self.last_window_size_save.elapsed() >= Duration::from_secs(2)
        {
            self.last_saved_size = cur_sz;
            self.last_window_size_save = Instant::now();
            let st = self.hub.api.storage();
            self.hub.rt.spawn_blocking(move || {
                let _ = st.set_json("main_window_size_v1", &cur_sz);
            });
        }

        self.drain_tray_and_ipc(window, cx);
        let has_more_hub = self.hub.poll();
        let has_more_img = self.images.poll_decoded();
        self.audio.poll_events();
        let snap = self.audio.snapshot();
        self.sync_tray_snapshot(&snap);

        if let Some(ref err) = snap.error {
            self.hub.push_dedup_audio_toast(format!("Audio: {err}"));
        }

        // Auto-load Lyrics + Waveform whenever current track changes (fixes Lyrics preview & Zen!)
        if let Some(ref tr) = snap.current_track
            && tr.id != self.last_auto_track_id
        {
            self.last_auto_track_id = tr.id;
            self.hub.ensure_lyrics_for_track(tr);
            self.hub.request_waveform(tr);
        }

        let img_m = self.images.metrics();
        self.perf.update_subsystem_counters(
            self.hub.pending_inbox_depth(),
            img_m.in_flight,
            img_m.cached_textures,
            img_m.hits,
            img_m.evictions,
            (snap.buffered_fraction as f64 * snap.duration_secs).max(0.0),
            snap.pcm_underruns,
            snap.pcm_lock_misses,
            snap.pcm_missing_pages,
            None,
        );

        // Smoothly interpolate background & glow accent color between tracks (~0.9s transition!)
        let target_acc = self
            .images
            .current_track_accent()
            .unwrap_or(if self.theme.classic_variant == rc_ui_core::theme::ClassicVariant::Light {
                [88, 124, 226, 255]
            } else {
                [132, 160, 238, 255]
            });
        let dt_s = (dt_ms * 0.001).clamp(0.001, 0.05);
        let lerp_k = 1.0 - (-3.8 * dt_s).exp();
        let mut accent_animating = false;
        for c in 0..3 {
            let diff = target_acc[c] as f32 - self.animated_accent[c];
            if diff.abs() > 0.6 {
                self.animated_accent[c] += diff * lerp_k;
                accent_animating = true;
            } else {
                self.animated_accent[c] = target_acc[c] as f32;
            }
        }
        let smoothed_acc = [
            self.animated_accent[0].round().clamp(0.0, 255.0) as u8,
            self.animated_accent[1].round().clamp(0.0, 255.0) as u8,
            self.animated_accent[2].round().clamp(0.0, 255.0) as u8,
            255,
        ];

        let pal = palette_from_theme(
            &self.theme,
            Some(smoothed_acc),
            self.hub.prefs.transparent_window,
            self.safe_mode,
        );
        self.sync_island_state(&snap, &pal, window, cx);

        let high_hz = (self.anims.has_active() && self.hub.prefs.animations_enabled)
            || scrolling_active
            || accent_animating;
        let pacing = compute_frame_pacing(FrameScheduleInput {
            monitor_hz: rc_ui_core::win_sys::monitor_refresh_hz(0),
            fps_limit: self.hub.prefs.fps_limit,
            animations_active: high_hz,
            recent_interaction: self.active_field != ActiveTextField::None,
            playing_audio: snap.state.is_active(),
            visualizer_visible: false,
            focused: true,
            hidden_or_minimized: false,
            widgets_active: self.island_enabled,
            battery_or_game_mode: false,
            ultra_lite: matches!(
                self.hub.prefs.performance_profile,
                rc_ui_core::prefs::PerformanceProfile::UltraLite
            ),
            lite: self.hub.prefs.performance_profile.is_lite(),
            has_pending_work: has_more_hub || has_more_img || img_m.in_flight > 0,
        });
        self.schedule_frame_ticker(pacing, high_hz, window, cx);

        let content: gpui::AnyElement = if !matches!(self.hub.auth, AuthPhase::Authenticated(_)) {
            div()
                .size_full()
                .flex()
                .flex_col()
                .child(shell::render_topbar(self, &pal, cx))
                .child(div().flex_1().child(auth::render_auth_screen(self, &pal, cx)))
                .into_any_element()
        } else if self.zen_mode {
            overlays::render_zen_view(self, &snap, &pal, cx)
        } else if self.mini_mode {
            overlays::render_mini_view(self, &snap, &pal, cx)
        } else {
            let side = self.hub.prefs.now_playing_side;
            // Full-bleed main workspace with floating bottom player overlay (zero dead bar under dock!)
            let main_stage = div()
                .relative()
                .flex_1()
                .h_full()
                .overflow_hidden()
                .child(pages::render_active_page(self, &snap, &pal, cx))
                .child(
                    div()
                        .absolute()
                        .bottom(px(14.0))
                        .left_0()
                        .right_0()
                        .child(shell::render_bottom_player(self, &snap, &pal, cx)),
                );

            let mut middle = div()
                .size_full()
                .overflow_hidden()
                .flex();
            if side == NowPlayingSide::Left {
                middle = middle.child(shell::render_now_playing_panel(self, &snap, &pal, cx));
            }
            middle = middle.child(main_stage);
            if side == NowPlayingSide::Right {
                middle = middle.child(shell::render_now_playing_panel(self, &snap, &pal, cx));
            }
            if self.queue_open {
                middle = middle.child(overlays::render_queue_drawer(&snap, &pal, cx));
            }
            div()
                .relative()
                .size_full()
                .child(middle)
                .child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .right_0()
                        .child(shell::render_topbar(self, &pal, cx)),
                )
                .into_any_element()
        };

        let overlay_els = overlays::render_overlays(self, &snap, &pal, cx);
        let acc = pal.accent_rgb;
        let t_sec = self.start_instant.elapsed().as_secs_f32();
        let mood_mult = if self.hub.prefs.glass_mood_lens { 1.0 } else { 0.35 };
        let time_warmth: [u8; 3] = if self.hub.prefs.time_atmosphere {
            [acc[0].saturating_add(32), acc[1].saturating_add(16), acc[2].saturating_add(48)]
        } else {
            acc
        };
        // Richer visible light orbs on BOTH Light & Dark themes + subtle breathing drift
        let main_glow_a = ((if pal.is_light { 142.0 } else { 112.0 }) * mood_mult) as u8;
        let sec_glow_a = ((if pal.is_light { 104.0 } else { 78.0 }) * mood_mult) as u8;
        let cursor_glow_a = if pal.is_light { 86 } else { 58 };
        let mx = self.mouse_pos[0];
        let my = self.mouse_pos[1];
        let drift_x = (t_sec * 0.45).sin() * 48.0;
        let drift_y = (t_sec * 0.35).cos() * 22.0;

        // Analytic D3D11 Gaussian aurora light orbs (live ambient lighting across Light & Dark themes)
        let aura_layer = if !pal.is_legacy {
            Some(
                div()
                    .absolute()
                    .inset_0()
                    .overflow_hidden()
                    // Upper cover-accented aurora bloom
                    .child(
                        div()
                            .absolute()
                            .top(px(-90.0 + drift_y))
                            .left(px(cur_sz[0] * 0.42 - 220.0 + drift_x))
                            .w(px(520.0))
                            .h(px(240.0))
                            .rounded(px(260.0))
                            .shadow(vec![gpui::BoxShadow {
                                color: rgba_u8(acc[0], acc[1], acc[2], main_glow_a).into(),
                                offset: gpui::point(px(0.0), px(40.0)),
                                blur_radius: px(210.0),
                                spread_radius: px(75.0),
                                inset: false,
                            }]),
                    )
                    // Lower-right warm harmonic counterweight glow
                    .child(
                        div()
                            .absolute()
                            .bottom(px(-100.0 - drift_y * 0.5))
                            .right(px(80.0 - drift_x * 0.6))
                            .w(px(380.0))
                            .h(px(220.0))
                            .rounded(px(190.0))
                            .shadow(vec![gpui::BoxShadow {
                                color: rgba_u8(
                                    time_warmth[0],
                                    time_warmth[1],
                                    time_warmth[2],
                                    sec_glow_a,
                                )
                                .into(),
                                offset: gpui::point(px(0.0), px(0.0)),
                                blur_radius: px(190.0),
                                spread_radius: px(55.0),
                                inset: false,
                            }]),
                    )
                    // Cursor light halo
                    .child(
                        div()
                            .absolute()
                            .left(px(mx - 12.0))
                            .top(px(my - 12.0))
                            .w(px(24.0))
                            .h(px(24.0))
                            .rounded(px(12.0))
                            .shadow(vec![gpui::BoxShadow {
                                color: rgba_u8(acc[0], acc[1], acc[2], cursor_glow_a).into(),
                                offset: gpui::point(px(0.0), px(0.0)),
                                blur_radius: px(135.0),
                                spread_radius: px(38.0),
                                inset: false,
                            }]),
                    )
                    .into_any_element(),
            )
        } else {
            None
        };

        div()
            .id("nimbus_gpui_root")
            .track_focus(&self.focus_handle)
            .relative()
            .size_full()
            .overflow_hidden()
            .font_family("Golos Text")
            .bg(pal.bg)
            .text_color(pal.text_primary)
            .on_mouse_move(cx.listener(|this, ev: &gpui::MouseMoveEvent, _, cx| {
                let nx = f32::from(ev.position.x);
                let ny = f32::from(ev.position.y);
                if (nx - this.mouse_pos[0]).abs() > 6.0 || (ny - this.mouse_pos[1]).abs() > 6.0 {
                    this.mouse_pos = [nx, ny];
                    if !this.theme.mode.eq(&UiMode::SoundCloudClassic) {
                        cx.notify();
                    }
                }
            }))
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                this.handle_key_down(ev, window, cx);
            }))
            .children(aura_layer)
            .child(content)
            .children(overlay_els)
    }
}
