mod linked_player;
mod classic_mode;
mod glass_mode;
mod overlays;
mod player_bars;

use crate::anim::{
    AnimKind, AnimSlot, FramePacing, FrameScheduleInput, TransitionManager, compute_frame_pacing,
    exp_smooth, float_rgb_to_c32, smooth_color,
};
use crate::fonts::{
    FontPreset, font_medium, font_regular, install_fonts, txt_bold, txt_med, txt_reg, txt_semi,
};
use crate::game_mode::{
    ALL_HOTKEY_ACTIONS, GameModeConfig, GameModeController, GlobalHotkeyAction,
    GlobalHotkeysHandle, spawn_global_media_hotkeys,
};
use crate::gpu_glass::{
    GlassBackdropCallback, GlassGpuResources, GlassUniforms, PendingBackdropUpload,
};
use crate::i18n::{LanguageSetting, init_language, loc, tr};
use crate::icons::{
    Icon, draw_brand_logo, draw_icon, rustsound_wordmark_job,
};
use crate::images::ImageStore;
use crate::kit::{
    circle_play_btn, icon_btn, pill_btn, sc_scrubber, sc_search_box, sleek_slider,
};
use crate::layout::{
    ActiveNavDrag, ActivePanelDrag, DockEdge, GlassBackgroundMode, GlassLayoutState, PanelKind,
    ResizeEdge, detect_drop_edge, paint_drop_zones,
};
use crate::state::{AuthPhase, DataHub, LibraryTab, NavPage, PerformanceProfile};
use crate::theme::{
    CardDensity, ClassicVariant, DockPos, DwmBackdrop, PlayerStyle, SC_BG_DARK, SC_HOVER_DARK,
    SC_ORANGE, SC_SURFACE_DARK, SC_TEXT_SECONDARY_DARK, UiMode, UiThemeState, WaveStyle,
    c32_with_alpha, rgba_to_c32,
};
use crate::views::auth_view::render_mandatory_auth_screen;
use crate::views::command_palette::{CommandPaletteState, PaletteCommand, render_command_palette};
use crate::views::dsp_drawer::render_dsp_drawer;
use crate::views::lyrics_view::{LyricsUiAction, render_lyrics_panel, render_zen_fullscreen};
use crate::views::onboarding::{
    OnboardingAction, OnboardingState, apply_profile_to_theme, render_onboarding_screen,
};
use crate::views::pages::{PageVisuals, render_music_page};
use crate::views::queue_modals::{
    render_add_to_playlist_modal, render_close_confirm_modal, render_interactive_queue,
    render_sleep_timer_popup,
};
use crate::views::settings_view::{SettingsExtras, render_settings_view};
use crate::views::stats_view::{StatsPageState, render_stats_page};
use crate::views::studio_drawer::{StudioDrawerState, render_studio_drawer};
use crate::widgets::{draw_artwork, format_time_secs, handle_frameless_resize_borders};
use crate::widgets_desktop::{
    DesktopWidgetsState, render_desktop_widgets, render_detached_player_capsule,
};
use eframe::egui_wgpu;
use egui::{
    Align, Align2, Area, CentralPanel, Color32, Context, CornerRadius, Frame, Id, Layout, Margin,
    Order, Panel, Pos2, Rect, ScrollArea, Sense, Stroke, StrokeKind, Ui, Vec2, ViewportCommand,
};
use parking_lot::Mutex;
use rc_audio::{AudioEngine, DspConfig, PlaybackSnapshot, RepeatMode, SleepTimerMode};
use rc_core::{SoundCloudApi, Storage, mark_monthly_recap_seen, pending_monthly_recap_key};
use rc_net::{NetClient, NetConfig};
use std::sync::Arc;
use std::sync::mpsc::Receiver;
use tokio::runtime::Runtime;

pub use rc_ui_core::{TrayCommand, TrayMenuSnapshot};

#[derive(Clone, Copy, PartialEq, Eq)]
enum SplashPhase {
    /// Wait until the first actual rendered frame before starting the 280ms reveal transition.
    WaitingFirstFrame,
    Revealing,
    Done,
}

pub struct RustsoundApp {
    _rt: Runtime,
    hwnd: isize,
    hub: DataHub,
    audio: Arc<AudioEngine>,
    images: ImageStore,
    tray_trimmed: bool,
    live_wallpaper: crate::live_wallpaper::LiveWallpaperPlayer,
    theme: UiThemeState,
    studio_drawer: StudioDrawerState,
    dsp_open: bool,
    lyrics_open: bool,
    lyrics_show_versions: bool,
    zen_mode: bool,
    sleep_timer_open: bool,
    sleep_timer_anchor: Option<Rect>,
    close_ask_open: bool,
    discord_enabled: bool,
    mini_mode: bool,
    saved_normal_size: Vec2,
    last_dwm_backdrop: Option<DwmBackdrop>,
    floating_player_region: Option<[i32; 9]>,
    safe_mode: bool,
    linked_player_visible: bool,
    linked_player_created: bool,
    linked_player_styled: bool,
    linked_player_hwnd: isize,
    glass_gpu_enabled: bool,
    glass_gpu_slot: Arc<Mutex<Option<PendingBackdropUpload>>>,
    last_font_key: (UiMode, FontPreset, Option<String>),
    smooth_accent: [f32; 4],
    smooth_bass: f32,
    splash_phase: SplashPhase,
    splash_reveal_veil: f32,
    anims: TransitionManager,
    perf: rc_ui_core::perf::PerfTelemetry,
    gpu_adapter_info: String,
    monitor_hz: u32,
    last_page_for_anim: NavPage,
    page_slide_dir: f32,
    last_cover_url: Option<String>,
    last_ram_sample_at: std::time::Instant,
    language: LanguageSetting,
    game_mode: GameModeController,
    global_hotkey_rx: Receiver<GlobalHotkeyAction>,
    hotkeys_handle: GlobalHotkeysHandle,
    capturing_hotkey: Option<GlobalHotkeyAction>,
    glass_layout: GlassLayoutState,
    active_panel_drag: Option<ActivePanelDrag>,
    active_nav_drag: Option<ActiveNavDrag>,
    active_panel_resize: Option<(PanelKind, ResizeEdge, Pos2)>,
    desktop_widgets: DesktopWidgetsState,
    stats_page: StatsPageState,
    listenbrainz_token: String,
    recap_banner: Option<(i32, u32)>,
    recap_rx: Option<Receiver<Option<(i32, u32)>>>,
    taskbar_progress: crate::win_dwm::TaskbarProgress,
    last_ipc_check: std::time::Instant,
    tray_rx: Option<Receiver<TrayCommand>>,
    tray_snapshot: Arc<Mutex<TrayMenuSnapshot>>,
    onboarding: OnboardingState,
    last_interaction_at: std::time::Instant,
    cached_widget_lyrics: Option<(u64, u64, Option<rc_core::TrackLyrics>)>,
    last_work_min_size: Option<[f32; 2]>,
    cmd_palette: CommandPaletteState,
    startup_confirm_at: Option<std::time::Instant>,
    close_flush: Option<Receiver<()>>,
    close_flush_done: bool,
}

fn trace_boot(label: &'static str) {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if !*ENABLED.get_or_init(|| std::env::var_os("RUSTSOUND_STARTUP_TRACE").is_some()) { return; }
    use std::io::Write;
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    let elapsed = START.get_or_init(std::time::Instant::now).elapsed();
    static COUNT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    if COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < 70
        && let Ok(mut log) = std::fs::OpenOptions::new().append(true).create(true).open(std::env::temp_dir().join("Rustsound-Timing.log")) {
        let _ = writeln!(log,"{} {label}",elapsed.as_millis());
    }
}

static SPLASH_IS_LIGHT: std::sync::OnceLock<bool> = std::sync::OnceLock::new();

type FinishStartup = Box<dyn FnOnce(isize, u32, String) -> RustsoundApp + Send>;

struct StartingApp {
    rx: Receiver<anyhow::Result<FinishStartup>>,
    hwnd: isize,
    monitor_hz: u32,
    gpu_adapter_info: String,
    ready: Option<RustsoundApp>,
    failed: bool,
    warmup: bool,
    shown: Option<std::time::Instant>,
}

impl eframe::App for StartingApp {
    fn logic(&mut self, ctx: &Context, frame: &mut eframe::Frame) {
        trace_boot("logic");
        self.shown.get_or_insert_with(std::time::Instant::now);
        if self.ready.is_none() && !self.failed {
            match self.rx.try_recv() {
                Ok(Ok(finish)) => {
                    trace_boot("finish");
                    self.warmup = true;
                    self.ready = Some(finish(self.hwnd, self.monitor_hz, std::mem::take(&mut self.gpu_adapter_info)));
                    ctx.request_repaint();
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => (),
                _ => self.failed = true,
            }
        }
        if let Some(app) = &mut self.ready { app.logic(ctx, frame); } else if !self.failed { ctx.request_repaint_after(std::time::Duration::from_millis(16)); }
    }

    fn ui(&mut self, ui: &mut Ui, frame: &mut eframe::Frame) {
        // set_fonts is applied on the next pass. Let egui finish the current
        // pass with its default font before rendering named font families.
        if !std::mem::take(&mut self.warmup) && let Some(app) = &mut self.ready {
            return app.ui(ui, frame);
        }
        let ctx = ui.ctx().clone();
        let rect = ui.max_rect();
        // Match active user palette from the very first frame (New Light pearl vs New Dark graphite)!
        let is_light = *SPLASH_IS_LIGHT.get_or_init(|| {
            rc_core::Storage::open()
                .ok()
                .and_then(|st| st.get_json::<UiThemeState>("ui_theme_state_v2"))
                .is_some_and(|t| t.classic_variant == ClassicVariant::Light)
        });

        let elapsed = self.shown.get_or_insert_with(std::time::Instant::now).elapsed().as_secs_f32();
        let enter_t = (elapsed / 0.34).clamp(0.0, 1.0);
        let ease = 1.0 - (1.0 - enter_t).powi(3);
        let time = ctx.input(|i| i.time) as f32;

        // 1. Full-window palette-matched backdrop + living breathing radial aura
        let bg_col = if is_light {
            Color32::from_rgb(241, 244, 250)
        } else {
            Color32::from_rgb(9, 10, 14)
        };
        ui.painter().rect_filled(rect, 0.0, bg_col);
        let center = rect.center();
        let pulse = (time * 1.4).sin() * 0.5 + 0.5;
        let aura_col = if is_light {
            Color32::from_rgb(156, 178, 224)
        } else {
            Color32::from_rgb(78, 96, 148)
        };
        crate::icons::draw_smooth_radial_glow(
            &ctx,
            ui.painter(),
            center + Vec2::new((time * 0.6).sin() * 24.0, (time * 0.45).cos() * 16.0 - 20.0),
            280.0 + pulse * 44.0,
            aura_col,
            (if is_light { 0.24 } else { 0.20 }) * ease,
        );

        // 2. Smoothly animated centered frosted glass card matching active theme
        let scale = 0.93 + 0.07 * ease;
        let slide_y = (1.0 - ease) * 16.0;
        let card_sz = Vec2::new(280.0, 268.0) * scale;
        let card = Rect::from_center_size(center + Vec2::new(0.0, slide_y), card_sz);
        let card_bg = if is_light {
            Color32::from_rgba_unmultiplied(252, 253, 255, (238.0 * ease) as u8)
        } else {
            Color32::from_rgba_unmultiplied(18, 20, 28, (234.0 * ease) as u8)
        };
        let card_rim = if is_light {
            Color32::from_rgba_unmultiplied(15, 23, 42, (28.0 * ease) as u8)
        } else {
            Color32::from_rgba_unmultiplied(255, 255, 255, (32.0 * ease) as u8)
        };
        let fg_pri = if is_light {
            Color32::from_rgba_unmultiplied(18, 22, 32, (255.0 * ease) as u8)
        } else {
            Color32::from_rgba_unmultiplied(245, 247, 252, (255.0 * ease) as u8)
        };
        let fg_sub = if is_light {
            Color32::from_rgba_unmultiplied(88, 98, 120, (255.0 * ease) as u8)
        } else {
            Color32::from_rgba_unmultiplied(148, 158, 180, (255.0 * ease) as u8)
        };

        ui.painter().add(egui::epaint::Shadow {
            offset: [0, 18],
            blur: 48,
            spread: 0,
            color: Color32::from_rgba_unmultiplied(0, 0, 0, ((if is_light { 36.0 } else { 140.0 }) * ease) as u8),
        }.as_shape(card, CornerRadius::same(28)));
        ui.painter().rect_filled(card, 28.0, card_bg);
        ui.painter().rect_stroke(
            card,
            28.0,
            Stroke::new(1.0, card_rim),
            egui::StrokeKind::Inside,
        );

        let logo_breath = 1.0 + (time * 2.2).sin() * 0.03;
        let logo_sz = 78.0 * scale * logo_breath;
        draw_brand_logo(
            &ctx,
            ui.painter(),
            Rect::from_center_size(card.center() - Vec2::new(0.0, 48.0 * scale), Vec2::splat(logo_sz)),
            fg_pri,
        );
        ui.painter().text(
            card.center() + Vec2::new(0.0, 16.0 * scale),
            Align2::CENTER_CENTER,
            "Nimbus",
            egui::FontId::proportional((26.0 * scale).round()),
            fg_pri,
        );
        if self.failed {
            ui.painter().text(
                card.center() + Vec2::new(0.0, 56.0 * scale),
                Align2::CENTER_CENTER,
                "Не удалось открыть библиотеку.\nПерезапусти приложение.",
                egui::FontId::proportional(13.0),
                Color32::from_rgb(255, 65, 95),
            );
        } else {
            // Smooth gliding pill progress bar + crisp wave dots
            let track_r = Rect::from_center_size(
                card.center() + Vec2::new(0.0, 58.0 * scale),
                Vec2::new(132.0 * scale, 4.0),
            );
            let track_bg = if is_light {
                Color32::from_rgba_unmultiplied(15, 23, 42, (24.0 * ease) as u8)
            } else {
                Color32::from_rgba_unmultiplied(255, 255, 255, (28.0 * ease) as u8)
            };
            ui.painter().rect_filled(track_r, 2.0, track_bg);
            let phase = (time * 0.85) % 1.0;
            let bar_w = track_r.width() * 0.36;
            let sweep_x = track_r.left() + (track_r.width() - bar_w) * (0.5 - 0.5 * (phase * std::f32::consts::TAU).cos());
            let fill_r = Rect::from_min_size(Pos2::new(sweep_x, track_r.top()), Vec2::new(bar_w, track_r.height()));
            ui.painter().rect_filled(fill_r, 2.0, fg_pri);

            ui.painter().text(
                card.center() + Vec2::new(0.0, 84.0 * scale),
                Align2::CENTER_CENTER,
                "Загрузка библиотеки…",
                egui::FontId::proportional(12.0),
                fg_sub,
            );
            ctx.request_repaint_after(std::time::Duration::from_millis(16));
        }
        let close_r = Rect::from_min_size(card.right_top() - Vec2::new(40.0, -12.0), Vec2::splat(28.0));
        let close_resp = ui.interact(close_r, Id::unique("nimbus_splash_close"), Sense::click());
        if close_resp.hovered() {
            ui.painter().rect_filled(
                close_r,
                14.0,
                if is_light {
                    Color32::from_rgba_unmultiplied(15, 23, 42, 18)
                } else {
                    Color32::from_rgba_unmultiplied(255, 255, 255, 24)
                },
            );
        }
        draw_icon(
            ui.painter(),
            close_r.shrink(7.0),
            Icon::Close,
            if close_resp.hovered() { fg_pri } else { fg_sub },
        );
        if close_resp.clicked() {
            ctx.send_viewport_cmd(ViewportCommand::Close);
        }
    }

    fn raw_input_hook(&mut self, _ctx: &Context, raw_input: &mut egui::RawInput) {
        // Boost mouse-wheel vertical scroll speed globally so long shelves/libraries glide smoothly.
        for ev in &mut raw_input.events {
            if let egui::Event::MouseWheel { unit, delta, .. } = ev {
                let mul = match unit {
                    egui::MouseWheelUnit::Line => 2.1,
                    egui::MouseWheelUnit::Point => 1.85,
                    egui::MouseWheelUnit::Page => 1.0,
                };
                delta.y *= mul;
            }
        }
    }

    fn clear_color(&self, visuals: &egui::Visuals) -> [f32;4] {
        self.ready.as_ref().map_or([0.0;4], |a| a.clear_color(visuals))
    }
    fn on_exit(&mut self) {
        if let Some(app) = &mut self.ready { app.on_exit(); }
    }
}

impl RustsoundApp {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        tray_rx: Option<Receiver<TrayCommand>>,
        tray_snapshot: Arc<Mutex<TrayMenuSnapshot>>,
        safe_mode: bool,
    ) -> anyhow::Result<Self> {
        Self::new_with_storage(cc, tray_rx, tray_snapshot, safe_mode, None)
    }

    pub fn new_with_storage(
        cc: &eframe::CreationContext<'_>,
        tray_rx: Option<Receiver<TrayCommand>>,
        tray_snapshot: Arc<Mutex<TrayMenuSnapshot>>,
        safe_mode: bool,
        preopened_storage: Option<Arc<Storage>>,
    ) -> anyhow::Result<Self> {
        let hwnd = crate::win_dwm::extract_hwnd(cc);
        crate::win_dwm::init_window_dwm(hwnd);
        let monitor_hz = crate::win_dwm::monitor_refresh_hz(hwnd);
        let gpu_adapter_info = cc
            .wgpu_render_state
            .as_ref()
            .map(|rs| {
                let info = rs.adapter.get_info();
                format!("{} ({:?}, {})", info.name, info.backend, info.driver_info)
            })
            .unwrap_or_else(|| "Software / Unknown".to_string());
        Ok(Self::prepare(cc.egui_ctx.clone(), tray_rx, tray_snapshot, safe_mode, preopened_storage)?(hwnd, monitor_hz, gpu_adapter_info))
    }

    pub fn launch(
        cc: &eframe::CreationContext<'_>,
        tray_rx: Option<Receiver<TrayCommand>>,
        tray_snapshot: Arc<Mutex<TrayMenuSnapshot>>,
        safe_mode: bool,
        preopened_storage: Option<Arc<Storage>>,
    ) -> anyhow::Result<Box<dyn eframe::App>> {
        let hwnd = crate::win_dwm::extract_hwnd(cc);
        crate::win_dwm::init_window_dwm(hwnd);
        let monitor_hz = crate::win_dwm::monitor_refresh_hz(hwnd);
        let gpu_adapter_info = cc
            .wgpu_render_state
            .as_ref()
            .map(|rs| {
                let info = rs.adapter.get_info();
                format!("{} ({:?}, {})", info.name, info.backend, info.driver_info)
            })
            .unwrap_or_else(|| "Software / Unknown".to_string());
        let ctx = cc.egui_ctx.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::Builder::new().name("rustsound-startup".into()).spawn(move || {
            trace_boot("worker");
            let result = Self::prepare(ctx.clone(), tray_rx, tray_snapshot, safe_mode, preopened_storage);
            let _ = tx.send(result);
            ctx.request_repaint();
        })?;
        Ok(Box::new(StartingApp {
            rx, hwnd, monitor_hz, gpu_adapter_info, ready: None, failed: false, warmup: false, shown: None,
        }))
    }

    fn prepare(
        ctx: Context,
        tray_rx: Option<Receiver<TrayCommand>>,
        tray_snapshot: Arc<Mutex<TrayMenuSnapshot>>,
        safe_mode: bool,
        preopened_storage: Option<Arc<Storage>>,
    ) -> anyhow::Result<FinishStartup> {
        let perf = rc_ui_core::perf::PerfTelemetry::new();
        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .worker_threads(2)
            .build()?;

        let t_storage = std::time::Instant::now();
        let storage = match preopened_storage {
            Some(st) => st,
            None => Storage::open()?,
        };
        perf.mark_storage_open_ms(t_storage.elapsed().as_secs_f32() * 1000.0);

        let net_cfg: NetConfig = storage.get_protected_json("net_config").ok().flatten().unwrap_or_default();
        let dsp_cfg: DspConfig = storage.get_json("dsp_config").unwrap_or_default();
        let mut theme: UiThemeState = storage.get_json("ui_theme_state_v2").unwrap_or_default();
        let migrated_v4: bool = storage.get_json("ui_new_glass_v4").unwrap_or(false);
        if !migrated_v4 {
            // One-time upgrade to the 2-theme system (`Legacy` / `New`) with living aurora shader backdrop enabled.
            theme.mode = UiMode::CustomGlassStudio;
            theme.classic_variant = ClassicVariant::Dark;
            theme.studio = crate::theme::CustomStudioConfig::preset_new_dark();
            theme.saved_presets = crate::theme::CustomStudioConfig::all_builtin_presets();
            let _ = storage.set_json("ui_theme_state_v2", &theme);
            let _ = storage.set_json("ui_new_glass_v4", &true);
        }
        // Strictly keep only the 2 canonical New variants (`New Dark`, `New Light`).
        theme.saved_presets = crate::theme::CustomStudioConfig::all_builtin_presets();
        theme.studio.sanitize();
        theme.studio.widgets.show_ambient_glow = true;
        if !storage.get_json::<bool>("ui_golos_default_v1").unwrap_or(false) {
            theme.studio.font_preset = FontPreset::GolosText;
            let _ = storage.set_json("ui_golos_default_v1", &true);
            let _ = storage.set_json("ui_theme_state_v2", &theme);
        }
        let discord_enabled: bool = storage.get_json("discord_rpc").unwrap_or(true);
        let language: LanguageSetting = storage.get_json("ui_language_v1").unwrap_or_default();
        let lang_dir = storage.paths().root.join("lang");
        let _ = std::fs::create_dir_all(&lang_dir);
        init_language(language.clone(), Some(&lang_dir));

        let game_mode_cfg: GameModeConfig =
            storage.get_json("game_mode_cfg_v1").unwrap_or_default();
        let mut glass_layout: GlassLayoutState =
            storage.get_json("glass_layout_v1").unwrap_or_default();
        if !migrated_v4 {
            glass_layout.background_mode = GlassBackgroundMode::AcrylicGlass;
            glass_layout.panel_mut(PanelKind::Queue).visible = false;
            glass_layout.panel_mut(PanelKind::Player).dock = DockEdge::Bottom;
            glass_layout.panel_mut(PanelKind::Player).size = [920.0, 72.0];
            glass_layout.panel_mut(PanelKind::Player).rounding = 18.0;
            glass_layout.panel_mut(PanelKind::Player).custom_extent = None;
            let _ = storage.set_json("glass_layout_v1", &glass_layout);
        }
        glass_layout.ensure_all_panels();
        let desktop_widgets: DesktopWidgetsState =
            storage.get_json("desktop_widgets_v1").unwrap_or_default();
        let listenbrainz_token: String = storage
            .get_protected_json::<Option<String>>("listenbrainz_token")
            .ok()
            .flatten()
            .flatten()
            .unwrap_or_default();

        // Defer monthly recap SQLite aggregation off the UI startup critical path.
        let (recap_tx, recap_rx) = std::sync::mpsc::channel();
        {
            let st_recap = storage.clone();
            let wake_recap = ctx.clone();
            rt.handle().spawn_blocking(move || {
                let res = pending_monthly_recap_key(&st_recap);
                let _ = recap_tx.send(res);
                wake_recap.request_repaint();
            });
        }

        let (global_hotkey_rx, hotkeys_handle) =
            spawn_global_media_hotkeys(game_mode_cfg.hotkeys.clone());

        let net = NetClient::new(net_cfg.clone());
        let api = SoundCloudApi::new(net.clone(), storage.clone());
        let audio = AudioEngine::new(rt.handle().clone(), api.clone(), dsp_cfg, discord_enabled);
        let mut hub = DataHub::new(rt.handle().clone(), api.clone());
        if !migrated_v4 {
            hub.prefs.linked_player = false;
            hub.save_prefs();
        }
        audio.set_auto_skip_errors(hub.prefs.auto_skip_errors);
        audio.set_pause_on_device_disconnect(hub.prefs.pause_on_device_disconnect);
        hub.attach_egui_ctx(ctx.clone());
        let last_seen_ver: String = storage.get_json("last_seen_version_v1").unwrap_or_default();
        if hub.prefs.onboarding_done && last_seen_ver != crate::views::whats_new::APP_VERSION {
            hub.show_whats_new = true;
        }
        // If installed via Rustsound-Setup.exe with a pre-selected profile, read first_profile.txt once
        if !hub.prefs.onboarding_done
            && let Some(exe_dir) = std::env::current_exe()
                .ok()
                .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        {
            let pf = exe_dir.join("first_profile.txt");
            if let Ok(raw) = std::fs::read_to_string(&pf) {
                if let Some(prof) = PerformanceProfile::from_tag(&raw) {
                    hub.prefs.performance_profile = prof;
                    apply_profile_to_theme(prof, &mut theme);
                }
                let _ = std::fs::remove_file(&pf);
            }
        }
        let onboarding = OnboardingState::new(hub.prefs.performance_profile);

        if net_cfg.keep_local_bridge_running {
            let net_cl = net.clone();
            let port = net_cfg.local_bridge_port;
            let inbox = hub.inbox.clone();
            rt.handle().spawn(async move {
                if let Ok(h) = rc_net::start_local_bridge(net_cl, port).await {
                    let p = h.port;
                    inbox.send(crate::state::AsyncMessage::BridgeStarted(Ok((p, h))));
                }
            });
        }

        let gpu_backdrop_slot: Arc<Mutex<Option<PendingBackdropUpload>>> =
            Arc::new(Mutex::new(None));

        Ok(Box::new(move |hwnd, monitor_hz, gpu_adapter_info| {
            trace_boot("smtc");
            audio.attach_windows_smtc(hwnd);

            let mut images = ImageStore::new(rt.handle().clone(), api, gpu_backdrop_slot.clone());
            images.set_profile(hub.prefs.performance_profile);

            let initial_font_preset = if theme.mode == UiMode::CustomGlassStudio {
                theme.studio.font_preset
            } else {
                FontPreset::Inter
            };
            let initial_custom_path = theme.studio.custom_font_path.clone();
            trace_boot("fonts");
            let t_fonts = std::time::Instant::now();
            install_fonts(
                &ctx,
                initial_font_preset,
                initial_custom_path.as_deref(),
            );
            perf.mark_fonts_load_ms(t_fonts.elapsed().as_secs_f32() * 1000.0);

            let saved_win_size: [f32; 2] = storage
                .get_json("main_window_size_v1")
                .unwrap_or([1360.0, 840.0]);
            let ppp_init = ctx.pixels_per_point().max(1.0);
            let init_min = crate::win_dwm::adaptive_min_window_size(hwnd, ppp_init);
            ctx
                .send_viewport_cmd(ViewportCommand::MinInnerSize(Vec2::new(
                    init_min[0],
                    init_min[1],
                )));
            // Snap UI rectangles to physical pixels to eliminate subpixel blur during animations/resizes.
            ctx.options_mut(|o| {
                o.tessellation_options.round_rects_to_pixels = true;
            });
            let anims_allowed = hub.prefs.animations_enabled
                && hub.prefs.performance_profile != PerformanceProfile::UltraLite
                && crate::win_dwm::window_animations_enabled();
            let splash_phase = if anims_allowed {
                SplashPhase::WaitingFirstFrame
            } else {
                SplashPhase::Done
            };
            let anims = TransitionManager::new(anims_allowed);

            // Register UI waker so background audio event loop wakes tray/widgets/UI even when hidden.
            let wake_ctx = ctx.clone();
            audio.set_ui_waker(Arc::new(move || wake_ctx.request_repaint()));

            // Background startup confirmation timer so `--minimized` launches also confirm update backup.
            if !safe_mode {
                std::thread::spawn(|| {
                    std::thread::sleep(std::time::Duration::from_secs(5));
                    if let Ok(exe) = std::env::current_exe()
                        && let Some(dir) = exe.parent()
                    {
                        rc_core::mark_startup_ok(dir);
                    }
                });
            }

            trace_boot("game");
            let initial_page = hub.page;
            Self {
                _rt: rt,
                hwnd,
                hub,
                audio,
                images,
                last_font_key: (
                    theme.mode,
                    theme.studio.font_preset,
                    theme.studio.custom_font_path.clone(),
                ),
                theme,
                tray_trimmed: false,
                live_wallpaper: crate::live_wallpaper::LiveWallpaperPlayer::new(),
                studio_drawer: StudioDrawerState::default(),
                dsp_open: false,
                lyrics_open: false,
                lyrics_show_versions: false,
                zen_mode: false,
                sleep_timer_open: false,
                sleep_timer_anchor: None,
                close_ask_open: false,
                discord_enabled,
                mini_mode: false,
                saved_normal_size: Vec2::new(saved_win_size[0], saved_win_size[1]),
                last_dwm_backdrop: None,
                floating_player_region: None,
                safe_mode,
                linked_player_visible: false,
                linked_player_created: false,
                linked_player_styled: false,
                linked_player_hwnd: 0,
                glass_gpu_enabled: false,
                glass_gpu_slot: gpu_backdrop_slot,
                smooth_accent: [1.0, 1.0, 1.0, 1.0],
                smooth_bass: 0.0,
                splash_phase,
                splash_reveal_veil: if matches!(splash_phase, SplashPhase::WaitingFirstFrame) {
                    1.0
                } else {
                    0.0
                },
                anims,
                perf,
                gpu_adapter_info,
                monitor_hz,
                last_page_for_anim: initial_page,
                page_slide_dir: 1.0,
                last_cover_url: None,
                last_ram_sample_at: std::time::Instant::now() - std::time::Duration::from_secs(5),
                language,
                game_mode: GameModeController::new(game_mode_cfg),
                global_hotkey_rx,
                hotkeys_handle,
                capturing_hotkey: None,
                glass_layout,
                active_panel_drag: None,
                active_nav_drag: None,
                active_panel_resize: None,
                desktop_widgets,
                stats_page: StatsPageState::default(),
                listenbrainz_token,
                recap_banner: None,
                recap_rx: Some(recap_rx),
                taskbar_progress: crate::win_dwm::TaskbarProgress::new(hwnd),
                last_ipc_check: std::time::Instant::now() - std::time::Duration::from_secs(2),
                tray_rx,
                tray_snapshot,
                onboarding,
                last_interaction_at: std::time::Instant::now(),
                cached_widget_lyrics: None,
                last_work_min_size: Some(init_min),
                cmd_palette: CommandPaletteState::default(),
                startup_confirm_at: Some(std::time::Instant::now() + std::time::Duration::from_secs(5)),
                close_flush: None,
                close_flush_done: false,
            }
        }))
    }

    /// Unified Zen mode entry/exit handler shared by F11, Escape, overlay toggle, and Zen Exit button.
    /// Starts an interruptible ease-out transition and immediately schedules the next frame without
    /// altering window geometry, DPI, maximize state, or destroying the linked player window.
    pub(super) fn set_zen_mode(&mut self, enabled: bool, ctx: &Context) {
        if self.zen_mode == enabled {
            return;
        }
        self.zen_mode = enabled;
        self.last_interaction_at = std::time::Instant::now();
        let kind = if enabled {
            AnimKind::ZenEnter
        } else {
            AnimKind::ZenExit
        };
        let target = if enabled { 1.0 } else { 0.0 };
        self.anims.animate(AnimSlot::ZenOverlay, target, kind);
        ctx.request_repaint();
    }

    pub fn gpu_adapter_info(&self) -> &str {
        &self.gpu_adapter_info
    }

    #[allow(clippy::too_many_arguments)]
    fn schedule_next_frame(
        &self,
        ctx: &Context,
        playing_audio: bool,
        visualizer_visible: bool,
        focused: bool,
        hidden_or_minimized: bool,
        widgets_active: bool,
        battery_or_game_mode: bool,
        has_pending_work: bool,
    ) {
        let profile = self.hub.prefs.performance_profile;
        let recent_interaction = self.last_interaction_at.elapsed().as_secs_f32() < 0.85
            || self.active_panel_drag.is_some()
            || self.active_panel_resize.is_some()
            || self.cmd_palette.open
            || !self.hub.toasts.is_empty();
        let pacing = compute_frame_pacing(FrameScheduleInput {
            monitor_hz: self.monitor_hz,
            fps_limit: self.hub.prefs.fps_limit,
            animations_active: self.anims.has_active()
                || !matches!(self.splash_phase, SplashPhase::Done),
            recent_interaction,
            playing_audio,
            visualizer_visible,
            focused,
            hidden_or_minimized,
            widgets_active,
            battery_or_game_mode,
            ultra_lite: profile == PerformanceProfile::UltraLite,
            lite: profile == PerformanceProfile::Lite,
            has_pending_work,
        });
        match pacing {
            FramePacing::Immediate => ctx.request_repaint(),
            FramePacing::AfterMs(ms) => {
                ctx.request_repaint_after(std::time::Duration::from_millis(ms));
            }
        }
    }

    pub(super) fn apply_lyrics_action(&mut self, action: LyricsUiAction, snap: &PlaybackSnapshot) {
        match action {
            LyricsUiAction::None => {}
            LyricsUiAction::ForceRefresh => {
                if let Some(ref trk) = snap.current_track {
                    self.hub.ensure_lyrics_for_track(trk, true);
                }
            }
            LyricsUiAction::SetOffset(seconds) => self.hub.set_lyrics_offset(seconds),
            LyricsUiAction::SelectAlternative(idx) => {
                self.hub.select_lyrics_alternative(idx);
                self.lyrics_show_versions = false;
                self.cached_widget_lyrics = None;
            }
            LyricsUiAction::GenerateLocalWhisper => {
                if let Some(trk) = snap.current_track.clone() {
                    self.hub.generate_local_whisper_lyrics(trk, &self.audio);
                }
            }
            LyricsUiAction::CancelLocalWhisper => {
                self.hub.cancel_whisper();
            }
        }
    }

    fn save_theme(&self) {
        let storage = self.hub.api.storage();
        let theme = self.theme.clone();
        self._rt.spawn_blocking(move || {
            let _ = storage.set_json("ui_theme_state_v2", &theme);
        });
    }

    fn sync_fonts(&mut self, ctx: &Context) {
        let key = (
            self.theme.mode,
            self.theme.studio.font_preset,
            self.theme.studio.custom_font_path.clone(),
        );
        if key != self.last_font_key || self.studio_drawer.fonts_dirty {
            self.studio_drawer.fonts_dirty = false;
            let preset = if self.theme.mode == UiMode::CustomGlassStudio {
                self.theme.studio.font_preset
            } else {
                FontPreset::Inter
            };
            install_fonts(ctx, preset, self.theme.studio.custom_font_path.as_deref());
            self.last_font_key = key;
        }
    }

    /// Floating bottom player now renders cleanly inside the main window with smooth anti-aliased
    /// rounding and zero 1-bit Win32 `SetWindowRgn` cutout (preventing jagged corners & tooltip clipping).
    fn has_floating_player_strip(&self) -> bool {
        false
    }

    fn sync_dwm_backdrop(&mut self) {
        let desired = if self.has_floating_player_strip()
            || self.safe_mode
            || !self.hub.prefs.transparent_window
        {
            DwmBackdrop::Solid
        } else if self.hub.prefs.performance_profile.is_lite() {
            if self.theme.mode == UiMode::CustomGlassStudio
                && self.glass_layout.background_mode == GlassBackgroundMode::TransparentDesktop
            {
                DwmBackdrop::Transparent
            } else {
                DwmBackdrop::Solid
            }
        } else {
            match self.hub.auth {
                AuthPhase::Authenticated(_) => match self.theme.mode {
                    UiMode::SoundCloudClassic => DwmBackdrop::Solid,
                    UiMode::CustomGlassStudio => match self.glass_layout.background_mode {
                        GlassBackgroundMode::TransparentDesktop => DwmBackdrop::Transparent,
                        GlassBackgroundMode::AcrylicGlass => DwmBackdrop::Acrylic,
                        GlassBackgroundMode::Wallpaper => self.theme.studio.dwm_backdrop,
                    },
                },
                _ => DwmBackdrop::Solid,
            }
        };
        if self.last_dwm_backdrop != Some(desired) {
            crate::win_dwm::apply_dwm_backdrop(self.hwnd, desired);
            self.last_dwm_backdrop = Some(desired);
        }
    }

    fn toggle_mini_player(&mut self, ctx: &Context) {
        self.mini_mode = !self.mini_mode;
        if self.mini_mode {
            let cur = ctx.content_rect().size();
            if cur.x > 600.0 {
                self.saved_normal_size = cur;
            }
            ctx.send_viewport_cmd(ViewportCommand::Maximized(false));
            ctx.send_viewport_cmd(ViewportCommand::MinInnerSize(Vec2::new(360.0, 128.0)));
            ctx.send_viewport_cmd(ViewportCommand::InnerSize(Vec2::new(416.0, 144.0)));
            crate::win_dwm::set_always_on_top(self.hwnd, true);
        } else {
            crate::win_dwm::set_always_on_top(self.hwnd, false);
            let min_sz = crate::win_dwm::adaptive_min_window_size(
                self.hwnd,
                ctx.pixels_per_point().max(1.0),
            );
            ctx.send_viewport_cmd(ViewportCommand::MinInnerSize(Vec2::new(
                min_sz[0], min_sz[1],
            )));
            ctx.send_viewport_cmd(ViewportCommand::InnerSize(self.saved_normal_size));
        }
    }

    fn poll_tray_commands(&mut self, ctx: &Context) {
        let cmds: Vec<TrayCommand> = self
            .tray_rx
            .as_ref()
            .map(|rx| rx.try_iter().collect())
            .unwrap_or_default();
        for cmd in cmds {
            match cmd {
                TrayCommand::ShowWindow => {
                    ctx.send_viewport_cmd(ViewportCommand::Visible(true));
                    ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
                    crate::win_dwm::restore_and_focus(self.hwnd);
                }
                TrayCommand::PrevTrack => self.audio.prev_track(),
                TrayCommand::TogglePlayPause => self.audio.toggle_play_pause(),
                TrayCommand::NextTrack => self.audio.next_track(),
                TrayCommand::LikeCurrentTrack => {
                    if let Some(tr) = self.audio.current_track() {
                        self.hub.toggle_like(&tr);
                        self.hub.push_toast(format!("Лайк: {}", tr.title));
                    }
                }
                TrayCommand::ToggleMiniPlayer => {
                    ctx.send_viewport_cmd(ViewportCommand::Visible(true));
                    self.toggle_mini_player(ctx);
                    crate::win_dwm::restore_and_focus(self.hwnd);
                }
                TrayCommand::Quit => {
                    ctx.send_viewport_cmd(ViewportCommand::Close);
                }
            }
        }
    }

    fn poll_ipc_open_url(&mut self) {
        if self.last_ipc_check.elapsed().as_millis() < 900
            || self.hub.loading_search
            || !matches!(self.hub.auth, AuthPhase::Authenticated(_))
        {
            return;
        }
        self.last_ipc_check = std::time::Instant::now();
        match rc_core::ipc::take_soundcloud_url() {
            Ok(Some(url)) => self.hub.resolve_and_open_url(&url),
            Ok(None) => {}
            Err(_) => tracing::warn!("Unable to read SoundCloud link inbox"),
        }
    }

    fn execute_hotkey_action(&mut self, ctx: &Context, act: GlobalHotkeyAction) {
        let hk = &self.game_mode.config.hotkeys;
        match act {
            GlobalHotkeyAction::PlayPause => {
                self.audio.toggle_play_pause();
            }
            GlobalHotkeyAction::NextTrack => {
                self.audio.next_track();
            }
            GlobalHotkeyAction::PrevTrack => {
                self.audio.prev_track();
            }
            GlobalHotkeyAction::ToggleGameMode => {
                self.game_mode.config.manual_enabled = !self.game_mode.config.manual_enabled;
                let _ = self
                    .hub
                    .api
                    .storage()
                    .set_json("game_mode_cfg_v1", &self.game_mode.config);
                self.hub
                    .push_toast(if self.game_mode.config.manual_enabled {
                        loc("Game Mode enabled", "Режим игры включён")
                    } else {
                        loc("Game Mode disabled", "Режим игры выключен")
                    });
            }
            GlobalHotkeyAction::LikeCurrentTrack => {
                let lbl = hk.like_track_bind.label();
                if let Some(tr) = self.audio.current_track() {
                    self.hub.toggle_like(&tr);
                    self.hub.push_toast(format!(
                        "{} ({lbl}): {}",
                        loc("Liked", "Лайк"),
                        tr.title
                    ));
                }
            }
            GlobalHotkeyAction::VolumeUp => {
                let v = self.audio.adjust_volume(0.07);
                self.hub.push_volume_toast((v * 100.0).round() as u32);
            }
            GlobalHotkeyAction::VolumeDown => {
                let v = self.audio.adjust_volume(-0.07);
                self.hub.push_volume_toast((v * 100.0).round() as u32);
            }
            GlobalHotkeyAction::MuteToggle => {
                self.audio.toggle_mute();
                let snap = self.audio.snapshot();
                self.hub.push_toast(if snap.muted {
                    loc("Muted", "Звук выключен")
                } else {
                    loc("Unmuted", "Звук включён")
                });
            }
            GlobalHotkeyAction::SeekForward => {
                let snap = self.audio.snapshot();
                if snap.current_track.is_some() {
                    let target = (snap.position_secs + 10.0).min(snap.duration_secs.max(0.0));
                    self.audio.seek_seconds(target);
                }
            }
            GlobalHotkeyAction::SeekBackward => {
                let snap = self.audio.snapshot();
                if snap.current_track.is_some() {
                    let target = (snap.position_secs - 10.0).max(0.0);
                    self.audio.seek_seconds(target);
                }
            }
            GlobalHotkeyAction::ToggleWidgetsGhost => {
                let lbl = hk.widgets_ghost_bind.label();
                let on = self.desktop_widgets.toggle_all_ghost();
                let _ = self
                    .hub
                    .api
                    .storage()
                    .set_json("desktop_widgets_v1", &self.desktop_widgets);
                self.hub.push_toast(if on {
                    format!(
                        "{} ({lbl})",
                        loc("Widgets Ghost Mode ON", "Призрак виджетов ВКЛ")
                    )
                } else {
                    format!(
                        "{} ({lbl})",
                        loc("Widgets Ghost Mode OFF", "Призрак виджетов ВЫКЛ")
                    )
                });
            }
            GlobalHotkeyAction::ToggleMiniPlayer => {
                self.toggle_mini_player(ctx);
            }
            GlobalHotkeyAction::CycleEqPreset => {
                let preset = self.audio.cycle_dsp_preset();
                self.hub.push_toast(format!("EQ: {}", preset.title()));
            }
        }
    }

    fn handle_shortcuts(&mut self, ctx: &Context) {
        if self.capturing_hotkey.is_some() && self.hub.page != NavPage::Settings {
            self.capturing_hotkey = None;
            self.hotkeys_handle.set_paused(false);
        }
        if self.capturing_hotkey.is_some() {
            self.hotkeys_handle.set_paused(true);
            for _ in self.global_hotkey_rx.try_iter() {}
            return;
        }
        self.hotkeys_handle.set_paused(false);

        let hk = self.game_mode.config.hotkeys.clone();
        // Poll global hardware media & in-game hotkeys (work even in fullscreen games or minimized)
        for act in self.global_hotkey_rx.try_iter().collect::<Vec<_>>() {
            if hk.is_action_enabled(act) {
                self.execute_hotkey_action(ctx, act);
            }
        }

        if !matches!(self.hub.auth, AuthPhase::Authenticated(_)) {
            return;
        }
        let typing = ctx.egui_wants_keyboard_input();
        let failed_global = self.hotkeys_handle.failed_actions();
        let mut local_actions: Vec<GlobalHotkeyAction> = Vec::new();
        let mut toggle_mini = false;
        let mut toggle_gm = false;
        let mut nav_back = false;
        let mut nav_fwd = false;
        let mut space_handled_by_bind = false;
        let mut toggle_zen = false;
        let mut toggle_perf_hud = false;
        ctx.input(|i| {
            // In-app execution for custom single-key binds (or binds whose global slot was busy in OS)
            if !typing {
                for &act in ALL_HOTKEY_ACTIONS {
                    if !hk.is_action_enabled(act) {
                        continue;
                    }
                    let bind = hk.binding(act);
                    let run_locally = !bind.is_safe_global() || failed_global.contains(&act);
                    if run_locally && bind.matches_egui_input(i) {
                        if bind.vk == 0x20 && !bind.ctrl && !bind.alt && !bind.shift {
                            space_handled_by_bind = true;
                        }
                        local_actions.push(act);
                    }
                }
            }

            // Side mouse buttons Mouse4 / Mouse5 + Alt+Left / Alt+Right for Back/Forward navigation!
            if i.pointer.button_pressed(egui::PointerButton::Extra1)
                || (i.modifiers.alt && i.key_pressed(egui::Key::ArrowLeft))
            {
                nav_back = true;
            }
            if i.pointer.button_pressed(egui::PointerButton::Extra2)
                || (i.modifiers.alt && i.key_pressed(egui::Key::ArrowRight))
            {
                nav_fwd = true;
            }
            if i.modifiers.ctrl && i.key_pressed(egui::Key::E) {
                self.theme.mode = UiMode::CustomGlassStudio;
                self.studio_drawer.open = !self.studio_drawer.open;
                self.save_theme();
            }
            if i.modifiers.ctrl && i.key_pressed(egui::Key::K) {
                self.cmd_palette.toggle();
            }
            if !typing && i.key_pressed(egui::Key::Slash) {
                self.cmd_palette.toggle();
            }
            if i.modifiers.ctrl && i.modifiers.shift && i.key_pressed(egui::Key::P) {
                toggle_perf_hud = true;
            }
            if i.modifiers.ctrl && i.key_pressed(egui::Key::M) {
                toggle_mini = true;
            }
            if i.modifiers.ctrl && i.key_pressed(egui::Key::G) {
                toggle_gm = true;
            }
            if !typing && i.key_pressed(egui::Key::F11) {
                toggle_zen = true;
            }
            if !typing && !space_handled_by_bind && i.key_pressed(egui::Key::Space) {
                self.audio.toggle_play_pause();
            }
        });
        if toggle_zen {
            self.set_zen_mode(!self.zen_mode, ctx);
        }
        if toggle_perf_hud {
            self.hub.prefs.perf_hud_open = !self.hub.prefs.perf_hud_open;
            self.hub.save_prefs();
        }
        for act in local_actions {
            self.execute_hotkey_action(ctx, act);
        }
        if nav_back {
            self.hub.go_back();
        }
        if nav_fwd {
            self.hub.go_forward();
        }
        if toggle_mini {
            self.toggle_mini_player(ctx);
        }
        if toggle_gm {
            self.game_mode.config.manual_enabled = !self.game_mode.config.manual_enabled;
            let _ = self
                .hub
                .api
                .storage()
                .set_json("game_mode_cfg_v1", &self.game_mode.config);
            self.hub
                .push_toast(if self.game_mode.config.manual_enabled {
                    loc("Game Mode enabled (Ctrl+G)", "Режим игры включён (Ctrl+G)")
                } else {
                    loc("Game Mode disabled", "Режим игры выключен")
                });
        }
    }

    fn draw_dx12_glass_backdrop(&self, ctx: &Context, _accent: Color32, is_auth: bool, screen: Rect) {
        if self.safe_mode || self.hub.prefs.performance_profile.is_lite() {
            return;
        }
        let s = &self.theme.studio;
        if !is_auth && !s.widgets.show_ambient_glow {
            return;
        }
        let time = ctx.input(|i| i.time) as f32 * s.animation_speed.clamp(0.2, 2.5);
        let bg_a = match s.dwm_backdrop {
            DwmBackdrop::Transparent => 0.45,
            DwmBackdrop::Acrylic => 0.78,
            DwmBackdrop::Mica => 0.85,
            DwmBackdrop::Solid => 1.0,
        };

        let like_pulse = ctx
            .data(|d| d.get_temp::<std::time::Instant>(Id::unique("rc_like_pulse_at")))
            .map(|at| (1.0 - at.elapsed().as_secs_f32() / 0.85).clamp(0.0, 1.0))
            .unwrap_or(0.0);
        if like_pulse > 0.001 {
            crate::anim::request_paced_repaint(ctx);
        }
        let wave_intensity = if self.audio.snapshot().personal_wave {
            1.0
        } else {
            0.35
        };

            let (mx, my) = ctx
                .input(|i| i.pointer.latest_pos())
                .map(|p| (p.x / screen.width().max(1.0), p.y / screen.height().max(1.0)))
                .unwrap_or((-0.5, -0.5));
            let uniforms_frost = mx;
            let uniforms_glow = my;
            // Glass Mood Lens: smoothly drift backdrop tint toward currently hovered cover art.
            let mut mood_rgb = [0.0f32; 3];
            let mut mood_alpha = 0.0f32;
            if self.hub.prefs.glass_mood_lens {
                let seen_at = ctx.data(|d| d.get_temp::<std::time::Instant>(Id::unique("rc_mood_lens_seen_at")));
                let active_hov = seen_at.is_some_and(|at| at.elapsed().as_secs_f32() < 0.09);
                let target_a = if active_hov { 1.0 } else { 0.0 };
                mood_alpha = ctx.animate_bool_with_time(Id::unique("rc_mood_lens_alpha"), active_hov, 0.42);
                if target_a > 0.5 || mood_alpha > 0.01 {
                    let tgt = ctx.data(|d| d.get_temp::<[f32; 3]>(Id::unique("rc_mood_lens_target"))).unwrap_or([0.0; 3]);
                    let mut cur = ctx.data(|d| d.get_temp::<[f32; 3]>(Id::unique("rc_mood_lens_cur"))).unwrap_or(tgt);
                    for i in 0..3 {
                        cur[i] += (tgt[i] - cur[i]) * 0.14;
                    }
                    ctx.data_mut(|d| d.insert_temp(Id::unique("rc_mood_lens_cur"), cur));
                    mood_rgb = cur;
                    if mood_alpha > 0.01 {
                        crate::anim::request_paced_repaint(ctx);
                    }
                }
            }
            // Time-of-day Atmosphere subtle temperature shift using local OS clock.
            let tod_shift = if self.hub.prefs.time_atmosphere {
                let hour = {
                    #[cfg(target_os = "windows")]
                    {
                        #[repr(C)]
                        struct SysTime { y: u16, mo: u16, dw: u16, d: u16, h: u16, mi: u16, s: u16, ms: u16 }
                        unsafe extern "system" { fn GetLocalTime(lp: *mut SysTime); }
                        let mut st = SysTime { y: 0, mo: 0, dw: 0, d: 0, h: 12, mi: 0, s: 0, ms: 0 };
                        unsafe { GetLocalTime(&mut st); }
                        st.h
                    }
                    #[cfg(not(target_os = "windows"))]
                    { 22u16 }
                };
                match hour {
                    6..=10 => [-0.010, 0.012, 0.028, 1.0f32], // Crisp morning pearl-blue
                    11..=16 => [0.004, 0.006, 0.012, 0.5],   // Balanced clear day
                    17..=21 => [0.026, 0.010, -0.008, 1.0],  // Warm dusk amber-slate
                    _ => [-0.008, -0.004, 0.018, 0.8],       // Deep obsidian night
                }
            } else {
                [0.0, 0.0, 0.0, 0.0]
            };

            // Blend currently playing track's dominant cover accent smoothly into BOTH Dark & Light themes!
            let cover_rgb_opt = self
                .audio
                .snapshot()
                .current_track
                .as_ref()
                .and_then(|t| t.best_artwork_url())
                .and_then(|u| self.images.accent_for_url(&u));
            let cover_tint_a = if is_auth {
                0.0
            } else if cover_rgb_opt.is_some() {
                if self.theme.classic_variant == ClassicVariant::Light { 0.85 } else { 0.90 }
            } else {
                0.0
            };
            let cover_tgt = cover_rgb_opt
                .map(|c| [c[0] as f32 / 255.0, c[1] as f32 / 255.0, c[2] as f32 / 255.0])
                .unwrap_or([self.smooth_accent[0], self.smooth_accent[1], self.smooth_accent[2]]);
            let mut cover_cur = ctx
                .data(|d| d.get_temp::<[f32; 3]>(Id::unique("rc_bg_cover_cur")))
                .unwrap_or(cover_tgt);
            for i in 0..3 {
                cover_cur[i] += (cover_tgt[i] - cover_cur[i]) * 0.08;
            }
            ctx.data_mut(|d| d.insert_temp(Id::unique("rc_bg_cover_cur"), cover_cur));
            let _ = bg_a;
            let uniforms = GlassUniforms {
            resolution: [screen.width().max(1.0), screen.height().max(1.0)],
            time,
            blur_strength: if is_auth { 0.85 } else { s.blur_strength },
            accent_primary: [mood_rgb[0], mood_rgb[1], mood_rgb[2], mood_alpha],
            accent_secondary: tod_shift,
            bg_tint: [
                cover_cur[0],
                cover_cur[1],
                cover_cur[2],
                cover_tint_a,
            ],
            frost_grain: uniforms_frost,
            glow_intensity: uniforms_glow,
            bass_energy: self.smooth_bass,
            has_texture: 0.0,
            like_pulse,
            wave_intensity,
            _pad0: [
                if self.theme.classic_variant == ClassicVariant::Light { 1.0 } else { 0.0 },
                0.0,
            ],
        };

        ctx.layer_painter(egui::LayerId::background()).add(
            egui_wgpu::Callback::new_paint_callback(screen, GlassBackdropCallback { uniforms }),
        );
    }

    fn draw_window_controls(
        &mut self,
        ui: &mut Ui,
        ctx: &Context,
        fg: Color32,
        hover_bg: Color32,
        allow_maximize: bool,
    ) -> bool {
        let mut any_busy = false;
        let is_max = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
        let close_tip = match self.hub.prefs.close_behavior {
            crate::state::CloseBehavior::MinimizeToTray => {
                loc("Minimize to tray", "Свернуть в трей")
            }
            crate::state::CloseBehavior::QuitApp => loc("Exit Nimbus", "Закрыть Nimbus"),
            crate::state::CloseBehavior::AskEveryTime => {
                loc("Close / Minimize...", "Закрыть / Свернуть...")
            }
        };
        let close_r = icon_btn(
            ui,
            "win_close",
            Icon::Close,
            Vec2::new(34.0, 28.0),
            13.5,
            Color32::TRANSPARENT,
            Color32::from_rgba_unmultiplied(255, 85, 0, 190),
            fg,
            Color32::WHITE,
            6.0,
        )
        .on_hover_text(close_tip);
        any_busy |= close_r.hovered() || close_r.is_pointer_button_down_on();
        if close_r.clicked() {
            match self.hub.prefs.close_behavior {
                crate::state::CloseBehavior::MinimizeToTray if self.tray_rx.is_some() => {
                    ctx.send_viewport_cmd(ViewportCommand::Visible(false));
                }
                crate::state::CloseBehavior::AskEveryTime => {
                    self.close_ask_open = true;
                }
                _ => {
                    ctx.send_viewport_cmd(ViewportCommand::Close);
                }
            }
        }
        if allow_maximize {
            let max_r = icon_btn(
                ui,
                "win_max",
                Icon::Maximize,
                Vec2::new(34.0, 28.0),
                13.5,
                Color32::TRANSPARENT,
                hover_bg,
                fg,
                Color32::WHITE,
                6.0,
            );
            any_busy |= max_r.hovered() || max_r.is_pointer_button_down_on();
            if max_r.clicked() {
                crate::win_dwm::set_window_maximized(self.hwnd, !is_max);
                ctx.send_viewport_cmd(ViewportCommand::Maximized(!is_max));
            }
        }
        let min_r = icon_btn(
            ui,
            "win_min",
            Icon::Minimize,
            Vec2::new(34.0, 28.0),
            13.5,
            Color32::TRANSPARENT,
            hover_bg,
            fg,
            Color32::WHITE,
            6.0,
        );
        any_busy |= min_r.hovered() || min_r.is_pointer_button_down_on();
        if min_r.clicked() {
            crate::win_dwm::minimize_window(self.hwnd);
            ctx.send_viewport_cmd(ViewportCommand::Minimized(true));
        }
        any_busy
    }

}

impl eframe::App for RustsoundApp {
    fn on_exit(&mut self) {
        self.live_wallpaper.stop();
        self.hub.cancel_whisper();
        crate::win_dwm::unbind_linked_player(self.hwnd);
    }

    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        if matches!(self.last_dwm_backdrop, Some(
            DwmBackdrop::Transparent | DwmBackdrop::Acrylic | DwmBackdrop::Mica
        )) {
            [0.0, 0.0, 0.0, 0.0]
        } else if self.theme.mode == UiMode::SoundCloudClassic
            && self.theme.classic_variant == ClassicVariant::Light
        {
            [1.0, 1.0, 1.0, 1.0]
        } else if self.theme.mode == UiMode::CustomGlassStudio {
            let tint = self.theme.studio.bg_tint;
            [
                tint[0] as f32 / 255.0,
                tint[1] as f32 / 255.0,
                tint[2] as f32 / 255.0,
                1.0,
            ]
        } else {
            [0.05, 0.05, 0.06, 1.0]
        }
    }

    fn logic(&mut self, ctx: &Context, _frame: &mut eframe::Frame) {
        trace_boot("tray");
        self.poll_tray_commands(ctx);
        if ctx.input(|i| i.viewport().close_requested()) && !self.close_flush_done {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            if self.close_flush.is_none() {
                let audio = self.audio.clone();
                let wake = ctx.clone();
                let (tx, rx) = std::sync::mpsc::channel();
                self.close_flush = Some(rx);
                std::thread::spawn(move || {
                    audio.flush_playback_storage();
                    let _ = tx.send(());
                    wake.request_repaint();
                });
            }
        }
        if self.close_flush.as_ref().is_some_and(|rx| !matches!(rx.try_recv(), Err(std::sync::mpsc::TryRecvError::Empty))) {
            self.close_flush = None;
            self.close_flush_done = true;
            ctx.send_viewport_cmd(ViewportCommand::Close);
        }
    }

    fn ui(&mut self, root_ui: &mut Ui, frame: &mut eframe::Frame) {
        trace_boot("frame");
        let frame_start = std::time::Instant::now();
        let ctx_owned = root_ui.ctx().clone();
        let ctx = &ctx_owned;
        let profile = self.hub.prefs.performance_profile;

        // Sync global animation settings immediately without losing state/queue.
        self.anims.enabled = self.hub.prefs.animations_enabled
            && profile != PerformanceProfile::UltraLite;
        self.anims.speed = if self.theme.mode == UiMode::CustomGlassStudio {
            self.theme.studio.animation_speed.clamp(0.4, 2.5)
        } else {
            1.0
        };
        let anim_delay_ms = if matches!(self.hub.prefs.fps_limit, Some(0)) {
            0
        } else if let Some(cap) = self.hub.prefs.fps_limit {
            (1000.0 / cap.clamp(15, 360) as f32).floor().max(2.0) as u64
        } else if profile == PerformanceProfile::UltraLite {
            50
        } else if profile == PerformanceProfile::Lite {
            33
        } else {
            0
        };
        crate::anim::set_anim_frame_delay_ms(ctx, anim_delay_ms);
        let dt = self.anims.begin_frame();

        if let Some(rx) = &self.recap_rx
            && let Ok(banner) = rx.try_recv()
        {
            self.recap_banner = banner;
            self.recap_rx = None;
        }

        // Only allocate/register the WGSL Glass backdrop pipeline when Glass Studio mode is actually active!
        let main_hidden = crate::win_dwm::is_window_hidden_or_minimized(self.hwnd);
        let use_glass_gpu = !main_hidden && !self.safe_mode
            && !profile.is_lite()
            && self.theme.mode == UiMode::CustomGlassStudio;
        if self.glass_gpu_enabled != use_glass_gpu
            && let Some(render_state) = frame.wgpu_render_state()
        {
            if use_glass_gpu {
                GlassGpuResources::register(render_state, self.glass_gpu_slot.clone());
                self.images.invalidate_gpu_backdrop();
            } else {
                self.glass_gpu_slot.lock().take();
                self.images.invalidate_gpu_backdrop();
                render_state.renderer.write().callback_resources.remove::<GlassGpuResources>();
            }
            self.glass_gpu_enabled = use_glass_gpu;
        }
        let is_new_light = self.theme.mode == UiMode::CustomGlassStudio
            && self.theme.classic_variant == ClassicVariant::Light;
        ctx.data_mut(|d| {
            d.insert_temp(Id::unique("rc_glass_gpu_active"), self.glass_gpu_enabled);
            d.insert_temp(Id::unique("rc_is_light_theme"), is_new_light);
        });
        ctx.all_styles_mut(|s| {
            s.interaction.selectable_labels = false;
            s.animation_time = if !self.anims.enabled { 0.0 } else { 0.14 };
        });
        ctx.data_mut(|d| d.insert_temp(egui::Id::unique("performance_profile"), profile));

        for tb_act in crate::win_dwm::drain_taskbar_actions() {
            match tb_act {
                crate::win_dwm::TaskbarButtonAction::Prev => self.audio.prev_track(),
                crate::win_dwm::TaskbarButtonAction::PlayPause => self.audio.toggle_play_pause(),
                crate::win_dwm::TaskbarButtonAction::Next => self.audio.next_track(),
            }
        }
        trace_boot("ipc");
        self.poll_ipc_open_url();
        trace_boot("poll");
        let has_more_inbox = self.hub.poll();
        self.hub.tick_play_all(&self.audio);
        if !self.safe_mode
            && self
                .startup_confirm_at
                .is_some_and(|at| std::time::Instant::now() >= at)
        {
            self.startup_confirm_at = None;
            if let Ok(exe) = std::env::current_exe()
                && let Some(dir) = exe.parent()
            {
                rc_core::mark_startup_ok(dir);
            }
        }
        self.hub.tick_live_search();
        trace_boot("audio");
        self.audio.poll_events();
        self.handle_shortcuts(ctx);
        if !self.has_floating_player_strip() {
            crate::win_dwm::clear_floating_player_region(self.hwnd, &mut self.floating_player_region);
        }

        if ctx.input(|i| i.viewport().close_requested())
            && !self.mini_mode
            && matches!(self.splash_phase, SplashPhase::Done)
        {
            let sz = ctx.content_rect().size();
            if sz.x >= 500.0 && sz.y >= 400.0 {
                let _ = self
                    .hub
                    .api
                    .storage()
                    .set_json("main_window_size_v1", &[sz.x, sz.y]);
            }
        }

        // Adapt minimum window size to current monitor work area (only after splash finishes).
        if !self.mini_mode && matches!(self.splash_phase, SplashPhase::Done) {
            let cur_min = crate::win_dwm::adaptive_min_window_size(
                self.hwnd,
                ctx.pixels_per_point().max(1.0),
            );
            if self.last_work_min_size != Some(cur_min) {
                self.last_work_min_size = Some(cur_min);
                ctx.send_viewport_cmd(ViewportCommand::MinInnerSize(Vec2::new(
                    cur_min[0],
                    cur_min[1],
                )));
            }
        }

        // Pin currently visible covers across frames so eviction never flashes visible artwork.
        self.images.begin_frame();

        trace_boot("snapshot");
        let snap = self.audio.snapshot();
        {
            let cur_title = snap.current_track.as_ref().map(|t| t.title.clone());
            let cur_artist = snap
                .current_track
                .as_ref()
                .map(|t| t.user.display_name().to_string());
            let cur_liked = snap
                .current_track
                .as_ref()
                .is_some_and(|t| self.hub.liked_ids.contains(&t.id));
            let acc = if self.theme.mode == UiMode::CustomGlassStudio {
                if self.theme.classic_variant == ClassicVariant::Light {
                    [20, 24, 34]
                } else {
                    [245, 246, 250]
                }
            } else {
                [255, 85, 0]
            };
            let desired = TrayMenuSnapshot {
                track_title: cur_title,
                track_artist: cur_artist,
                is_playing: snap.state.is_active(),
                is_liked: cur_liked,
                is_russian: crate::i18n::is_russian(),
                accent_rgb: acc,
            };
            let mut slot = self.tray_snapshot.lock();
            if *slot != desired {
                *slot = desired;
            }
        }
        let tb_prog = if snap.duration_secs > 0.5 {
            (snap.position_secs / snap.duration_secs).clamp(0.0, 1.0)
        } else {
            0.0
        };
        trace_boot("taskbar");
        self.taskbar_progress.update(
            snap.state.is_active(),
            tb_prog as f32,
            snap.current_track.is_some(),
        );

        trace_boot("widgets");
        if main_hidden {
            let _ = self.sync_linked_player(ctx, &snap, float_rgb_to_c32(self.smooth_accent), false);
        }
        let lyrics_track = if !main_hidden && (self.zen_mode || (self.lyrics_open && !self.mini_mode)) {
            snap.current_track.as_ref()
        } else {
            None
        };
        self.hub.tick_automatic_lyrics(lyrics_track, &self.audio);
        let is_focused_early = ctx.input(|i| i.viewport().focused.unwrap_or(true));
        let detached_player_on = {
            let pc = self.glass_layout.panel(PanelKind::Player);
            pc.visible && pc.detached
        };
        let widgets_active = self.desktop_widgets.any_enabled();
        if profile == PerformanceProfile::UltraLite || self.hub.prefs.auto_trim_ram_cache {
            self.images.trim_ram_cache_if_needed();
        }

        let gm_active = self.game_mode.tick(!main_hidden && is_focused_early);
        self.audio.set_game_mode(gm_active);
        if main_hidden {
            self.live_wallpaper.stop();
        }
        // Smart FFT power-saving: compute spectrum ONLY when a live visualizer is actually visible and playing!
        self.audio
            .set_low_memory_mode(main_hidden || gm_active || profile.is_lite());
        let hide_widgets = gm_active && self.game_mode.config.hide_widgets_in_game;
        let visualizer_visible = profile != PerformanceProfile::UltraLite && snap.state.is_active()
            && ((self.desktop_widgets.visualizer.enabled && !hide_widgets)
                || (!self.hub.prefs.performance_profile.is_lite()
                    && !main_hidden
                    && is_focused_early
                    && (self.zen_mode
                        || self.mini_mode
                        || self.hub.page == NavPage::Home
                        || self.hub.page == NavPage::TrackDetail
                        || self.hub.page == NavPage::Reels)));
        self.audio.set_spectrum_enabled(visualizer_visible);

        // Render independent OS-level Desktop Widgets & Detached Player Capsule BEFORE early hidden-return
        // so they keep living on the desktop / screen even while the main Rustsound window is in tray!
        if matches!(self.hub.auth, AuthPhase::Authenticated(_))
            && (widgets_active || detached_player_on)
        {
            ctx.data_mut(|data| {
                data.insert_temp(
                    egui::Id::unique("rustsound_transparent_window"),
                    !self.safe_mode,
                )
            });
            self.images.set_profile(self.hub.prefs.performance_profile);
            self.images.poll_decoded(ctx);
            self.stats_page
                .refresh_if_needed(&self.hub.api.storage(), false);
            let live_acc = float_rgb_to_c32(self.smooth_accent);
            let lyrics_rev = self.hub.lyrics_revision;
            let cur_lyric: Option<String> = snap.current_track.as_ref().and_then(|t| {
                let need_reload = self
                    .cached_widget_lyrics
                    .as_ref()
                    .map(|(id, rev, _)| *id != t.id || *rev != lyrics_rev)
                    .unwrap_or(true);
                if need_reload {
                    let loaded: Option<rc_core::TrackLyrics> = self
                        .hub
                        .api
                        .storage()
                        .get_json(&format!("lyrics_v2_{}", t.id))
                        .unwrap_or(None);
                    self.cached_widget_lyrics = Some((t.id, lyrics_rev, loaded));
                }
                self.cached_widget_lyrics
                    .as_ref()
                    .and_then(|(_, _, opt)| opt.as_ref())
                    .and_then(|l| {
                        let pos_s = snap.position_secs + l.offset_secs;
                        l.synced
                            .iter()
                            .rfind(|ln| ln.time_secs <= pos_s)
                            .map(|ln| ln.text.clone())
                    })
            });
            if widgets_active
                && render_desktop_widgets(
                    ctx,
                    &mut self.desktop_widgets,
                    &snap,
                    &self.audio,
                    &mut self.images,
                    &self.stats_page.cached_summary,
                    cur_lyric.as_deref(),
                    live_acc,
                    hide_widgets,
                )
            {
                let _ = self
                    .hub
                    .api
                    .storage()
                    .set_json("desktop_widgets_v1", &self.desktop_widgets);
            }
            let hide_for_self = self.glass_layout.panel(PanelKind::Player).dynamic_island
                && !main_hidden
                && is_focused_early;
            let hide_for_fs = self.hub.prefs.hide_island_in_fullscreen
                && self.glass_layout.panel(PanelKind::Player).dynamic_island
                && crate::widgets_desktop::is_other_app_fullscreen(self.hwnd);
            if detached_player_on && !hide_for_self && !hide_for_fs {
                let p_mut = self.glass_layout.panel_mut(PanelKind::Player);
                if render_detached_player_capsule(
                    ctx,
                    p_mut,
                    &snap,
                    &self.audio,
                    &mut self.images,
                    live_acc,
                ) {
                    let _ = self
                        .hub
                        .api
                        .storage()
                        .set_json("glass_layout_v1", &self.glass_layout);
                }
            }
        }

        let trim = main_hidden && !widgets_active && !detached_player_on;
        if trim && !self.tray_trimmed {
            self.images.cancel_stale_fetches();
            self.images.clear_ram_cache();
        }
        self.tray_trimmed = trim;
        // Idle GPU/CPU sleep when hidden in tray or minimized (zero wasted GPU redraws!)
        if main_hidden {
            self.schedule_next_frame(
                ctx,
                snap.state.is_active(),
                false,
                false,
                true,
                widgets_active || detached_player_on,
                false,
                false,
            );
            return;
        }

        // Track user input for smart idle FPS drop (even in Classic Glass!)
        let has_input = ctx.input(|i| {
            !i.events.is_empty()
                || i.pointer.is_moving()
                || i.pointer.any_down()
                || i.smooth_scroll_delta != Vec2::ZERO
        });
        if has_input {
            self.last_interaction_at = std::time::Instant::now();
        }

        self.images.set_profile(self.hub.prefs.performance_profile);
        let has_more_images = self.images.poll_decoded(ctx);
        trace_boot("backdrop");
        self.sync_dwm_backdrop();
        self.sync_fonts(ctx);

        let is_max = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
        handle_frameless_resize_borders(ctx, is_max);

        // Trigger smooth 280ms AppReveal AFTER the very first rendered frame (never before!).
        match self.splash_phase {
            SplashPhase::WaitingFirstFrame => {
                self.perf.mark_first_frame();
                self.anims
                    .trigger(AnimSlot::AppReveal, 0.0, 1.0, AnimKind::AppReveal);
                self.splash_reveal_veil = 1.0;
                self.splash_phase = SplashPhase::Revealing;
                ctx.request_repaint();
            }
            SplashPhase::Revealing => {
                crate::anim::request_paced_repaint(ctx);
                let v = self.anims.value(AnimSlot::AppReveal, 1.0);
                self.splash_reveal_veil = (1.0 - v).clamp(0.0, 1.0);
                if !self.anims.is_slot_active(AnimSlot::AppReveal) {
                    self.splash_reveal_veil = 0.0;
                    self.splash_phase = SplashPhase::Done;
                    self.perf.mark_interactive_ready();
                }
            }
            SplashPhase::Done => {
                self.perf.mark_first_frame();
                self.perf.mark_interactive_ready();
                self.splash_reveal_veil = 0.0;
            }
        }

        // Trigger smooth directional PageSwitch and CoverCrossfade transitions on changes.
        if self.hub.page != self.last_page_for_anim {
            self.images.cancel_stale_fetches();
            let order = |p: NavPage| match p {
                NavPage::Home => 0,
                NavPage::Feed => 1,
                NavPage::Reels => 2,
                NavPage::Friends => 3,
                NavPage::Library => 4,
                NavPage::Stats => 5,
                NavPage::Search => 6,
                NavPage::Settings => 7,
                _ => 8,
            };
            self.page_slide_dir = if order(self.hub.page) >= order(self.last_page_for_anim) {
                1.0
            } else {
                -1.0
            };
            let kind = if self.hub.page == NavPage::Settings {
                AnimKind::SettingsOpen
            } else {
                AnimKind::PageSwitch
            };
            self.anims.trigger(AnimSlot::PageSwitch, 0.0, 1.0, kind);
            self.last_page_for_anim = self.hub.page;
        }
        let cur_cover = snap.current_track.as_ref().and_then(|t| t.best_artwork_url());
        if cur_cover != self.last_cover_url {
            self.last_cover_url = cur_cover;
            self.anims
                .trigger(AnimSlot::CoverCrossfade, 0.0, 1.0, AnimKind::CoverSwap);
            // Automatically fetch track waveform so the clickable Drop Marker appears on every track!
            if let Some(ref cur_tr) = snap.current_track
                && !cur_tr.is_local()
            {
                let _ = self.hub.request_waveform(cur_tr);
            }
        }
        // Network hydration fallback for stub playing tracks (empty title/username from lazy endpoints).
        if let Some(ref cur_tr) = snap.current_track
            && !cur_tr.is_local()
            && (cur_tr.title.trim().is_empty() || cur_tr.user.username.trim().is_empty())
        {
            let tid = cur_tr.id;
            let hyd_id = Id::unique("rc_hydrated_tracks");
            let pend_id = Id::unique("rc_hydrating_ids");
            let known_local = self
                .hub
                .likes
                .iter()
                .chain(self.hub.history.iter())
                .chain(self.hub.reels_tracks.iter())
                .any(|t| t.id == tid && !t.title.trim().is_empty() && !t.user.username.trim().is_empty());
            let known_remote = ctx.data(|d| {
                d.get_temp::<std::collections::HashMap<u64, rc_core::Track>>(hyd_id)
                    .is_some_and(|m| m.contains_key(&tid))
            });
            let already_pending = ctx.data(|d| {
                d.get_temp::<std::collections::HashSet<u64>>(pend_id)
                    .is_some_and(|s| s.contains(&tid))
            });
            if !known_local && !known_remote && !already_pending {
                ctx.data_mut(|d| {
                    let s = d.get_temp_mut_or_default::<std::collections::HashSet<u64>>(pend_id);
                    s.insert(tid);
                });
                let api = self.hub.api.clone();
                let ctx_bg = ctx.clone();
                self.hub.rt.spawn(async move {
                    if let Ok(Some(full_tr)) = api.get_track_by_id(tid).await {
                        ctx_bg.data_mut(|d| {
                            let m = d.get_temp_mut_or_default::<std::collections::HashMap<u64, rc_core::Track>>(hyd_id);
                            if m.len() >= 128 {
                                m.clear();
                            }
                            m.insert(tid, full_tr);
                        });
                        ctx_bg.request_repaint();
                    }
                });
            }
        }
        self.anims.animate(
            AnimSlot::DspDrawer,
            if self.dsp_open { 1.0 } else { 0.0 },
            AnimKind::SidePanel,
        );
        self.anims.animate(
            AnimSlot::LyricsDrawer,
            if self.lyrics_open { 1.0 } else { 0.0 },
            AnimKind::SidePanel,
        );
        self.anims.animate(
            AnimSlot::StudioDrawer,
            if self.studio_drawer.open { 1.0 } else { 0.0 },
            AnimKind::SidePanel,
        );
        self.anims.animate(
            AnimSlot::MiniPlayer,
            if self.mini_mode { 1.0 } else { 0.0 },
            AnimKind::MiniPlayer,
        );

        // 0.5. Первый запуск: анимация «Добро пожаловать в Rustsound» + выбор Classic / Lite / Ultra-Lite + дизайн
        if !self.hub.prefs.onboarding_done {
            trace_boot("onboarding");
            if self.splash_reveal_veil > 0.0 {
                root_ui.set_opacity(1.0-self.splash_reveal_veil);
                ctx.request_repaint();
            }
            Panel::top("onboard_top_bar")
                .exact_size(38.0)
                .resizable(false)
                .show_separator_line(false)
                .frame(
                    Frame::new()
                        .fill(Color32::from_rgb(12, 12, 14))
                        .inner_margin(Margin::symmetric(12, 0)),
                )
                .show(root_ui, |ui| {
                    let dr = ui.interact(
                        ui.max_rect(),
                        Id::unique("onboard_drag"),
                        Sense::click_and_drag(),
                    );
                    let mut busy = false;
                    ui.horizontal_centered(|ui| {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            busy |= self.draw_window_controls(
                                ui,
                                ctx,
                                SC_TEXT_SECONDARY_DARK,
                                SC_SURFACE_DARK,
                                false,
                            );
                        });
                    });
                    if !busy && dr.drag_started_by(egui::PointerButton::Primary) {
                        crate::win_dwm::start_window_drag(self.hwnd, ctx);
                    }
                });

            let mut completed = OnboardingAction::None;
            CentralPanel::default()
                .frame(Frame::new().fill(Color32::from_rgb(12, 12, 14)))
                .show(root_ui, |ui| {
                    completed =
                        render_onboarding_screen(ui, ctx, &mut self.onboarding, &self.theme);
                });

            if let OnboardingAction::Completed {
                profile,
                mode,
                classic_variant,
                preset_idx,
            } = completed
            {
                self.hub.prefs.performance_profile = profile;
                self.hub.prefs.onboarding_done = true;
                self.hub.save_prefs();
                self.images.set_profile(profile);

                self.theme.mode = mode;
                self.theme.classic_variant = classic_variant;
                if mode == UiMode::CustomGlassStudio
                    && let Some(pr) = self.theme.saved_presets.get(preset_idx).cloned()
                {
                    self.theme.studio = pr;
                }
                apply_profile_to_theme(profile, &mut self.theme);
                self.save_theme();
                self.hub.push_toast(format!("Режим: {}", profile.title()));
            }
            trace_boot("complete");
            let onb_ms = if is_focused_early { 100 } else { 250 };
            ctx.request_repaint_after(std::time::Duration::from_millis(onb_ms));
            return;
        }

        let is_focused = ctx.input(|i| i.viewport().focused.unwrap_or(true));

        self.hub.tick_route_auto_refresh(gm_active || profile == PerformanceProfile::UltraLite);

        if let Some(ref err) = snap.error {
            let err_msg = if err.contains("Audio start failed") || err.contains("segment[") {
                loc("Could not start playback. Check the connection and retry.", "Не удалось загрузить аудио. Проверь подключение и повтори запуск.").to_owned()
            } else { format!("Audio: {err}") };
            self.hub.push_dedup_audio_toast(err_msg);
        }
        let preview_id = snap
            .current_track
            .as_ref()
            .filter(|track| track.is_snip())
            .map(|track| track.id);
        let previous_preview = ctx.data(|data| {
            data.get_temp::<Option<u64>>(egui::Id::unique("preview_track"))
                .flatten()
        });
        if preview_id != previous_preview {
            ctx.data_mut(|data| data.insert_temp(egui::Id::unique("preview_track"), preview_id));
            if preview_id.is_some() {
                self.hub.push_toast(loc(
                    "Only a preview is available",
                    "Доступен только отрывок трека",
                ));
            }
        }

        let preferred_bg = snap.current_track.as_ref().and_then(|track| track.best_artwork_url());
        if self.theme.mode == UiMode::CustomGlassStudio
            && !self.hub.prefs.performance_profile.is_lite()
        {
            self.images.sync_gpu_backdrop(ctx, preferred_bg.as_deref());
        }

        let raw_bass =
            (snap.spectrum[0] + snap.spectrum[1] + snap.spectrum[2] + snap.spectrum[3]) * 0.25;
        self.smooth_bass = exp_smooth(self.smooth_bass, raw_bass, 10.0, dt);

        let target_accent = if self.theme.mode == UiMode::CustomGlassStudio
            && self.theme.studio.dynamic_album_accent
        {
            snap.current_track
                .as_ref()
                .and_then(|t| t.best_artwork_url())
                .and_then(|u| self.images.accent_for_url(&u))
                .unwrap_or(self.theme.studio.accent_color)
        } else if self.theme.mode == UiMode::CustomGlassStudio {
            self.theme.studio.accent_color
        } else {
            [255, 255, 255, 255]
        };
        let anim_spd = 5.0 * self.theme.studio.animation_speed.clamp(0.3, 2.5);
        self.smooth_accent = smooth_color(self.smooth_accent, target_accent, anim_spd, dt);
        let live_accent = float_rgb_to_c32(self.smooth_accent);

        // Global cohesive Liquid Glass visuals for ALL egui popups, context menus, ComboBox, TextEdit, windows!
        let is_light_any = self.theme.classic_variant == ClassicVariant::Light
            && matches!(self.hub.auth, AuthPhase::Authenticated(_));
        let mut visuals = if is_light_any {
            egui::Visuals::light()
        } else {
            egui::Visuals::dark()
        };
        if self.theme.mode == UiMode::CustomGlassStudio
            && matches!(self.hub.auth, AuthPhase::Authenticated(_))
        {
            if is_light_any {
                let win_fill = Color32::from_rgba_unmultiplied(248, 250, 255, 240);
                let win_stroke = Stroke::new(1.0, Color32::from_rgba_unmultiplied(20, 28, 48, 26));
                visuals.window_fill = win_fill;
                visuals.window_stroke = win_stroke;
                visuals.window_corner_radius = CornerRadius::same(16);
                visuals.menu_corner_radius = CornerRadius::same(14);
                visuals.panel_fill = Color32::from_rgb(238, 242, 249);
                visuals.popup_shadow = egui::epaint::Shadow {
                    offset: [0, 10],
                    blur: 28,
                    spread: 0,
                    color: Color32::from_rgba_unmultiplied(15, 23, 42, 36),
                };
                visuals.widgets.noninteractive.bg_fill = Color32::from_rgba_unmultiplied(15, 23, 42, 10);
                visuals.widgets.noninteractive.bg_stroke = Stroke::new(0.8, Color32::from_rgba_unmultiplied(15, 23, 42, 22));
                visuals.widgets.noninteractive.corner_radius = CornerRadius::same(10);
                visuals.widgets.inactive.bg_fill = Color32::from_rgba_unmultiplied(15, 23, 42, 14);
                visuals.widgets.inactive.bg_stroke = Stroke::NONE;
                visuals.widgets.inactive.corner_radius = CornerRadius::same(10);
                visuals.widgets.hovered.bg_fill = Color32::from_rgba_unmultiplied(15, 23, 42, 26);
                visuals.widgets.hovered.bg_stroke = Stroke::new(0.8, Color32::from_rgba_unmultiplied(15, 23, 42, 30));
                visuals.widgets.hovered.corner_radius = CornerRadius::same(10);
                visuals.widgets.active.bg_fill = Color32::from_rgba_unmultiplied(15, 23, 42, 42);
                visuals.widgets.active.corner_radius = CornerRadius::same(10);
            } else {
                let win_fill = Color32::from_rgba_unmultiplied(20, 24, 34, 238);
                let win_stroke = Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 255, 255, 28));
                visuals.window_fill = win_fill;
                visuals.window_stroke = win_stroke;
                visuals.window_corner_radius = CornerRadius::same(16);
                visuals.menu_corner_radius = CornerRadius::same(14);
                visuals.panel_fill = Color32::from_rgb(10, 13, 20);
                visuals.popup_shadow = egui::epaint::Shadow {
                    offset: [0, 12],
                    blur: 32,
                    spread: 0,
                    color: Color32::from_rgba_unmultiplied(0, 0, 0, 128),
                };
                visuals.widgets.noninteractive.bg_fill = Color32::from_rgba_unmultiplied(255, 255, 255, 10);
                visuals.widgets.noninteractive.bg_stroke = Stroke::new(0.8, Color32::from_rgba_unmultiplied(255, 255, 255, 20));
                visuals.widgets.noninteractive.corner_radius = CornerRadius::same(10);
                visuals.widgets.inactive.bg_fill = Color32::from_rgba_unmultiplied(255, 255, 255, 14);
                visuals.widgets.inactive.bg_stroke = Stroke::NONE;
                visuals.widgets.inactive.corner_radius = CornerRadius::same(10);
                visuals.widgets.hovered.bg_fill = Color32::from_rgba_unmultiplied(255, 255, 255, 28);
                visuals.widgets.hovered.bg_stroke = Stroke::new(0.8, Color32::from_rgba_unmultiplied(255, 255, 255, 34));
                visuals.widgets.hovered.corner_radius = CornerRadius::same(10);
                visuals.widgets.active.bg_fill = Color32::from_rgba_unmultiplied(255, 255, 255, 44);
                visuals.widgets.active.corner_radius = CornerRadius::same(10);
            }
            visuals.extreme_bg_color = if is_light_any {
                Color32::from_rgba_unmultiplied(15, 23, 42, 12)
            } else {
                Color32::from_rgba_unmultiplied(255, 255, 255, 14)
            };
        }
        let neutral = if visuals.dark_mode {
            Color32::WHITE
        } else {
            Color32::from_rgb(18, 22, 32)
        };
        visuals.selection.bg_fill = c32_with_alpha(neutral, 40);
        visuals.selection.stroke = Stroke::new(1.0, c32_with_alpha(neutral, 130));
        visuals.hyperlink_color = if is_light_any {
            Color32::from_rgb(48, 92, 198)
        } else {
            Color32::from_rgb(130, 170, 255)
        };
        ctx.set_visuals(visuals);

        // 1. Обязательный экран входа 1-в-1 к сайту SoundCloud
        if !matches!(self.hub.auth, AuthPhase::Authenticated(_)) {
            Panel::top("auth_top_bar")
                .exact_size(38.0)
                .resizable(false)
                .show_separator_line(false)
                .frame(
                    Frame::new()
                        .fill(Color32::from_rgb(12, 12, 14))
                        .inner_margin(Margin::symmetric(12, 0)),
                )
                .show(root_ui, |ui| {
                    let dr = ui.interact(
                        ui.max_rect(),
                        Id::unique("auth_drag"),
                        Sense::click_and_drag(),
                    );
                    let mut busy = false;
                    ui.horizontal_centered(|ui| {
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            busy |= self.draw_window_controls(
                                ui,
                                ctx,
                                SC_TEXT_SECONDARY_DARK,
                                SC_SURFACE_DARK,
                                false,
                            );
                        });
                    });
                    if !busy && dr.drag_started_by(egui::PointerButton::Primary) {
                        crate::win_dwm::start_window_drag(self.hwnd, ctx);
                    }
                });

            CentralPanel::default()
                .frame(Frame::new().fill(Color32::from_rgb(12, 12, 14)))
                .show(root_ui, |ui| {
                    trace_boot("auth");
                    render_mandatory_auth_screen(ui, &mut self.hub);
                });
            self.draw_overlays(ctx, Color32::WHITE);
            let auth_busy = matches!(
                self.hub.auth,
                crate::state::AuthPhase::SigningIn | crate::state::AuthPhase::CheckingSaved
            );
            trace_boot("auth-done");
            let auth_delay_ms = if !matches!(self.splash_phase, SplashPhase::Done) { 16 } else if auth_busy { 32 } else { 350 };
            ctx.request_repaint_after(std::time::Duration::from_millis(auth_delay_ms));
            return;
        }

        // 2. Компактный Мини-Плеер поверх окон
        if self.mini_mode {
            let _ = self.sync_linked_player(ctx, &snap, live_accent, false);
            Panel::top("mini_hdr")
                .exact_size(32.0)
                .resizable(false)
                .show_separator_line(false)
                .frame(
                    Frame::new()
                        .fill(Color32::from_rgb(14, 15, 19))
                        .inner_margin(Margin::symmetric(10, 0)),
                )
                .show(root_ui, |ui| {
                    let dr = ui.interact(
                        ui.max_rect(),
                        Id::unique("mini_drag"),
                        Sense::click_and_drag(),
                    );
                    let mut busy = false;
                    ui.horizontal_centered(|ui| {
                        let (cr, _) = ui.allocate_exact_size(Vec2::new(24.0, 18.0), Sense::hover());
                        draw_brand_logo(ctx, ui.painter(), cr, Color32::WHITE);
                        ui.label(txt_semi("Nimbus Mini", 11.5, SC_TEXT_SECONDARY_DARK));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            busy |= self.draw_window_controls(
                                ui,
                                ctx,
                                SC_TEXT_SECONDARY_DARK,
                                SC_SURFACE_DARK,
                                false,
                            );
                            let pin_r = icon_btn(
                                ui,
                                "mini_expand",
                                Icon::Pin,
                                Vec2::splat(24.0),
                                13.0,
                                SC_SURFACE_DARK,
                                SC_HOVER_DARK,
                                Color32::WHITE,
                                Color32::WHITE,
                                5.0,
                            )
                            .on_hover_text("Вернуться в полное окно (Ctrl+M)");
                            busy |= pin_r.hovered() || pin_r.is_pointer_button_down_on();
                            if pin_r.clicked() {
                                self.toggle_mini_player(ctx);
                            }
                        });
                    });
                    if !busy && dr.drag_started_by(egui::PointerButton::Primary) {
                        crate::win_dwm::start_window_drag(self.hwnd, ctx);
                    }
                });
            self.draw_mini_player_body(root_ui, &snap, live_accent);
            self.draw_overlays(ctx, live_accent);
            let frame_ms = frame_start.elapsed().as_secs_f32() * 1000.0;
            self.perf.record_frame(frame_ms, "mini_player");
            self.schedule_next_frame(
                ctx,
                snap.state.is_active(),
                visualizer_visible,
                is_focused,
                false,
                widgets_active || detached_player_on,
                self.game_mode.is_battery_saver_active() || gm_active,
                false,
            );
            return;
        }

        // 2.5 Fullscreen Zen & Karaoke Lyrics Mode (F11)
        if self.zen_mode {
            // Keep the linked player window alive and hidden (zero destroy/recreate -> zero white border flash!)
            let _ = self.sync_linked_player(ctx, &snap, live_accent, false);
            crate::win_dwm::clear_floating_player_region(
                self.hwnd,
                &mut self.floating_player_region,
            );
            if let Some(ref trk) = snap.current_track {
                self.hub.ensure_lyrics_for_track(trk, false);
            }
            let whisper_state = crate::views::lyrics_view::WhisperPanelState {
                running: self.hub.lyrics_whisper_running,
                progress: self.hub.lyrics_whisper_progress.lock().clone(),
                error: self.hub.lyrics_whisper_error.clone(),
            };
            let mut zen_stay_open = true;
            let zen_t = self.anims.value(AnimSlot::ZenOverlay, 1.0);
            if zen_t < 0.999 {
                root_ui.set_opacity(zen_t.clamp(0.08, 1.0));
            }
            let mut zen_snap = snap.clone();
            if let Some(ref tr_raw) = zen_snap.current_track
                && (tr_raw.title.trim().is_empty() || tr_raw.user.username.trim().is_empty())
            {
                let found = self
                    .hub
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
                    });
                if let Some(full) = found {
                    zen_snap.current_track = Some(full);
                }
            }
            let lyr_act = render_zen_fullscreen(
                root_ui,
                ctx,
                &zen_snap,
                &self.audio,
                &mut self.images,
                self.hub.current_lyrics.as_ref(),
                self.hub.lyrics_loading,
                live_accent,
                gm_active,
                &mut zen_stay_open,
                &whisper_state,
                &mut self.lyrics_show_versions,
            );
            self.apply_lyrics_action(lyr_act, &snap);
            if !zen_stay_open {
                self.set_zen_mode(false, ctx);
            }
            self.draw_overlays(ctx, live_accent);
            let frame_ms = frame_start.elapsed().as_secs_f32() * 1000.0;
            self.perf.record_frame(frame_ms, "zen_fullscreen");
            self.schedule_next_frame(
                ctx,
                snap.state.is_active(),
                visualizer_visible,
                is_focused,
                false,
                widgets_active || detached_player_on,
                self.game_mode.is_battery_saver_active() || gm_active,
                false,
            );
            return;
        }

        self.sleep_timer_anchor = None;
        self.linked_player_visible = self.sync_linked_player(ctx, &snap, live_accent, true);
        // 3. Main interface: Mode 1 (SoundCloud Classic) vs Mode 2 (Custom Glass Studio)
        match self.theme.mode {
            UiMode::SoundCloudClassic => {
                self.live_wallpaper.stop();
                self.render_classic_mode(root_ui, ctx, &snap);
            }
            UiMode::CustomGlassStudio => {
                if self.glass_layout.background_mode != GlassBackgroundMode::Wallpaper {
                    self.live_wallpaper.stop();
                }
                self.render_custom_glass_mode(root_ui, ctx, &snap, live_accent);
            }
        }
        if let Some(err) = self.live_wallpaper.take_error() {
            self.hub.push_toast(err);
        }

        self.draw_overlays(ctx, live_accent);

        // What's New modal (shown once per version upgrade or from Settings)
        if crate::views::whats_new::render_whats_new_modal(ctx, &mut self.hub.show_whats_new) {
            let _ = self.hub.api.storage().set_json(
                "last_seen_version_v1",
                &crate::views::whats_new::APP_VERSION.to_string(),
            );
        }

        // Handle one-click Play triggered directly from the white Play button on playlist/mix cards!
        if let Some(pl) = ctx.data_mut(|d| {
            d.remove_temp::<rc_core::Playlist>(egui::Id::unique("rc_pending_play_playlist"))
        }) {
            if !pl.tracks.is_empty() {
                self.audio.play_queue(pl.tracks, 0);
                self.hub.push_toast(format!("{}: {}", loc("Playing", "Играет"), pl.title));
            } else {
                // Auto-fetch lazy playlist tracks in background & play immediately without leaving the page!
                let api = self.hub.api.clone();
                let audio = self.audio.clone();
                let inbox = self.hub.inbox.clone();
                let pid = pl.id;
                let p_urn = pl.urn.clone();
                let ptitle = pl.title.clone();
                self.hub.push_toast(format!("{}: {}", loc("Loading", "Загружаем"), ptitle));
                self.hub.rt.spawn(async move {
                    match api.get_playlist_full_ref(pid, p_urn.as_deref()).await {
                        Ok(full_pl) if !full_pl.tracks.is_empty() => {
                            audio.play_queue(full_pl.tracks, 0);
                            inbox.send(crate::state::AsyncMessage::Toast(format!(
                                "{}: {}",
                                loc("Playing", "Играет"),
                                ptitle
                            )));
                        }
                        _ => inbox.send(crate::state::AsyncMessage::Toast(
                            loc("Playlist is empty", "В плейлисте нет треков").to_string(),
                        )),
                    }
                });
            }
        }

        // Command Palette (Ctrl+K)
        if let Some(cmd) = render_command_palette(
            ctx,
            &mut self.cmd_palette,
            &mut self.hub,
            &mut self.images,
            &self.theme,
            live_accent,
        ) {
            match cmd {
                PaletteCommand::PlayPause => self.audio.toggle_play_pause(),
                PaletteCommand::NextTrack => self.audio.next_track(),
                PaletteCommand::PrevTrack => self.audio.prev_track(),
                PaletteCommand::SetProfile(prof) => {
                    self.hub.prefs.performance_profile = prof;
                    self.hub.save_prefs();
                    self.images.set_profile(prof);
                    apply_profile_to_theme(prof, &mut self.theme);
                    self.save_theme();
                    self.hub.push_toast(format!("Профиль: {}", prof.title()));
                }
                PaletteCommand::ApplyDspPreset(preset) => {
                    let mut cfg = self.audio.dsp_config();
                    let keep_xfade = cfg.crossfade_secs;
                    let keep_sil = cfg.skip_silence;
                    let keep_wasapi = cfg.wasapi_exclusive;
                    cfg = rc_audio::DspConfig::from_preset(preset);
                    cfg.crossfade_secs = keep_xfade;
                    cfg.skip_silence = keep_sil;
                    cfg.wasapi_exclusive = keep_wasapi;
                    let _ = self.hub.api.storage().set_json("dsp_config", &cfg);
                    self.audio.update_dsp(cfg);
                    self.hub.push_toast(format!("DSP: {}", preset.title()));
                }
                PaletteCommand::ToggleDetachCapsule => {
                    let p = self.glass_layout.panel_mut(PanelKind::Player);
                    p.visible = true;
                    p.detached = !p.detached;
                    p.dynamic_island = false;
                    let on = p.detached;
                    let _ = self
                        .hub
                        .api
                        .storage()
                        .set_json("glass_layout_v1", &self.glass_layout);
                    self.hub.push_toast(if on {
                        "Капсула откреплена"
                    } else {
                        "Капсула возвращена в окно"
                    });
                }
                PaletteCommand::ToggleDynamicIsland => {
                    let p = self.glass_layout.panel_mut(PanelKind::Player);
                    p.visible = true;
                    p.dynamic_island = !p.dynamic_island;
                    p.detached = p.dynamic_island;
                    let on = p.dynamic_island;
                    let _ = self
                        .hub
                        .api
                        .storage()
                        .set_json("glass_layout_v1", &self.glass_layout);
                    self.hub.push_toast(if on {
                        "Dynamic Island ВКЛ"
                    } else {
                        "Dynamic Island ВЫКЛ"
                    });
                }
                PaletteCommand::ToggleWidgetsGhost => {
                    let on = self.desktop_widgets.toggle_all_ghost();
                    let _ = self
                        .hub
                        .api
                        .storage()
                        .set_json("desktop_widgets_v1", &self.desktop_widgets);
                    self.hub.push_toast(if on {
                        "Призрак виджетов ВКЛ"
                    } else {
                        "Призрак виджетов ВЫКЛ"
                    });
                }
                PaletteCommand::ToggleMiniPlayer => self.toggle_mini_player(ctx),
                PaletteCommand::ToggleGameMode => {
                    self.game_mode.config.manual_enabled = !self.game_mode.config.manual_enabled;
                    let _ = self
                        .hub
                        .api
                        .storage()
                        .set_json("game_mode_cfg_v1", &self.game_mode.config);
                }
                PaletteCommand::ToggleDspDrawer => self.dsp_open = !self.dsp_open,
                PaletteCommand::ClearRamCache => {
                    self.images.clear_ram_cache();
                    self.hub.push_toast("Кэш RAM очищен");
                }
                PaletteCommand::SetLoopA => {
                    self.audio.set_loop_a(Some(snap.position_secs));
                    self.hub
                        .push_toast(format!("A-B Loop: A = {:.1}s", snap.position_secs));
                }
                PaletteCommand::SetLoopB => {
                    self.audio.set_loop_b(Some(snap.position_secs));
                    self.hub
                        .push_toast(format!("A-B Loop: B = {:.1}s", snap.position_secs));
                }
                PaletteCommand::ClearAbLoop => {
                    self.audio.clear_ab_loop();
                    self.hub.push_toast("A-B Loop сброшен");
                }
                PaletteCommand::Navigate(pg) => self.hub.navigate_to(pg),
                PaletteCommand::SwitchThemeClassic(var) => {
                    self.theme.mode = UiMode::SoundCloudClassic;
                    self.theme.classic_variant = var;
                    self.studio_drawer.open = false;
                    self.studio_drawer.layout_edit_overlay = false;
                    self.save_theme();
                }
                PaletteCommand::SwitchStudioPreset(idx) => {
                    if let Some(pr) = self.theme.saved_presets.get(idx).cloned() {
                        self.theme.mode = UiMode::CustomGlassStudio;
                        self.theme.studio = pr;
                        apply_profile_to_theme(self.hub.prefs.performance_profile, &mut self.theme);
                        self.save_theme();
                    }
                }
                PaletteCommand::PlayTrack(tr) => {
                    self.audio.play_queue(vec![tr], 0);
                }
                PaletteCommand::SearchSoundCloud(q) => {
                    self.hub.search_query = q;
                    self.hub.run_search();
                    self.hub.navigate_to(NavPage::Search);
                }
            }
        }

        // 4. Performance telemetry update & unified frame pacing scheduler.
        let img_metrics = self.images.metrics();
        let ram_mib = if self.last_ram_sample_at.elapsed().as_secs() >= 2 {
            self.last_ram_sample_at = std::time::Instant::now();
            crate::win_dwm::get_process_memory(None).map(|m| m.mib)
        } else {
            None
        };
        self.perf.update_subsystem_counters(
            self.hub.pending_inbox_depth(),
            img_metrics.in_flight,
            img_metrics.cached_textures,
            img_metrics.hits,
            img_metrics.evictions,
            (snap.buffered_fraction as f64 * snap.duration_secs).max(0.0),
            snap.pcm_underruns,
            snap.pcm_lock_misses,
            snap.pcm_missing_pages,
            ram_mib,
        );
        let phase_tag = match self.theme.mode {
            UiMode::SoundCloudClassic => "render_classic",
            UiMode::CustomGlassStudio => "render_glass",
        };
        let frame_ms = frame_start.elapsed().as_secs_f32() * 1000.0;
        self.perf.record_frame(frame_ms, phase_tag);

        let battery_saver = self.game_mode.is_battery_saver_active();
        self.schedule_next_frame(
            ctx,
            snap.state.is_active(),
            visualizer_visible,
            is_focused,
            false,
            widgets_active || detached_player_on,
            battery_saver || gm_active,
            has_more_inbox || has_more_images,
        );
    }
}
