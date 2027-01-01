use crate::images::GpuiImageStore;
use crate::island::{
    IslandCommand, IslandState, SharedIslandState, ensure_island_thread,
    set_island_cover_callback, set_island_main_hwnd, set_island_sync_callback, wake_island_thread,
};
use crate::season::{self, ActiveSeason, SEASON_MODE_STORAGE_KEY, SeasonMode, SeasonState};
use crate::smooth_scroll::SmoothScrollBank;
use crate::text_input::{ActiveTextField, TextEditBank, apply_key_with_state};
use crate::theme::{backdrop_appearance, palette_from_theme, rgba_u8};
use crate::views::{
    PillSpring, SharedPillLayouts, auth, bottom_gradient_scrim, overlays, pages, shell,
    top_gradient_scrim,
};
use chrono::Timelike;
use gpui::{Context, FocusHandle, KeyDownEvent, SharedString, Window, div, prelude::*, px};
use parking_lot::{Condvar, Mutex};
use rc_audio::{AudioEngine, PlaybackSnapshot};
use rc_core::{TrackLyrics, WaveFilter};
use rc_ui_core::anim::{AnimKind, AnimSlot, FramePacing, FrameScheduleInput, TransitionManager, compute_frame_pacing};
use rc_ui_core::hub::{AuthPhase, CoreHub};
use rc_ui_core::i18n::{LanguageSetting, is_russian, loc};
use rc_ui_core::perf::{PerfTelemetry, SupportReportContext};
use rc_ui_core::prefs::{CloseBehavior, GameMode, NavPage, NowPlayingSide};
use rc_ui_core::theme::{UiMode, UiThemeState};
use rc_ui_core::{TrayCommand, TrayMenuSnapshot, UiWakeSlot, wake_ui};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

#[derive(Default)]
struct IslandSyncCache {
    lyrics: Option<Arc<TrackLyrics>>,
    liked_ids: HashSet<u64>,
    show_lyrics: bool,
    hide_in_fullscreen: bool,
    enabled: bool,
    is_light: bool,
    accent_rgb: [u8; 3],
}

fn game_mode_to_u8(mode: GameMode) -> u8 {
    match mode {
        GameMode::Off => 0,
        GameMode::AutoFullscreen => 1,
        GameMode::AlwaysOn => 2,
    }
}

fn spawn_game_mode_monitor(
    mode_atomic: Arc<AtomicU8>,
    mode_wake: Arc<(Mutex<u8>, Condvar)>,
    active_atomic: Arc<AtomicBool>,
    audio: Arc<AudioEngine>,
    wake_slot: UiWakeSlot,
) {
    let _ = std::thread::Builder::new()
        .name("nimbus-gamemode".into())
        .spawn(move || {
            let mut last = active_atomic.load(Ordering::Acquire);
            loop {
                let mode = mode_atomic.load(Ordering::Acquire);
                let active = match mode {
                    2 => true,
                    1 => rc_ui_core::win_sys::is_fullscreen_game_active(),
                    _ => false,
                };
                if active != last {
                    last = active;
                    active_atomic.store(active, Ordering::Release);
                    audio.set_game_mode(active);
                    crate::views::settings::set_game_mode_active(active);
                    wake_ui(&wake_slot);
                }
                let mut g = mode_wake.0.lock();
                if *g == mode {
                    if mode == 1 {
                        // AutoFullscreen: poll every 1750 ms (wakes immediately if setting changes)
                        mode_wake.1.wait_for(&mut g, Duration::from_millis(1750));
                    } else {
                        // Off or AlwaysOn: park indefinitely (0 wakeups/s until setting changes)
                        mode_wake.1.wait(&mut g);
                    }
                }
            }
        });
}

#[cfg(target_os = "windows")]
const WM_HOTKEY_SYNC: u32 = 0x8000 + 1; // WM_APP + 1

#[cfg(target_os = "windows")]
fn spawn_global_like_hotkey_thread(
    enabled_atomic: Arc<AtomicBool>,
    thread_id_atomic: Arc<AtomicU32>,
    pending_count: Arc<AtomicU64>,
    wake_slot: UiWakeSlot,
) {
    use windows_sys::Win32::System::Threading::GetCurrentThreadId;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, RegisterHotKey, UnregisterHotKey,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetMessageW, MSG, PM_NOREMOVE, PeekMessageW, WM_HOTKEY,
    };
    const HOTKEY_ID: i32 = 0x4E49; // "NI"
    const VK_L: u32 = b'L' as u32;

    let _ = std::thread::Builder::new()
        .name("nimbus-hotkey-like".into())
        .spawn(move || {
            // Force message queue creation before publishing thread ID so PostThreadMessageW never fails.
            let mut init_msg: MSG = unsafe { std::mem::zeroed() };
            unsafe {
                PeekMessageW(&mut init_msg, std::ptr::null_mut(), 0, 0, PM_NOREMOVE);
                thread_id_atomic.store(GetCurrentThreadId(), Ordering::Release);
            }
            let mut registered = false;
            loop {
                let want = enabled_atomic.load(Ordering::Acquire);
                if want && !registered {
                    let ok = unsafe {
                        RegisterHotKey(
                            std::ptr::null_mut(),
                            HOTKEY_ID,
                            MOD_CONTROL | MOD_ALT | MOD_NOREPEAT,
                            VK_L,
                        )
                    };
                    if ok != 0 {
                        registered = true;
                    }
                } else if !want && registered {
                    unsafe {
                        UnregisterHotKey(std::ptr::null_mut(), HOTKEY_ID);
                    }
                    registered = false;
                }

                // Kernel-blocked GetMessageW: 0% idle CPU, wakes instantly on WM_HOTKEY or WM_HOTKEY_SYNC.
                let mut msg: MSG = unsafe { std::mem::zeroed() };
                let ret = unsafe { GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) };
                if ret <= 0 {
                    break;
                }
                if msg.message == WM_HOTKEY && msg.wParam == HOTKEY_ID as usize {
                    pending_count.fetch_add(1, Ordering::AcqRel);
                    wake_ui(&wake_slot);
                    wake_island_thread();
                } else if msg.message == WM_HOTKEY_SYNC {
                    // Loop back to sync RegisterHotKey / UnregisterHotKey.
                }
            }
            if registered {
                unsafe {
                    UnregisterHotKey(std::ptr::null_mut(), HOTKEY_ID);
                }
            }
        });
}

#[cfg(not(target_os = "windows"))]
fn spawn_global_like_hotkey_thread(
    _enabled_atomic: Arc<AtomicBool>,
    _thread_id_atomic: Arc<AtomicU32>,
    _pending_count: Arc<AtomicU64>,
    _wake_slot: UiWakeSlot,
) {
}

#[derive(Clone, Debug, Default)]
pub struct CachedStatsTrack {
    pub track_id: u64,
    pub title: String,
    pub artist: String,
    pub artwork_url: Option<String>,
    pub plays: u64,
    pub secs: u64,
}

#[derive(Clone, Debug, Default)]
pub struct CachedStatsArtist {
    pub artist: String,
    pub artwork_url: Option<String>,
    pub top_track_id: u64,
    pub plays: u64,
    pub secs: u64,
}

static SC_STATS_NEEDS_RELOAD: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

#[derive(Clone, Debug, Default)]
pub struct CachedStatsSummary {
    pub total_plays: u64,
    pub unique_tracks: usize,
    pub unique_artists: usize,
    pub total_hours: f64,
    pub total_minutes: u64,
    pub active_days: u32,
    pub streak_days: u32,
    pub peak_hour: u32,
    pub peak_weekday: usize,
    pub peak_month: usize,
    pub peak_day: Option<(i64, u64, u64)>,
    pub longest_session_tracks: u32,
    pub avg_listen_secs: u64,
    pub top_artist_track_count: usize,
    pub likes_count: usize,
    pub total_replays: u64,
    pub hour_counts: [u64; 24],
    pub weekday_counts: [u64; 7],
    pub month_counts: [u64; 12],
    pub night_ratio: f32,
    pub top_artist_share: f32,
    pub variety_ratio: f32,
    pub first_track: Option<(u64, String, String, Option<String>, i64)>,
    pub peak_hour_track: Option<CachedStatsTrack>,
    pub peak_month_top_track: Option<CachedStatsTrack>,
    pub user_display_name: String,
    pub top_artists_rich: Vec<CachedStatsArtist>,
    pub top_tracks_rich: Vec<CachedStatsTrack>,
    // Real taste, era, and listening age derived from SoundCloud track metadata weighted by plays
    pub top_genre: String,
    pub top_genres: Vec<(String, u64)>,
    pub genre_total: u64,
    /// `[2020s, 2010s, 2000s, 1990s_and_older]` play counts
    pub era_buckets: [u64; 4],
    pub era_total: u64,
    pub peak_release_year: i32,
    pub listening_age: u32,
    pub listening_age_label: String,
    pub listening_age_note: String,
}

pub enum ThemeAsyncResult {
    Published {
        code: String,
        asset_id: Option<String>,
    },
    Imported {
        code: String,
        config: Box<rc_ui_core::theme::CustomStudioConfig>,
    },
    Error(String),
}

#[allow(clippy::large_enum_variant)]
#[derive(Clone)]
pub enum ContextMenuKind {
    Track(rc_core::Track),
    Playlist(rc_core::Playlist),
    JamMember {
        member: rc_core::JamMember,
        room_code: String,
    },
}

#[derive(Clone)]
pub struct AppContextMenu {
    pub kind: ContextMenuKind,
    pub pos: [f32; 2],
}

pub struct NimbusGpuiApp {
    pub hub: CoreHub,
    pub audio: Arc<AudioEngine>,
    pub images: GpuiImageStore,
    pub theme: UiThemeState,
    pub language: LanguageSetting,
    pub perf: PerfTelemetry,
    pub anims: TransitionManager,
    pub focus_handle: FocusHandle,
    pub active_field: ActiveTextField,
    pub text_edits: TextEditBank,
    pub safe_mode: bool,
    pub warp_mode: bool,
    pub gpu_info: SharedString,
    pub karaoke_mode: bool,
    pub karaoke_anim: f32,
    pub queue_open: bool,
    pub queue_anim: f32,
    pub fx_popover_open: bool,
    pub fx_drag_slider: Option<u8>,
    pub wave_tune_open: bool,
    pub wave_block_tag_input: String,
    pub snippet_modal: Option<crate::views::overlays::SnippetModalRequest>,
    pub np_tab: u8,
    pub queue_drag_from: Option<usize>,
    pub queue_drag_over: Option<usize>,
    pub lyrics_manual_query: String,
    pub lyrics_manual_track_id: u64,
    pub hovered_comment: Option<(u64, u64)>,
    pub command_palette_open: bool,
    pub command_palette_query: String,
    pub eq_view_mode: u8,
    pub eq_selected_band: usize,
    pub eq_drag_band: Option<usize>,
    pub crossfade_dragging: bool,
    pub settings_focus_eq: bool,
    pub stage_insets: [f32; 2],
    pub import_review_filter: u8,
    pub discord_enabled: bool,
    pub wave_filter: WaveFilter,
    pub profile_tab: u8,
    pub friends_tab: u8,
    pub search_tab: u8,
    pub search_full_only: bool,
    pub stats_period: u8,
    pub stats_data: Arc<Mutex<Option<CachedStatsSummary>>>,
    pub stats_loading: Arc<std::sync::atomic::AtomicBool>,
    pub stats_loaded_period: Option<u8>,
    pub feed_only_reposts: bool,
    pub lib_cards_view: bool,
    pub settings_show_advanced: bool,
    pub settings_show_diag_details: bool,
    pub auth_show_token_panel: bool,
    pub jam_popover_open: bool,
    pub jam_copied_at: Option<Instant>,
    last_presence_sent: Option<(u64, bool, u64, Option<String>)>,
    last_presence_at: Instant,
    last_jam_host_sync: Option<(u64, bool, u64)>,
    last_jam_host_sync_at: Instant,
    applying_remote_state: bool,
    last_discord_jam: Option<(String, usize)>,
    last_discord_activity: Option<String>,
    jam_guest_loading_track_id: Option<u64>,
    jam_guest_awaiting_ready_seek: Option<u64>,
    jam_guest_failed_track_id: Option<u64>,
    jam_guest_retry_count: u8,
    jam_guest_retry_at: Option<Instant>,
    jam_last_drift_check: Instant,
    jam_last_guest_toast_at: Option<Instant>,
    jam_last_host_local_track_id: Option<u64>,
    jam_host_expected_track: Option<(u64, Instant)>,
    jam_last_host_applied_epoch: u64,
    pub lyrics_anim_track_id: u64,
    pub lyrics_display_pos: f32,
    pub lyrics_vel: f32,
    pub animated_spectrum: [f32; 48],
    pub mouse_pos: [f32; 2],
    pub viewport_size: [f32; 2],
    pub animated_accent: [f32; 3],
    pub animated_accent_2: [f32; 3],
    pub animated_accent_3: [f32; 3],
    last_stable_accent: Option<[u8; 3]>,
    last_stable_cover_class: Option<rc_ui_core::theme::CoverColorClass>,
    last_stable_cover_palette: Option<rc_ui_core::theme::CoverPalette>,
    last_stable_cover_grid: Option<rc_ui_core::theme::CoverGrid>,
    cover_palette_snapped: bool,
    pub hovered_cover_accent: Option<[u8; 3]>,
    pub animated_mood_rgb: [f32; 3],
    pub hovered_mood_alpha: f32,
    pub animated_is_playing: f32,
    pub animated_bass: f32,
    pub animated_mid: f32,
    pub animated_cover_alpha: f32,
    pub animated_startup_alpha: f32,
    pub lava_time_s: f64,
    pub lava_conv_phase: f64,
    pub lava_mid_phase: f64,
    pub lava_high_phase: f64,
    pub lava_energy: f32,
    pub lava_sub: f32,
    pub lava_bass: f32,
    pub cover_bass: f32,
    pub lava_mid: f32,
    pub lava_high: f32,
    pub lava_rms: f32,
    pub lava_buoyancy: f32,
    pub lava_play_mix: f32,
    pub lava_wave_mix: f32,
    pub lava_anim_active: bool,
    lava_was_active: bool,
    pub like_pulse_at: Option<Instant>,
    pub pill_springs: HashMap<&'static str, PillSpring>,
    pub pill_layouts: SharedPillLayouts,
    pub smooth_scroll: SmoothScrollBank,
    pub last_page: NavPage,
    pub scrub_dragging: bool,
    pub vol_dragging: bool,
    pub context_menu: Option<AppContextMenu>,
    pub context_menu_closing: Option<AppContextMenu>,
    pub context_menu_anim: f32,
    context_menu_raw: f32,
    pub karaoke_comment_active: Option<rc_core::TrackComment>,
    pub karaoke_comment_alpha: f32,
    pub karaoke_comment_y: f32,
    pub track_switch_anim: f32,
    track_switch_raw: f32,
    pub cover_prev_image: Option<Arc<gpui::Image>>,
    pub cover_cur_url: String,
    pub cover_cur_image: Option<Arc<gpui::Image>>,
    pub cover_fade_t: f32,
    cover_prev_blurred: Option<Arc<gpui::RenderImage>>,
    cover_cur_blurred: Option<Arc<gpui::RenderImage>>,
    cover_blurred_url: String,
    cover_blurred_fade_t: f32,
    cover_blurred_gen: u64,
    cover_blurred_tx: std::sync::mpsc::Sender<(u64, String, Option<Arc<gpui::RenderImage>>)>,
    cover_blurred_rx: std::sync::mpsc::Receiver<(u64, String, Option<Arc<gpui::RenderImage>>)>,
    cover_blurred_dropped: Vec<Arc<gpui::RenderImage>>,
    pub np_meta_prev: Option<(String, String)>,
    pub np_meta_cur_key: (u64, String, String),
    pub np_meta_fade_t: f32,
    pub visual_track_override: Option<rc_core::Track>,
    pub island_enabled: bool,
    pub island_state: SharedIslandState,
    island_sync_cache: Arc<Mutex<IslandSyncCache>>,
    island_spawned: bool,
    island_cover_attempted: (u64, String),
    pub game_mode_active: bool,
    game_mode_setting_atomic: Arc<AtomicU8>,
    game_mode_wake: Arc<(Mutex<u8>, Condvar)>,
    game_mode_active_atomic: Arc<AtomicBool>,
    hotkey_like_enabled_atomic: Arc<AtomicBool>,
    hotkey_like_thread_id: Arc<AtomicU32>,
    hotkey_like_pending: Arc<AtomicU64>,
    last_mouse_notify: Instant,
    last_toast_seq: u64,
    last_island_update_ver: Option<String>,
    last_auto_track_id: u64,
    last_prefetched_next_id: u64,
    start_instant: Instant,
    pub cached_output_devices: Vec<String>,
    tray_rx: Option<Receiver<TrayCommand>>,
    tray_snapshot: Arc<Mutex<TrayMenuSnapshot>>,
    last_ipc_check: Instant,
    last_tray_sync: Instant,
    startup_confirmed: bool,
    pub last_window_size_save: Instant,
    last_saved_size: [f32; 2],
    pub season_mode: SeasonMode,
    pub season_state: SeasonState,
    pub windowed_size: [f32; 2],
    pub windowed_physical_rect: Option<[i32; 4]>,
    pub is_maximized_cached: bool,
    pub is_fullscreen_cached: bool,
    pending_fullscreen_restore: bool,
    resize_sync_skips: u8,
    resize_sync_pending: bool,
    pub was_minimized: bool,
    pub was_active: bool,
    pending_resume_dt_reset: bool,
    pub ambient_anim_time_s: f32,
    pub frame_dt_s: f32,
    ambient_was_playing: bool,
    pub reels_queue_active: bool,
    pub reels_last_synced_track_id: u64,
    pub reels_pending_drop_seek: Option<(u64, f64)>,
    pub reels_switch_anim: f32,
    reels_switch_raw: f32,
    pub lyrics_scroll_offset: f32,
    pub lyrics_scroll_target: f32,
    pub lyrics_user_scrolled_at: Option<Instant>,
    pub wallpaper_player: crate::wallpaper::WallpaperPlayer,
    pub theme_key_input: String,
    pub theme_last_exported_key: Option<String>,
    pub theme_busy: Arc<std::sync::atomic::AtomicBool>,
    theme_async_tx: std::sync::mpsc::Sender<ThemeAsyncResult>,
    theme_async_rx: std::sync::mpsc::Receiver<ThemeAsyncResult>,
    pub last_artist_id: Option<u64>,
    last_frame_instant: Instant,
    next_frame_due: Option<Instant>,
    cached_monitor_hz: u32,
    last_monitor_hz_check: Instant,
    ticker_scheduled: bool,
    ticker_gen: u64,
}

impl NimbusGpuiApp {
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
        let (cover_blurred_tx, cover_blurred_rx) = std::sync::mpsc::channel();
        let (theme_async_tx, theme_async_rx) = std::sync::mpsc::channel();
        let cached_output_devices = audio.list_output_devices();
        let st = hub.api.storage();
        let wave_filter: WaveFilter = st.get_json("wave_filter_v1").unwrap_or_default();
        let lib_cards_view: bool = st.get_json("lib_cards_view_v1").unwrap_or(true);
        let island_enabled: bool = st.get_json("dynamic_island_enabled_v1").unwrap_or(false);
        let season_mode = st
            .get_json::<String>(SEASON_MODE_STORAGE_KEY)
            .map(|s| SeasonMode::from_storage_tag(&s))
            .unwrap_or_default();
        let mut theme = theme;
        let mut theme_dirty = false;
        let prev_name = theme.studio.preset_name.clone();
        theme.studio.sanitize();
        if theme.studio.preset_name != prev_name {
            theme_dirty = true;
        }
        for p in &mut theme.saved_presets {
            let before = (p.preset_name.clone(), p.is_light_base);
            p.sanitize();
            if p.preset_name != before.0 || p.is_light_base != before.1 {
                theme_dirty = true;
            }
        }
        // Keep `classic_variant` and `studio.is_light_base` coherent on startup.
        if theme.studio.use_custom_colors {
            let desired = if theme.studio.is_light_base {
                rc_ui_core::theme::ClassicVariant::Light
            } else {
                rc_ui_core::theme::ClassicVariant::Dark
            };
            if theme.classic_variant != desired {
                theme.classic_variant = desired;
                theme_dirty = true;
            }
        } else if theme.studio.is_light_base != (theme.classic_variant == rc_ui_core::theme::ClassicVariant::Light) {
            theme.studio.is_light_base = theme.classic_variant == rc_ui_core::theme::ClassicVariant::Light;
            theme_dirty = true;
        }
        if !st.get_json::<bool>("ui_new_glass_v4").unwrap_or(false) {
            theme.mode = UiMode::CustomGlassStudio;
            let _ = st.set_json("ui_new_glass_v4", &true);
            theme_dirty = true;
        }
        if theme_dirty {
            let _ = st.set_json("ui_theme_state_v2", &theme);
        }
        audio.set_wave_filter(wave_filter);
        audio.set_smart_mix(hub.prefs.smart_mix);
        let mut anims = TransitionManager::new(hub.prefs.animations_enabled);
        anims.trigger(AnimSlot::AppReveal, 0.0, 1.0, AnimKind::AppReveal);
        anims.trigger(AnimSlot::ZenOverlay, 0.0, 0.0, AnimKind::ZenExit);
        let mut hub = hub;
        let island_state = Arc::new(Mutex::new(IslandState::default()));
        let island_sync_cache = Arc::new(Mutex::new(IslandSyncCache {
            lyrics: None,
            liked_ids: hub.liked_ids.clone(),
            show_lyrics: hub.prefs.island_show_lyrics,
            hide_in_fullscreen: hub.prefs.hide_island_in_fullscreen,
            enabled: island_enabled,
            is_light: false,
            accent_rgb: [110, 138, 224],
        }));

        // Wire decoupled Dynamic Island wake + background sync + background cover fetch
        hub.set_island_wake(Arc::new(|| {
            wake_island_thread();
        }));
        {
            let cache_for_sync = Arc::clone(&island_sync_cache);
            set_island_sync_callback(Arc::new(move |tid, pos_secs, is_playing, state| {
                let (lyric_line, is_liked, show_lyrics, hide_fs, enabled, is_light, acc) = {
                    let c = cache_for_sync.lock();
                    let line = if c.show_lyrics && is_playing && tid != 0 {
                        c.lyrics
                            .as_deref()
                            .filter(|l| l.track_id == tid && !l.instrumental)
                            .and_then(|l| {
                                let est_dur = l
                                    .synced
                                    .last()
                                    .map(|x| x.time_secs + 12.0)
                                    .unwrap_or(pos_secs + 12.0)
                                    .max(pos_secs + 1.0);
                                match l.playback_cursor(pos_secs, est_dur) {
                                    Some(rc_core::LyricCursor::ActiveLine { idx, .. }) => l
                                        .synced
                                        .get(idx)
                                        .map(|ln| ln.text.trim().to_string())
                                        .filter(|s| !s.is_empty()),
                                    _ => None,
                                }
                            })
                            .unwrap_or_default()
                    } else {
                        String::new()
                    };
                    (
                        line,
                        tid != 0 && c.liked_ids.contains(&tid),
                        c.show_lyrics,
                        c.hide_in_fullscreen,
                        c.enabled,
                        c.is_light,
                        c.accent_rgb,
                    )
                };
                let mut st = state.lock();
                if st.track_id == tid {
                    st.is_liked = is_liked;
                    st.show_lyrics = show_lyrics;
                    st.hide_in_fullscreen = hide_fs;
                    st.enabled = enabled;
                    st.is_light = is_light;
                    st.accent_rgb = acc;
                    if st.lyric_line != lyric_line {
                        st.lyric_line = lyric_line;
                    }
                }
            }));
        }
        {
            let rt_bg = hub.rt.clone();
            let net_bg = hub.api.net().clone();
            let in_flight: Arc<Mutex<(u64, String)>> = Arc::new(Mutex::new((0, String::new())));
            set_island_cover_callback(Arc::new(move |tid, art_url, island_st| {
                if tid == 0 || art_url.trim().is_empty() {
                    return;
                }
                {
                    let mut inf = in_flight.lock();
                    if inf.0 == tid && inf.1 == art_url {
                        return;
                    }
                    *inf = (tid, art_url.clone());
                }
                let net_c = net_bg.clone();
                let inf_c = Arc::clone(&in_flight);
                rt_bg.spawn(async move {
                    let fetched = match net_c.get_bytes(&art_url, &[]).await {
                        Ok(resp) if resp.status.as_u16() < 400 && resp.body.len() > 64 => {
                            Some(resp.body.to_vec())
                        }
                        _ => None,
                    };
                    if let Some(bytes) = fetched
                        && let Ok(Some((w, h, raw))) = tokio::task::spawn_blocking(move || {
                            image::load_from_memory(&bytes).ok().map(|dec| {
                                let rgba = dec
                                    .resize_exact(64, 64, image::imageops::FilterType::Triangle)
                                    .to_rgba8();
                                (rgba.width(), rgba.height(), rgba.into_raw())
                            })
                        })
                        .await
                    {
                        let mut st = island_st.lock();
                        if st.track_id == tid {
                            st.cover_rgba = Some((w, h, Arc::new(raw)));
                        }
                        drop(st);
                        wake_island_thread();
                    }
                    let mut inf = inf_c.lock();
                    if inf.0 == tid && inf.1 == art_url {
                        *inf = (0, String::new());
                    }
                });
            }));
        }

        // Background Game Mode auto-detector & Global Like Hotkey (Ctrl+Alt+L)
        let initial_gm_u8 = game_mode_to_u8(hub.prefs.game_mode);
        let game_mode_setting_atomic = Arc::new(AtomicU8::new(initial_gm_u8));
        let game_mode_wake = Arc::new((Mutex::new(initial_gm_u8), Condvar::new()));
        let initial_gm_active = match hub.prefs.game_mode {
            GameMode::AlwaysOn => true,
            GameMode::AutoFullscreen => rc_ui_core::win_sys::is_fullscreen_game_active(),
            GameMode::Off => false,
        };
        let game_mode_active_atomic = Arc::new(AtomicBool::new(initial_gm_active));
        audio.set_game_mode(initial_gm_active);
        crate::views::settings::set_game_mode_active(initial_gm_active);
        let wake_for_threads = hub.island_wake_slot();
        let main_wake_slot = wake_for_threads.clone();
        spawn_game_mode_monitor(
            Arc::clone(&game_mode_setting_atomic),
            Arc::clone(&game_mode_wake),
            Arc::clone(&game_mode_active_atomic),
            Arc::clone(&audio),
            main_wake_slot.clone(),
        );
        let hotkey_like_enabled_atomic = Arc::new(AtomicBool::new(hub.prefs.hotkey_like_enabled));
        let hotkey_like_thread_id = Arc::new(AtomicU32::new(0));
        let hotkey_like_pending = Arc::new(AtomicU64::new(0));
        spawn_global_like_hotkey_thread(
            Arc::clone(&hotkey_like_enabled_atomic),
            Arc::clone(&hotkey_like_thread_id),
            Arc::clone(&hotkey_like_pending),
            main_wake_slot,
        );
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
            text_edits: TextEditBank::new(),
            safe_mode,
            warp_mode,
            gpu_info: gpu_info.into(),
            karaoke_mode: false,
            karaoke_anim: 0.0,
            queue_open: false,
            queue_anim: 0.0,
            fx_popover_open: false,
            fx_drag_slider: None,
            wave_tune_open: false,
            wave_block_tag_input: String::new(),
            snippet_modal: None,
            np_tab: 0,
            queue_drag_from: None,
            queue_drag_over: None,
            lyrics_manual_query: String::new(),
            lyrics_manual_track_id: 0,
            hovered_comment: None,
            command_palette_open: false,
            command_palette_query: String::new(),
            eq_view_mode: 0,
            eq_selected_band: 0,
            eq_drag_band: None,
            crossfade_dragging: false,
            settings_focus_eq: false,
            stage_insets: [0.0, 0.0],
            import_review_filter: 0,
            discord_enabled,
            wave_filter,
            profile_tab: 0,
            friends_tab: 0,
            search_tab: 0,
            search_full_only: false,
            stats_period: 0,
            stats_data: Arc::new(Mutex::new(None)),
            stats_loading: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            stats_loaded_period: None,
            feed_only_reposts: false,
            lib_cards_view,
            settings_show_advanced: false,
            settings_show_diag_details: false,
            auth_show_token_panel: false,
            jam_popover_open: false,
            jam_copied_at: None,
            last_presence_sent: None,
            last_presence_at: Instant::now() - Duration::from_secs(60),
            last_jam_host_sync: None,
            last_jam_host_sync_at: Instant::now() - Duration::from_secs(60),
            applying_remote_state: false,
            last_discord_jam: None,
            last_discord_activity: None,
            jam_guest_loading_track_id: None,
            jam_guest_awaiting_ready_seek: None,
            jam_guest_failed_track_id: None,
            jam_guest_retry_count: 0,
            jam_guest_retry_at: None,
            jam_last_drift_check: Instant::now() - Duration::from_secs(10),
            jam_last_guest_toast_at: None,
            jam_last_host_local_track_id: None,
            jam_host_expected_track: None,
            jam_last_host_applied_epoch: 0,
            lyrics_anim_track_id: 0,
            lyrics_display_pos: 0.0,
            lyrics_vel: 0.0,
            animated_spectrum: [0.0; 48],
            mouse_pos: [680.0, 260.0],
            viewport_size: [1320.0, 820.0],
            animated_accent: [112.0, 112.0, 112.0],
            animated_accent_2: [112.0, 112.0, 112.0],
            animated_accent_3: [112.0, 112.0, 112.0],
            last_stable_accent: None,
            last_stable_cover_class: None,
            last_stable_cover_palette: None,
            last_stable_cover_grid: None,
            cover_palette_snapped: false,
            hovered_cover_accent: None,
            animated_mood_rgb: [112.0, 112.0, 112.0],
            hovered_mood_alpha: 0.0,
            animated_is_playing: 0.0,
            animated_bass: 0.0,
            animated_mid: 0.0,
            animated_cover_alpha: 0.0,
            animated_startup_alpha: 0.0,
            lava_time_s: 0.0,
            lava_conv_phase: 0.0,
            lava_mid_phase: 0.0,
            lava_high_phase: 0.0,
            lava_energy: 0.0,
            lava_sub: 0.0,
            lava_bass: 0.0,
            cover_bass: 0.0,
            lava_mid: 0.0,
            lava_high: 0.0,
            lava_rms: 0.0,
            lava_buoyancy: 0.0,
            lava_play_mix: 0.0,
            lava_wave_mix: 0.0,
            lava_anim_active: false,
            lava_was_active: false,
            like_pulse_at: None,
            pill_springs: HashMap::new(),
            pill_layouts: Default::default(),
            smooth_scroll: SmoothScrollBank::default(),
            last_page: NavPage::Home,
            scrub_dragging: false,
            vol_dragging: false,
            context_menu: None,
            context_menu_closing: None,
            context_menu_anim: 0.0,
            context_menu_raw: 0.0,
            karaoke_comment_active: None,
            karaoke_comment_alpha: 0.0,
            karaoke_comment_y: 0.0,
            track_switch_anim: 1.0,
            track_switch_raw: 1.0,
            cover_prev_image: None,
            cover_cur_url: String::new(),
            cover_cur_image: None,
            cover_fade_t: 1.0,
            cover_prev_blurred: None,
            cover_cur_blurred: None,
            cover_blurred_url: String::new(),
            cover_blurred_fade_t: 1.0,
            cover_blurred_gen: 0,
            cover_blurred_tx,
            cover_blurred_rx,
            cover_blurred_dropped: Vec::new(),
            np_meta_prev: None,
            np_meta_cur_key: (0, String::new(), String::new()),
            np_meta_fade_t: 1.0,
            visual_track_override: None,
            island_enabled,
            island_state,
            island_sync_cache,
            island_spawned: false,
            island_cover_attempted: (0, String::new()),
            game_mode_active: initial_gm_active,
            game_mode_setting_atomic,
            game_mode_wake,
            game_mode_active_atomic,
            hotkey_like_enabled_atomic,
            hotkey_like_thread_id,
            hotkey_like_pending,
            last_mouse_notify: Instant::now() - Duration::from_secs(1),
            last_toast_seq: 0,
            last_island_update_ver: None,
            last_auto_track_id: 0,
            last_prefetched_next_id: 0,
            start_instant: Instant::now(),
            cached_output_devices,
            tray_rx,
            tray_snapshot,
            last_ipc_check: Instant::now(),
            last_tray_sync: Instant::now(),
            startup_confirmed: false,
            last_window_size_save: Instant::now(),
            last_saved_size: [0.0, 0.0],
            season_mode,
            season_state: SeasonState::new(),
            windowed_size: [1200.0, 780.0],
            windowed_physical_rect: None,
            is_maximized_cached: false,
            is_fullscreen_cached: false,
            pending_fullscreen_restore: false,
            resize_sync_skips: 0,
            resize_sync_pending: false,
            was_minimized: false,
            was_active: true,
            pending_resume_dt_reset: false,
            ambient_anim_time_s: 0.0,
            frame_dt_s: 0.0,
            ambient_was_playing: false,
            reels_queue_active: false,
            reels_last_synced_track_id: 0,
            reels_pending_drop_seek: None,
            reels_switch_anim: 1.0,
            reels_switch_raw: 1.0,
            lyrics_scroll_offset: 0.0,
            lyrics_scroll_target: 0.0,
            lyrics_user_scrolled_at: None,
            wallpaper_player: crate::wallpaper::WallpaperPlayer::new(),
            theme_key_input: String::new(),
            theme_last_exported_key: None,
            theme_busy: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            theme_async_tx,
            theme_async_rx,
            last_artist_id: None,
            last_frame_instant: Instant::now(),
            next_frame_due: None,
            cached_monitor_hz: rc_ui_core::win_sys::monitor_refresh_hz(0),
            last_monitor_hz_check: Instant::now() - Duration::from_secs(10),
            ticker_scheduled: false,
            ticker_gen: 0,
        }
    }

    pub fn anim_elapsed_secs(&self) -> f32 {
        self.start_instant.elapsed().as_secs_f32()
    }

    pub fn notify_host_controls_only(&mut self) {
        let should_toast = self
            .jam_last_guest_toast_at
            .is_none_or(|at| at.elapsed() > Duration::from_millis(1_800));
        if should_toast {
            self.jam_last_guest_toast_at = Some(Instant::now());
            self.hub.push_toast_with_kind(
                rc_ui_core::hub::ToastKind::Info,
                loc(
                    "Playback is controlled by the host",
                    "Воспроизведением управляет хост",
                ),
            );
        }
    }

    pub fn notify_guest_wave_blocked(&mut self) {
        let should_toast = self
            .jam_last_guest_toast_at
            .is_none_or(|at| at.elapsed() > Duration::from_millis(1_800));
        if should_toast {
            self.jam_last_guest_toast_at = Some(Instant::now());
            self.hub.push_toast_with_kind(
                rc_ui_core::hub::ToastKind::Info,
                loc(
                    "Playback is controlled by the host - leave Jam to play My Wave",
                    "Воспроизведением управляет хост - выйдите из Jam, чтобы включить Мою волну",
                ),
            );
        }
    }

    pub fn player_start_personal_wave(&mut self, seed: Option<u64>) {
        if self.hub.jam_is_guest() {
            self.notify_guest_wave_blocked();
            return;
        }
        self.reels_queue_active = false;
        self.audio.start_personal_wave(seed);
    }

    pub fn player_start_track_radio(&mut self, track: rc_core::Track) {
        if self.hub.jam_is_guest() {
            self.notify_guest_wave_blocked();
            return;
        }
        self.reels_queue_active = false;
        if self.hub.jam_is_host() {
            self.last_jam_host_sync = Some((track.id, true, 0));
            self.last_jam_host_sync_at = Instant::now();
            self.jam_last_host_local_track_id = Some(track.id);
            self.jam_host_expected_track = Some((track.id, Instant::now()));
        }
        let a = self.audio.clone();
        self.hub.start_track_radio(track, a);
    }

    pub fn jam_guest_toggle_local_pause(&mut self) {
        if !self.hub.jam_is_guest() {
            return;
        }
        if !self.hub.jam_local_paused {
            self.hub.jam_local_paused = true;
            self.jam_guest_retry_at = None;
            self.audio.jam_remote_pause();
            self.hub.push_toast_with_kind(
                rc_ui_core::hub::ToastKind::Info,
                loc(
                    "Locally paused · press Play to sync with Jam",
                    "Пауза у вас · нажмите Play для синхронизации",
                ),
            );
            return;
        }

        // Unpause & immediately resync with the room's authoritative live state.
        self.hub.jam_local_paused = false;
        self.jam_guest_failed_track_id = None;
        self.jam_guest_retry_count = 0;
        self.jam_guest_retry_at = None;
        self.hub.jam_pending_hard_seek = true;
        self.hub.jam_client.request_snapshot();

        if let Some(room) = self.hub.jam_room.clone() {
            self.hub.jam_pending_remote_sync = Some(room.clone());
            let snap = self.audio.snapshot();
            let target_ms = self.hub.jam_compute_target_pos_ms(&room);
            if let Some(ref jt) = room.current_track {
                let local_tid = snap.current_track.as_ref().map(|t| t.id);
                if local_tid != Some(jt.id) {
                    if self.jam_guest_loading_track_id != Some(jt.id) {
                        self.jam_guest_loading_track_id = Some(jt.id);
                        self.hub.resolve_jam_track(jt.id, jt.permalink_url.clone());
                    }
                    self.hub.push_toast_with_kind(
                        rc_ui_core::hub::ToastKind::Info,
                        loc("Syncing with Jam...", "Синхронизация с Jam..."),
                    );
                } else if snap.state != rc_audio::PlayState::Loading
                    && snap.state != rc_audio::PlayState::Error
                {
                    let local_ms = (snap.position_secs.max(0.0) * 1000.0).round() as u64;
                    if local_ms.abs_diff(target_ms) > rc_core::JAM_SEEK_HARD_THRESHOLD_MS {
                        self.audio
                            .jam_remote_seek_seconds(target_ms as f64 / 1000.0);
                    }
                    if room.is_playing {
                        self.audio.jam_remote_play();
                        self.hub.push_toast_with_kind(
                            rc_ui_core::hub::ToastKind::Success,
                            loc("Synced with Jam", "Синхронизировано с Jam"),
                        );
                    } else {
                        self.audio.jam_remote_pause();
                        self.hub.push_toast_with_kind(
                            rc_ui_core::hub::ToastKind::Info,
                            loc(
                                "Synced · host is currently paused",
                                "Синхронизировано · у хоста сейчас пауза",
                            ),
                        );
                    }
                }
            }
        }
    }

    pub fn player_toggle_play_pause(&mut self) {
        if self.hub.jam_is_guest() {
            self.jam_guest_toggle_local_pause();
            return;
        }
        if self.hub.jam_is_host() {
            let snap = self.audio.snapshot();
            let next_playing = !snap.state.is_active();
            let pos_ms = (snap.position_secs.max(0.0) * 1000.0).round() as u64;
            let cur_tid = snap.current_track.as_ref().map(|t| t.id).unwrap_or(0);
            self.audio.toggle_play_pause();
            self.last_jam_host_sync = Some((cur_tid, next_playing, pos_ms));
            self.last_jam_host_sync_at = Instant::now();
            self.hub.jam_client.set_playing(next_playing, pos_ms);
            return;
        }
        self.audio.toggle_play_pause();
    }

    pub fn player_next_track(&mut self) {
        if self.hub.jam_is_guest() {
            self.notify_host_controls_only();
            return;
        }
        if self.hub.jam_is_host() {
            let has_room_queue = self
                .hub
                .jam_room
                .as_ref()
                .is_some_and(|r| !r.queue.is_empty());
            if has_room_queue {
                // Server is authoritative: pop queue[0] and broadcast to all participants.
                if let Some(next_jt) = self
                    .hub
                    .jam_room
                    .as_ref()
                    .and_then(|r| r.queue.first().cloned())
                {
                    let next_tid = next_jt.id;
                    let snap = self.audio.snapshot();
                    let local_next_idx = snap
                        .queue
                        .iter()
                        .skip(snap.queue_index.saturating_add(1))
                        .position(|t| t.id == next_tid)
                        .map(|rel| snap.queue_index.saturating_add(1) + rel);
                    self.last_jam_host_sync = Some((next_tid, true, 0));
                    self.last_jam_host_sync_at = Instant::now();
                    self.jam_last_host_local_track_id = Some(next_tid);
                    self.jam_host_expected_track = Some((next_tid, Instant::now()));
                    self.hub.jam_client.advance_queue();
                    if local_next_idx == Some(snap.queue_index.saturating_add(1)) {
                        // Fast local path: preserves My Wave state, prebuffer, skip signals, and history.
                        self.audio.next_track();
                    } else if let Some(abs_idx) = local_next_idx {
                        self.audio.jump_to_queue_index(abs_idx);
                    } else {
                        self.hub.resolve_jam_track(next_tid, next_jt.permalink_url);
                    }
                } else {
                    self.hub.jam_client.advance_queue();
                }
                return;
            }
            let prev_tid = self.audio.snapshot().current_track.as_ref().map(|t| t.id);
            self.audio.next_track();
            let snap = self.audio.snapshot();
            if let Some(ref tr) = snap.current_track
                && Some(tr.id) != prev_tid
            {
                let jt = rc_core::JamTrack::from_track(tr);
                self.last_jam_host_sync = Some((tr.id, true, 0));
                self.last_jam_host_sync_at = Instant::now();
                self.jam_last_host_local_track_id = Some(tr.id);
                self.jam_host_expected_track = Some((tr.id, Instant::now()));
                self.hub.jam_client.play_track(jt, 0, true);
            }
            return;
        }
        self.audio.next_track();
    }

    pub fn player_prev_track(&mut self) {
        if self.hub.jam_is_guest() {
            self.notify_host_controls_only();
            return;
        }
        if self.hub.jam_is_host() {
            let snap = self.audio.snapshot();
            if snap.position_secs > 3.0 {
                self.player_seek_seconds(0.0);
                return;
            }
            self.audio.prev_track();
            let snap2 = self.audio.snapshot();
            if let Some(ref tr) = snap2.current_track {
                let jt = rc_core::JamTrack::from_track(tr);
                self.last_jam_host_sync = Some((tr.id, true, 0));
                self.last_jam_host_sync_at = Instant::now();
                self.jam_last_host_local_track_id = Some(tr.id);
                self.jam_host_expected_track = Some((tr.id, Instant::now()));
                self.hub.jam_client.play_track(jt, 0, true);
            }
            return;
        }
        self.audio.prev_track();
    }

    pub fn player_seek_seconds(&mut self, secs: f64) {
        if self.hub.jam_is_guest() {
            self.notify_host_controls_only();
            return;
        }
        self.audio.seek_seconds(secs);
        if self.hub.jam_is_host() {
            let ms = (secs.max(0.0) * 1000.0).round() as u64;
            let snap = self.audio.snapshot();
            let cur_tid = snap.current_track.as_ref().map(|t| t.id).unwrap_or(0);
            self.last_jam_host_sync = Some((cur_tid, snap.state.is_active(), ms));
            self.last_jam_host_sync_at = Instant::now();
            self.hub.jam_client.seek(ms);
        }
    }

    pub fn player_seek_fraction(&mut self, frac: f32) {
        if self.hub.jam_is_guest() {
            self.notify_host_controls_only();
            return;
        }
        let dur = self.audio.snapshot().duration_secs;
        let secs = if dur > 0.1 {
            dur * frac.clamp(0.0, 0.999) as f64
        } else {
            0.0
        };
        self.audio.seek_fraction(frac);
        if self.hub.jam_is_host() && dur > 0.1 {
            let ms = (secs.max(0.0) * 1000.0).round() as u64;
            let snap = self.audio.snapshot();
            let cur_tid = snap.current_track.as_ref().map(|t| t.id).unwrap_or(0);
            self.last_jam_host_sync = Some((cur_tid, snap.state.is_active(), ms));
            self.last_jam_host_sync_at = Instant::now();
            self.hub.jam_client.seek(ms);
        }
    }

    fn current_queue_origin(&self) -> String {
        use rc_ui_core::prefs::{LibraryTab, NavPage};
        match self.hub.page {
            NavPage::Home => loc("Home", "Главная").to_string(),
            NavPage::Feed => loc("Feed", "Лента").to_string(),
            NavPage::Reels => loc("Reels", "Рилсы").to_string(),
            NavPage::Friends => loc("Friends", "Друзья").to_string(),
            NavPage::Search => loc("Search", "Поиск").to_string(),
            NavPage::Stats => loc("Recap", "Итоги").to_string(),
            NavPage::TrackDetail => loc("Track", "Трек").to_string(),
            NavPage::Artist => self
                .hub
                .current_artist
                .as_ref()
                .map(|a| a.profile.display_name().to_string())
                .filter(|s| !s.is_empty())
                .map(|n| format!("{} · {n}", loc("Artist", "Артист")))
                .unwrap_or_else(|| loc("Artist", "Артист").to_string()),
            NavPage::PlaylistDetail => self
                .hub
                .current_playlist
                .as_ref()
                .map(|p| p.title.clone())
                .filter(|s| !s.is_empty())
                .map(|t| format!("{} · {t}", loc("Playlist", "Плейлист")))
                .unwrap_or_else(|| loc("Playlist", "Плейлист").to_string()),
            NavPage::Library => match self.hub.library_tab {
                LibraryTab::Likes => loc("Likes", "Лайки").to_string(),
                LibraryTab::Playlists => loc("Playlists", "Плейлисты").to_string(),
                LibraryTab::History => loc("History", "История").to_string(),
                LibraryTab::Offline => loc("Offline", "Офлайн").to_string(),
                LibraryTab::Local => loc("Local PC", "Локальные").to_string(),
            },
            NavPage::Settings => loc("Queue", "Очередь").to_string(),
        }
    }

    pub fn player_play_queue(&mut self, queue: Vec<rc_core::Track>, start_index: usize) {
        if self.hub.jam_is_guest() {
            self.notify_host_controls_only();
            return;
        }
        if queue.is_empty() {
            return;
        }
        self.reels_queue_active = false;
        let idx = start_index.min(queue.len() - 1);
        let cur = queue[idx].clone();
        let origin = self.current_queue_origin();
        self.audio.play_queue_from(queue.clone(), idx, Some(origin));
        if self.hub.jam_is_host() {
            let upcoming: Vec<rc_core::JamTrack> = queue
                .iter()
                .skip(idx + 1)
                .take(80)
                .map(rc_core::JamTrack::from_track)
                .collect();
            self.last_jam_host_sync = Some((cur.id, true, 0));
            self.last_jam_host_sync_at = Instant::now();
            self.jam_last_host_local_track_id = Some(cur.id);
            self.jam_host_expected_track = Some((cur.id, Instant::now()));
            self.hub
                .jam_client
                .play_track(rc_core::JamTrack::from_track(&cur), 0, true);
            self.hub.jam_client.set_queue(upcoming);
        }
    }

    pub fn player_play_single(&mut self, track: rc_core::Track) {
        self.player_play_queue(vec![track], 0);
    }

    pub fn player_play_at_offset(
        &mut self,
        queue: Vec<rc_core::Track>,
        start_index: usize,
        offset_secs: f64,
    ) {
        if self.hub.jam_is_guest() {
            self.notify_host_controls_only();
            return;
        }
        if queue.is_empty() {
            return;
        }
        let idx = start_index.min(queue.len() - 1);
        let cur = queue[idx].clone();
        let origin = self.current_queue_origin();
        self.audio
            .play_at_offset_from(queue.clone(), idx, offset_secs, Some(origin));
        if self.hub.jam_is_host() {
            let ms = (offset_secs.max(0.0) * 1000.0).round() as u64;
            let upcoming: Vec<rc_core::JamTrack> = queue
                .iter()
                .skip(idx + 1)
                .take(80)
                .map(rc_core::JamTrack::from_track)
                .collect();
            self.last_jam_host_sync = Some((cur.id, true, ms));
            self.last_jam_host_sync_at = Instant::now();
            self.jam_last_host_local_track_id = Some(cur.id);
            self.jam_host_expected_track = Some((cur.id, Instant::now()));
            self.hub
                .jam_client
                .play_track(rc_core::JamTrack::from_track(&cur), ms, true);
            self.hub.jam_client.set_queue(upcoming);
        }
    }

    pub fn player_enqueue_next(&mut self, track: rc_core::Track) {
        if self.hub.jam_room.is_some() {
            if self.hub.jam_can_add_to_queue() {
                self.hub.jam_play_next_track(&track);
                self.hub.push_toast_with_kind(
                    rc_ui_core::hub::ToastKind::Success,
                    loc(
                        "Queued next in Jam",
                        "Будет играть следующим в Jam",
                    ),
                );
            } else {
                self.hub.push_toast_with_kind(
                    rc_ui_core::hub::ToastKind::Info,
                    loc(
                        "Host disabled guest queue additions",
                        "Хост отключил добавление в очередь",
                    ),
                );
            }
            return;
        }
        self.audio
            .enqueue_next_from(track, Some(loc("Manual · next", "Вручную · далее").to_string()));
        self.hub.push_toast_with_kind(
            rc_ui_core::hub::ToastKind::Success,
            loc("Queued next", "Будет играть следующим"),
        );
    }

    pub fn player_enqueue_end(&mut self, track: rc_core::Track) {
        if self.hub.jam_room.is_some() {
            if self.hub.jam_can_add_to_queue() {
                self.hub.jam_add_track_to_queue(&track);
                self.hub.push_toast_with_kind(
                    rc_ui_core::hub::ToastKind::Success,
                    loc("Added to Jam queue", "Добавлено в очередь Jam"),
                );
            } else {
                self.hub.push_toast_with_kind(
                    rc_ui_core::hub::ToastKind::Info,
                    loc(
                        "Host disabled guest queue additions",
                        "Хост отключил добавление в очередь",
                    ),
                );
            }
            return;
        }
        self.audio
            .enqueue_end_from(track, Some(loc("Manual", "Вручную").to_string()));
        self.hub.push_toast_with_kind(
            rc_ui_core::hub::ToastKind::Success,
            loc("Added to queue", "Добавлено в очередь"),
        );
    }

    pub fn player_remove_from_queue(&mut self, idx: usize, track_id: Option<u64>) {
        if self.hub.jam_room.is_some() {
            if self.hub.jam_is_host() {
                self.hub.jam_client.remove_from_queue(idx, track_id);
            } else {
                self.notify_host_controls_only();
            }
            return;
        }
        self.audio.remove_from_queue(idx);
    }

    pub fn player_move_queue_item(&mut self, from: usize, to: usize) {
        if self.hub.jam_room.is_some() {
            if self.hub.jam_is_host() {
                self.hub.jam_client.move_queue_item(from, to);
            } else {
                self.notify_host_controls_only();
            }
            return;
        }
        self.audio.move_queue_item(from, to);
    }

    pub fn player_jump_to_queue_index(&mut self, idx: usize, track_id: Option<u64>) {
        if self.hub.jam_room.is_some() {
            if self.hub.jam_is_host() {
                self.hub.jam_client.jump_to_queue(idx, track_id);
                if let Some(target_jt) = self
                    .hub
                    .jam_room
                    .as_ref()
                    .and_then(|r| r.queue.get(idx).cloned())
                {
                    let tid = target_jt.id;
                    let snap = self.audio.snapshot();
                    let local_idx = snap
                        .queue
                        .iter()
                        .skip(snap.queue_index.saturating_add(1))
                        .position(|t| t.id == tid)
                        .map(|rel| snap.queue_index.saturating_add(1) + rel);
                    self.last_jam_host_sync = Some((tid, true, 0));
                    self.last_jam_host_sync_at = Instant::now();
                    self.jam_last_host_local_track_id = Some(tid);
                    self.jam_host_expected_track = Some((tid, Instant::now()));
                    if let Some(abs_idx) = local_idx {
                        self.audio.jump_to_queue_index(abs_idx);
                    } else {
                        self.hub.resolve_jam_track(tid, target_jt.permalink_url);
                    }
                }
            } else {
                self.notify_host_controls_only();
            }
            return;
        }
        self.audio.jump_to_queue_index(idx);
    }

    pub fn player_clear_upcoming_queue(&mut self) {
        if self.hub.jam_room.is_some() {
            if self.hub.jam_is_host() {
                self.hub.jam_client.clear_queue();
            } else {
                self.notify_host_controls_only();
            }
            return;
        }
        self.audio.clear_upcoming_queue();
    }

    pub fn player_cycle_repeat(&mut self) {
        if self.hub.jam_is_guest() {
            self.notify_host_controls_only();
            return;
        }
        self.audio.cycle_repeat();
    }

    pub fn player_toggle_shuffle(&mut self) {
        if self.hub.jam_is_guest() {
            self.notify_host_controls_only();
            return;
        }
        self.audio.toggle_shuffle();
    }

    fn sync_jam_and_presence(&mut self, snap: &PlaybackSnapshot) {
        // 0. Handle room closed / left transition cleanly.
        if self.hub.jam_room_closed_notice {
            self.hub.jam_room_closed_notice = false;
            self.jam_popover_open = false;
            self.applying_remote_state = false;
            self.jam_guest_loading_track_id = None;
            self.jam_guest_awaiting_ready_seek = None;
            self.jam_guest_failed_track_id = None;
            self.jam_guest_retry_count = 0;
            self.jam_guest_retry_at = None;
            self.last_jam_host_sync = None;
            self.jam_last_host_local_track_id = None;
            self.jam_host_expected_track = None;
            self.jam_last_host_applied_epoch = 0;
            self.audio.set_jam_guest_locked(false);
        }

        let is_guest = self.hub.jam_is_guest();
        let is_host = self.hub.jam_is_host();
        self.audio.set_jam_guest_locked(is_guest);

        // 1. Keep Discord RPC Jam room status synced.
        let desired_discord_jam = self
            .hub
            .jam_room
            .as_ref()
            .map(|r| (r.code.clone(), r.members.len().max(1)));
        if desired_discord_jam != self.last_discord_jam {
            self.last_discord_jam = desired_discord_jam.clone();
            self.audio
                .set_discord_jam(desired_discord_jam.map(|(code, member_count)| {
                    rc_audio::DiscordJamContext { code, member_count }
                }));
        }

        let desired_discord_activity: Option<String> = if self.karaoke_mode {
            Some(loc("In Karaoke", "В караоке").to_string())
        } else {
            let label = match self.hub.page {
                NavPage::Home => {
                    if self.audio.snapshot().auto_radio {
                        loc("My Wave", "Моя волна").to_string()
                    } else {
                        loc("Home", "Главная").to_string()
                    }
                }
                NavPage::Feed => loc("Feed", "Лента").to_string(),
                NavPage::Reels => loc("Browsing Reels", "Листает Рилсы").to_string(),
                NavPage::Friends => loc("Friends", "Друзья").to_string(),
                NavPage::Library => loc("Library", "Медиатека").to_string(),
                NavPage::Search => loc("Search", "Поиск").to_string(),
                NavPage::Stats => loc("Year Recap", "Итоги года").to_string(),
                NavPage::TrackDetail => self
                    .hub
                    .current_track_detail
                    .as_ref()
                    .map(|t| t.title.trim())
                    .filter(|s| !s.is_empty())
                    .map(|title| format!("{} · {title}", loc("Track", "Трек")))
                    .unwrap_or_else(|| loc("Track page", "Страница трека").to_string()),
                NavPage::Artist => self
                    .hub
                    .current_artist
                    .as_ref()
                    .map(|a| a.profile.display_name().trim())
                    .filter(|s| !s.is_empty())
                    .map(|name| format!("{} · {name}", loc("Artist", "Артист")))
                    .unwrap_or_else(|| loc("Artist profile", "Профиль артиста").to_string()),
                NavPage::PlaylistDetail => self
                    .hub
                    .current_playlist
                    .as_ref()
                    .map(|pl| {
                        let kind = loc(pl.release_kind_en(), pl.release_kind_ru());
                        let title = pl.title.trim();
                        if !title.is_empty() {
                            format!("{kind} · {title}")
                        } else {
                            kind.to_string()
                        }
                    })
                    .unwrap_or_else(|| loc("Playlist", "Плейлист").to_string()),
                NavPage::Settings => loc("Settings", "Настройки").to_string(),
            };
            Some(label)
        };
        if desired_discord_activity != self.last_discord_activity {
            self.last_discord_activity = desired_discord_activity.clone();
            self.audio
                .set_discord_activity_label(desired_discord_activity);
        }

        // Handle native Spotify-style Discord `ACTIVITY_JOIN` chat invites.
        for join_code in self.audio.take_discord_join_requests() {
            self.island_state
                .lock()
                .push_command(crate::island::IslandCommand::OpenMain);
            self.hub.navigate_to(NavPage::Friends);
            crate::views::overlays::notify_jam_joining(&join_code);
            self.hub.jam_join_room(&join_code);
            self.jam_popover_open = true;
            self.hub.push_toast_with_kind(
                rc_ui_core::hub::ToastKind::Info,
                format!(
                    "{} {join_code} {}...",
                    loc("Joining Jam", "Подключаюсь к Jam"),
                    loc("from Discord", "из Discord")
                ),
            );
        }

        // 2. Apply any resolved non-Jam friend play request (e.g. "Включить" on live friend).
        if let Some((track, seek_secs, should_play)) = self.hub.pending_play_request.take()
            && !is_guest
        {
            self.applying_remote_state = true;
            self.audio.set_discord_context_title(None);
            self.audio.load_track_for_jam(
                track,
                seek_secs.unwrap_or(0.0),
                should_play,
            );
            self.applying_remote_state = false;
        }

        // 3. Apply any resolved Jam track (for guest stream start OR host queue jump/advance).
        if let Some((req_tid, res)) = self.hub.pending_jam_track.take() {
            match res {
                Ok(track) => {
                    if let Some(ref room) = self.hub.jam_room {
                        let room_matches = room
                            .current_track
                            .as_ref()
                            .is_some_and(|jt| jt.id == req_tid);
                        if is_guest {
                            // Ignore late resolves from superseded tracks or while locally paused.
                            if room_matches && !self.hub.jam_local_paused {
                                let local_tid = snap.current_track.as_ref().map(|t| t.id);
                                let already_loaded = local_tid == Some(req_tid)
                                    && snap.state != rc_audio::PlayState::Error;
                                if !already_loaded {
                                    self.applying_remote_state = true;
                                    let target_ms = self.hub.jam_compute_target_pos_ms(room);
                                    let should_play = room.is_playing;
                                    self.audio.set_discord_context_title(None);
                                    self.audio.load_track_for_jam(
                                        track,
                                        target_ms as f64 / 1000.0,
                                        should_play,
                                    );
                                    self.jam_guest_awaiting_ready_seek = Some(req_tid);
                                    self.applying_remote_state = false;
                                }
                                self.jam_guest_loading_track_id = None;
                                self.jam_guest_failed_track_id = None;
                                self.jam_guest_retry_count = 0;
                                self.jam_guest_retry_at = None;
                            } else if self.jam_guest_loading_track_id == Some(req_tid) {
                                self.jam_guest_loading_track_id = None;
                            }
                        } else if is_host {
                            // Ignore stale resolves if host already skipped to a different track.
                            let expected_ok = self
                                .jam_host_expected_track
                                .is_none_or(|(exp_id, _)| exp_id == req_tid);
                            if expected_ok && (room_matches || self.jam_host_expected_track.is_some()) {
                                self.applying_remote_state = true;
                                self.audio.set_discord_context_title(None);
                                let known_by_id: std::collections::HashMap<u64, rc_core::Track> =
                                    snap.queue.iter().map(|t| (t.id, t.clone())).collect();
                                self.audio.load_track_for_jam_preserving_wave(track, 0.0, true);
                                if room_matches {
                                    let upcoming: Vec<rc_core::Track> = room
                                        .queue
                                        .iter()
                                        .map(|jt| {
                                            known_by_id
                                                .get(&jt.id)
                                                .filter(|t| t.media.is_some())
                                                .cloned()
                                                .unwrap_or_else(|| jt.to_stub_track())
                                        })
                                        .collect();
                                    self.audio.replace_upcoming_queue(upcoming);
                                }
                                self.jam_last_host_local_track_id = Some(req_tid);
                                self.jam_last_host_applied_epoch = room.playback_epoch;
                                self.applying_remote_state = false;
                            }
                        }
                    }
                }
                Err(err) => {
                    tracing::warn!(track_id = req_tid, error = %err, "failed to resolve jam track");
                    if is_guest {
                        let is_current = self
                            .hub
                            .jam_room
                            .as_ref()
                            .and_then(|r| r.current_track.as_ref().map(|t| t.id))
                            == Some(req_tid);
                        if is_current {
                            self.jam_guest_loading_track_id = None;
                            self.jam_guest_awaiting_ready_seek = None;
                            self.jam_guest_failed_track_id = Some(req_tid);
                            if self.jam_guest_retry_count < 3 && !self.hub.jam_local_paused {
                                let shift = self.jam_guest_retry_count.min(2);
                                let delay_ms = 1_500u64 << shift;
                                self.jam_guest_retry_count =
                                    self.jam_guest_retry_count.saturating_add(1);
                                self.jam_guest_retry_at =
                                    Some(Instant::now() + Duration::from_millis(delay_ms));
                            } else {
                                self.jam_guest_retry_at = None;
                                self.hub.push_error_toast(format!(
                                    "{}: {err}",
                                    loc(
                                        "Failed to load Jam track",
                                        "Не удалось загрузить трек из Jam"
                                    )
                                ));
                            }
                        }
                    } else {
                        self.hub.push_error_toast(format!(
                            "{}: {err}",
                            loc(
                                "Failed to load Jam track",
                                "Не удалось загрузить трек из Jam"
                            )
                        ));
                    }
                }
            }
        }

        // 4. Mirror server queue -> host local queue when a guest adds/plays-next a track.
        let mut pushed_host_queue_sync = false;
        if let Some((wave_cur, wave_upcoming)) = self.audio.take_pending_jam_wave_sync()
            && is_host
            && !self.applying_remote_state
        {
            let upcoming: Vec<rc_core::JamTrack> = wave_upcoming
                .iter()
                .map(rc_core::JamTrack::from_track)
                .collect();
            self.last_jam_host_sync = Some((wave_cur.id, true, 0));
            self.last_jam_host_sync_at = Instant::now();
            self.jam_last_host_local_track_id = Some(wave_cur.id);
            self.jam_host_expected_track = Some((wave_cur.id, Instant::now()));
            self.hub
                .jam_client
                .play_track(rc_core::JamTrack::from_track(&wave_cur), 0, true);
            self.hub.jam_client.set_queue(upcoming);
            pushed_host_queue_sync = true;
        } else if let Some(wave_upcoming) = self.audio.take_pending_jam_queue_sync()
            && is_host
            && !self.applying_remote_state
        {
            let upcoming: Vec<rc_core::JamTrack> = wave_upcoming
                .iter()
                .map(rc_core::JamTrack::from_track)
                .collect();
            self.hub.jam_client.set_queue(upcoming);
            pushed_host_queue_sync = true;
        }

        if is_host && self.hub.jam_pending_host_queue_sync {
            self.hub.jam_pending_host_queue_sync = false;
            if !pushed_host_queue_sync
                && let Some(ref room) = self.hub.jam_room
            {
                let upcoming: Vec<rc_core::Track> = room
                    .queue
                    .iter()
                    .map(rc_core::JamTrack::to_stub_track)
                    .collect();
                self.audio.replace_upcoming_queue(upcoming);
            }
        }

        // 5. Guest synchronization (Single Source of Truth + echo-loop guard + buffer-ready hard seek
        //    + zero-skew monotonic clock + buffering guard + local pause support + auto-retry).
        let pending_room = self.hub.jam_pending_remote_sync.take();
        if is_guest {
            if self.hub.jam_local_paused {
                // Respect guest's local pause: keep room state updated in background, never auto-resume.
                if snap.state.is_active() {
                    self.applying_remote_state = true;
                    self.audio.jam_remote_pause();
                    self.applying_remote_state = false;
                }
            } else {
                let need_hard_seek = self.hub.jam_pending_hard_seek;
                let clock_refine = self.hub.jam_needs_clock_refinement;
                let retry_due = self
                    .jam_guest_retry_at
                    .is_some_and(|at| Instant::now() >= at);
                if let Some(room) = pending_room.as_ref().or(self.hub.jam_room.as_ref()).cloned() {
                    let is_periodic_check = pending_room.is_none()
                        && room.is_playing
                        && self.jam_last_drift_check.elapsed().as_millis() as u64
                            >= rc_core::JAM_DRIFT_CHECK_INTERVAL_MS;

                    if pending_room.is_some()
                        || need_hard_seek
                        || clock_refine
                        || retry_due
                        || is_periodic_check
                        || self.jam_guest_awaiting_ready_seek.is_some()
                    {
                        if is_periodic_check || pending_room.is_some() || clock_refine {
                            self.jam_last_drift_check = Instant::now();
                            self.hub.jam_needs_clock_refinement = false;
                        }

                        self.applying_remote_state = true;
                        let target_ms = self.hub.jam_compute_target_pos_ms(&room);

                        if let Some(ref jt) = room.current_track {
                            let local_tid = snap.current_track.as_ref().map(|t| t.id);
                            if local_tid != Some(jt.id) {
                                // Track changed on host — reset retry budget for a new track ID.
                                if self.jam_guest_failed_track_id != Some(jt.id) {
                                    self.jam_guest_retry_count = 0;
                                    self.jam_guest_retry_at = None;
                                }
                                let retry_allowed = self.jam_guest_failed_track_id != Some(jt.id)
                                    || need_hard_seek
                                    || retry_due;
                                if self.jam_guest_loading_track_id != Some(jt.id) && retry_allowed {
                                    self.jam_guest_loading_track_id = Some(jt.id);
                                    self.jam_guest_retry_at = None;
                                    self.hub.resolve_jam_track(jt.id, jt.permalink_url.clone());
                                }
                                self.hub.jam_pending_hard_seek = false;
                            } else if snap.state == rc_audio::PlayState::Error {
                                if self.jam_guest_failed_track_id != Some(jt.id) {
                                    self.jam_guest_failed_track_id = Some(jt.id);
                                    self.jam_guest_awaiting_ready_seek = None;
                                    if self.jam_guest_retry_count < 3 {
                                        let shift = self.jam_guest_retry_count.min(2);
                                        let delay_ms = 1_500u64 << shift;
                                        self.jam_guest_retry_count =
                                            self.jam_guest_retry_count.saturating_add(1);
                                        self.jam_guest_retry_at = Some(
                                            Instant::now() + Duration::from_millis(delay_ms),
                                        );
                                    } else {
                                        self.jam_guest_retry_at = None;
                                        tracing::warn!(
                                            track_id = jt.id,
                                            "jam guest audio playback error"
                                        );
                                        self.hub.push_error_toast(loc(
                                            "Could not play current Jam track",
                                            "Не удалось воспроизвести текущий трек Jam",
                                        ));
                                    }
                                } else if retry_due || need_hard_seek {
                                    self.jam_guest_retry_at = None;
                                    self.jam_guest_loading_track_id = Some(jt.id);
                                    self.hub.resolve_jam_track(jt.id, jt.permalink_url.clone());
                                }
                                self.hub.jam_pending_hard_seek = false;
                            } else if snap.state == rc_audio::PlayState::Loading {
                                // While loading, keep intended play/pause state synchronized so we
                                // never blast audio if the host paused mid-load, or stay stuck paused
                                // if the host resumed mid-load.
                                if room.is_playing {
                                    // `play_inner` flips Paused -> Loading safely when load is active.
                                    // Keep `jam_pending_hard_seek` / `jam_guest_awaiting_ready_seek` set!
                                } else {
                                    self.audio.jam_remote_pause();
                                }
                            } else {
                                // Buffer is installed (Playing / Buffering / Seeking / Paused / Finished).
                                let local_ms = (snap.position_secs.max(0.0) * 1000.0).round() as u64;
                                let dur_ms = (snap.duration_secs.max(0.0) * 1000.0).round() as u64;
                                let just_loaded =
                                    self.jam_guest_awaiting_ready_seek.take() == Some(jt.id);
                                let is_stalling = matches!(
                                    snap.state,
                                    rc_audio::PlayState::Buffering | rc_audio::PlayState::Seeking
                                );

                                // Only seek when not actively stalling/seeking (unless it's a fresh
                                // hard seek from host seek/unpause/reconnect or just_loaded).
                                if just_loaded || need_hard_seek {
                                    self.hub.jam_pending_hard_seek = false;
                                    if local_ms.abs_diff(target_ms)
                                        > rc_core::JAM_SEEK_HARD_THRESHOLD_MS
                                    {
                                        self.audio
                                            .jam_remote_seek_seconds(target_ms as f64 / 1000.0);
                                    }
                                } else if room.is_playing
                                    && !is_stalling
                                    && rc_core::should_seek_jam(local_ms, target_ms)
                                {
                                    self.audio
                                        .jam_remote_seek_seconds(target_ms as f64 / 1000.0);
                                }

                                let local_active = snap.state.is_active();
                                if room.is_playing && !local_active {
                                    if dur_ms <= 100
                                        || target_ms.saturating_add(500) < dur_ms
                                        || snap.state != rc_audio::PlayState::Finished
                                    {
                                        self.audio.jam_remote_play();
                                    }
                                } else if !room.is_playing && local_active {
                                    self.audio.jam_remote_pause();
                                }
                            }
                        } else {
                            self.hub.jam_pending_hard_seek = false;
                            self.jam_guest_loading_track_id = None;
                            self.jam_guest_awaiting_ready_seek = None;
                            self.jam_guest_retry_at = None;
                            if snap.state.is_active() {
                                self.audio.jam_remote_pause();
                            }
                        }

                        self.applying_remote_state = false;
                    }
                }
            }
        } else {
            self.jam_guest_loading_track_id = None;
            self.jam_guest_awaiting_ready_seek = None;
            self.jam_guest_failed_track_id = None;
            self.jam_guest_retry_count = 0;
            self.jam_guest_retry_at = None;
        }

        // 6. Outbound Jam Host synchronization (ONLY host sends auto-advance / keepalive sync).
        if is_host && !self.applying_remote_state {
            let cur_tid = snap.current_track.as_ref().map(|t| t.id).unwrap_or(0);
            let is_playing = snap.state.is_active();
            let is_transitioning_state = matches!(
                snap.state,
                rc_audio::PlayState::Loading | rc_audio::PlayState::Seeking
            );
            let pos_ms = (snap.position_secs.max(0.0) * 1000.0).round() as u64;

            // Clear expected-track guard once audio catches up or after 4s timeout.
            let waiting_for_expected_track = if let Some((exp_tid, started_at)) =
                self.jam_host_expected_track
            {
                if cur_tid == exp_tid || started_at.elapsed() >= Duration::from_secs(4) {
                    self.jam_host_expected_track = None;
                    false
                } else {
                    true
                }
            } else {
                false
            };

            if !waiting_for_expected_track {
                // Detect natural track advance on host (e.g. EOF moved host to room.queue[0]).
                if cur_tid != 0 && self.jam_last_host_local_track_id != Some(cur_tid) {
                    let first_room_q_id = self
                        .hub
                        .jam_room
                        .as_ref()
                        .and_then(|r| r.queue.first().map(|t| t.id));
                    let server_cur_id = self
                        .hub
                        .jam_room
                        .as_ref()
                        .and_then(|r| r.current_track.as_ref().map(|t| t.id));
                    if self.jam_last_host_local_track_id.is_some() && server_cur_id != Some(cur_tid)
                    {
                        if first_room_q_id == Some(cur_tid) {
                            self.hub.jam_client.advance_queue();
                        } else if let Some(ref tr) = snap.current_track {
                            self.hub.jam_client.play_track(
                                rc_core::JamTrack::from_track(tr),
                                pos_ms,
                                is_playing,
                            );
                        }
                        self.last_jam_host_sync = Some((cur_tid, is_playing, pos_ms));
                        self.last_jam_host_sync_at = Instant::now();
                    }
                    self.jam_last_host_local_track_id = Some(cur_tid);
                }

                // Do not emit periodic drift syncs while Loading/Seeking with a transient position.
                let allow_sync = !is_transitioning_state
                    || self
                        .last_jam_host_sync
                        .is_none_or(|(prev_tid, _, _)| prev_tid != cur_tid);
                if allow_sync {
                    let should_sync = match self.last_jam_host_sync {
                        None => true,
                        Some((prev_tid, prev_playing, prev_pos_ms)) => {
                            let elapsed_ms = self.last_jam_host_sync_at.elapsed().as_millis() as u64;
                            let expected_pos = if prev_playing {
                                prev_pos_ms.saturating_add(elapsed_ms)
                            } else {
                                prev_pos_ms
                            };
                            prev_tid != cur_tid
                                || prev_playing != is_playing
                                || pos_ms.abs_diff(expected_pos) > 1_000
                                || (is_playing && elapsed_ms >= 4_000)
                        }
                    };
                    if should_sync && !(cur_tid == 0 && self.jam_host_expected_track.is_some()) {
                        self.last_jam_host_sync = Some((cur_tid, is_playing, pos_ms));
                        self.last_jam_host_sync_at = Instant::now();
                        let jt = snap.current_track.as_ref().map(rc_core::JamTrack::from_track);
                        self.hub.jam_client.sync_room(jt, is_playing, pos_ms);
                    }
                }
            }
        } else {
            self.last_jam_host_sync = None;
            self.jam_last_host_local_track_id = None;
            self.jam_host_expected_track = None;
        }

        // 7. Outbound Live Friends Presence updates.
        if self.hub.jam_status == rc_core::JamConnectionStatus::Connected
            && self.hub.prefs.share_listening_with_friends
        {
            let jam_code = self.hub.jam_room.as_ref().map(|r| r.code.clone());
            if let Some(ref tr) = snap.current_track {
                let is_playing = snap.state.is_active();
                let pos_ms = (snap.position_secs.max(0.0) * 1000.0).round() as u64;
                let need_send = match &self.last_presence_sent {
                    None => true,
                    Some((prev_tid, prev_playing, prev_pos_ms, prev_jam)) => {
                        let elapsed_ms = self.last_presence_at.elapsed().as_millis() as u64;
                        let expected_pos = if *prev_playing {
                            prev_pos_ms.saturating_add(elapsed_ms)
                        } else {
                            *prev_pos_ms
                        };
                        *prev_tid != tr.id
                            || *prev_playing != is_playing
                            || *prev_jam != jam_code
                            || pos_ms.abs_diff(expected_pos) > 2_000
                            || (is_playing && elapsed_ms >= 15_000)
                    }
                };
                if need_send {
                    self.last_presence_sent =
                        Some((tr.id, is_playing, pos_ms, jam_code.clone()));
                    self.last_presence_at = Instant::now();
                    self.hub.jam_send_presence(rc_core::PresencePayload {
                        track_id: Some(tr.id),
                        title: tr.title.clone(),
                        artist: tr.user.display_name().to_string(),
                        artwork_url: tr.best_artwork_url(),
                        permalink_url: tr.permalink_url.clone(),
                        is_playing,
                        position_ms: pos_ms,
                        duration_ms: tr.duration_ms(),
                        jam_code,
                    });
                }
            } else if self.last_presence_sent.take().is_some() {
                self.hub.jam_client.clear_presence();
            }
        }
    }

    pub fn save_theme(&self) {
        let st = self.hub.api.storage();
        let theme = self.theme.clone();
        self.hub.rt.spawn_blocking(move || {
            let _ = st.set_json("ui_theme_state_v2", &theme);
        });
    }

    pub fn active_font_family(&self) -> &'static str {
        if !self.theme.studio.use_custom_colors {
            return "Golos Text";
        }
        match self.theme.studio.font_preset {
            rc_ui_core::theme::FontPreset::GolosText | rc_ui_core::theme::FontPreset::CustomTtf => {
                "Golos Text"
            }
            rc_ui_core::theme::FontPreset::Inter => "Inter",
            rc_ui_core::theme::FontPreset::Manrope => "Manrope",
            rc_ui_core::theme::FontPreset::Onest => "Onest",
            rc_ui_core::theme::FontPreset::SegoeUi => "Segoe UI",
            rc_ui_core::theme::FontPreset::Bahnschrift => "Bahnschrift",
            rc_ui_core::theme::FontPreset::Calibri => "Calibri",
            rc_ui_core::theme::FontPreset::Consolas => "Consolas",
        }
    }

    /// Exports a portable offline share code (`NMBT1:...`) to clipboard immediately.
    pub fn export_theme_offline_code(&mut self, cx: &mut Context<Self>) {
        match self.theme.studio.export_share_code() {
            Ok(code) => {
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(code.clone()));
                self.theme_last_exported_key = Some(code);
                self.hub.push_toast_with_kind(
                    rc_ui_core::hub::ToastKind::Success,
                    rc_ui_core::i18n::loc("Theme code copied", "Код темы скопирован"),
                );
            }
            Err(e) => {
                self.hub.push_toast_with_kind(
                    rc_ui_core::hub::ToastKind::Error,
                    format!("{}: {e}", rc_ui_core::i18n::loc("Export failed", "Ошибка экспорта")),
                );
            }
        }
    }

    /// Uploads current custom theme (+ cached MP4/image wallpaper if attached) to Nimbus Server
    /// and receives a short `THM-XXXXXX` key; falls back to offline `NMBT1:` code on error.
    pub fn publish_theme_to_server(&mut self) {
        if self.theme_busy.load(std::sync::atomic::Ordering::Acquire) {
            return;
        }
        let oauth_token = self.hub.api.storage().load_oauth_token();
        let Some(token) = oauth_token else {
            self.hub.push_toast_with_kind(
                rc_ui_core::hub::ToastKind::Error,
                rc_ui_core::i18n::loc(
                    "Sign in to upload theme to server",
                    "Войдите в аккаунт для сохранения темы на сервер",
                ),
            );
            return;
        };
        let ws_url = self.hub.prefs.effective_jam_server_url();
        let Some(base_url) = rc_core::api_base_url_from_ws_url(&ws_url) else {
            self.hub.push_toast_with_kind(
                rc_ui_core::hub::ToastKind::Error,
                rc_ui_core::i18n::loc(
                    "Invalid Nimbus server URL",
                    "Некорректный адрес сервера Nimbus",
                ),
            );
            return;
        };
        let themes_dir = self.hub.api.storage().paths().themes_dir.clone();
        let mut portable = self.theme.studio.to_portable();
        let local_wp = crate::wallpaper::resolve_wallpaper_path(&self.theme.studio.wallpaper, &themes_dir);
        let client = self.hub.cloud_sync.clone();
        let tx = self.theme_async_tx.clone();
        let busy = Arc::clone(&self.theme_busy);
        busy.store(true, std::sync::atomic::Ordering::Release);
        self.hub.push_toast_with_kind(
            rc_ui_core::hub::ToastKind::Info,
            rc_ui_core::i18n::loc("Uploading theme…", "Сохраняем тему на сервер…"),
        );

        self.hub.rt.spawn(async move {
            let mut uploaded_asset_id = portable.wallpaper.server_asset_id.clone();
            if matches!(
                portable.wallpaper.kind,
                rc_ui_core::theme::WallpaperKind::Image | rc_ui_core::theme::WallpaperKind::VideoMp4
            ) && let Some(path) = local_wp
            {
                match tokio::fs::read(&path).await {
                    Ok(bytes) if !bytes.is_empty() && bytes.len() <= crate::wallpaper::MAX_WALLPAPER_BYTES => {
                        match client.upload_theme_asset(&base_url, &token, bytes).await {
                            Ok(asset) => {
                                uploaded_asset_id = Some(asset.asset_id.clone());
                                portable.wallpaper.server_asset_id = Some(asset.asset_id);
                                portable.wallpaper.asset_ext = Some(asset.ext);
                            }
                            Err(e) => {
                                busy.store(false, std::sync::atomic::Ordering::Release);
                                let _ = tx.send(ThemeAsyncResult::Error(format!(
                                    "{}: {e}",
                                    rc_ui_core::i18n::loc(
                                        "Failed to upload wallpaper to server",
                                        "Не удалось загрузить обои на сервер",
                                    )
                                )));
                                return;
                            }
                        }
                    }
                    Ok(_) => {
                        busy.store(false, std::sync::atomic::Ordering::Release);
                        let _ = tx.send(ThemeAsyncResult::Error(
                            rc_ui_core::i18n::loc(
                                "Wallpaper file exceeds 25 MB limit",
                                "Файл обоев превышает лимит 25 МБ",
                            )
                            .to_string(),
                        ));
                        return;
                    }
                    Err(e) => {
                        busy.store(false, std::sync::atomic::Ordering::Release);
                        let _ = tx.send(ThemeAsyncResult::Error(format!(
                            "{}: {e}",
                            rc_ui_core::i18n::loc(
                                "Failed to read wallpaper file",
                                "Не удалось прочитать файл обоев",
                            )
                        )));
                        return;
                    }
                }
            }
            let json = match portable.to_portable_json() {
                Ok(j) => j,
                Err(e) => {
                    busy.store(false, std::sync::atomic::Ordering::Release);
                    let _ = tx.send(ThemeAsyncResult::Error(e.to_string()));
                    return;
                }
            };
            match client
                .publish_theme(
                    &base_url,
                    &token,
                    &portable.preset_name,
                    &json,
                    portable.schema_version,
                    uploaded_asset_id.as_deref(),
                )
                .await
            {
                Ok(resp) => {
                    let _ = tx.send(ThemeAsyncResult::Published {
                        code: resp.code,
                        asset_id: uploaded_asset_id,
                    });
                }
                Err(e) => {
                    let _ = tx.send(ThemeAsyncResult::Error(format!(
                        "{}: {e}",
                        rc_ui_core::i18n::loc(
                            "Failed to save theme",
                            "Не удалось сохранить тему",
                        )
                    )));
                }
            }
            busy.store(false, std::sync::atomic::Ordering::Release);
        });
    }

    /// Imports either an offline share code (`NMBT1:`/`RC1:`/JSON) or a short server key (`THM-XXXXXX`).
    pub fn import_theme_from_input(&mut self, raw: &str) {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return;
        }
        // Offline share code or raw JSON.
        if trimmed.starts_with("NMBT1:")
            || trimmed.starts_with("RC1:")
            || trimmed.starts_with('{')
        {
            match rc_ui_core::theme::CustomStudioConfig::import_share_code(trimmed) {
                Ok(mut cfg) => {
                    cfg.use_custom_colors = true;
                    self.theme.mode = UiMode::CustomGlassStudio;
                    self.theme.studio = cfg;
                    self.save_theme();
                    self.theme_key_input.clear();
                    self.hub.push_toast_with_kind(
                        rc_ui_core::hub::ToastKind::Success,
                        rc_ui_core::i18n::loc("Theme applied", "Тема применена"),
                    );
                }
                Err(e) => {
                    self.hub.push_toast_with_kind(
                        rc_ui_core::hub::ToastKind::Error,
                        format!("{e}"),
                    );
                }
            }
            return;
        }

        // Server key lookup (`THM-XXXXXX` or bare 4-10 char key).
        let Some(code) = rc_ui_core::theme::normalize_theme_key(trimmed) else {
            self.hub.push_toast_with_kind(
                rc_ui_core::hub::ToastKind::Error,
                rc_ui_core::i18n::loc(
                    "Enter THM-... key or NMBT1:... code",
                    "Введите ключ THM-... или код NMBT1:...",
                ),
            );
            return;
        };
        if self.theme_busy.load(std::sync::atomic::Ordering::Acquire) {
            return;
        }
        let ws_url = self.hub.prefs.effective_jam_server_url();
        let Some(base_url) = rc_core::api_base_url_from_ws_url(&ws_url) else {
            self.hub.push_toast_with_kind(
                rc_ui_core::hub::ToastKind::Error,
                rc_ui_core::i18n::loc(
                    "Invalid Nimbus server URL",
                    "Некорректный адрес сервера Nimbus",
                ),
            );
            return;
        };
        let themes_dir = self.hub.api.storage().paths().themes_dir.clone();
        let client = self.hub.cloud_sync.clone();
        let tx = self.theme_async_tx.clone();
        let busy = Arc::clone(&self.theme_busy);
        busy.store(true, std::sync::atomic::Ordering::Release);
        self.hub.push_toast_with_kind(
            rc_ui_core::hub::ToastKind::Info,
            format!("{} {code}…", rc_ui_core::i18n::loc("Loading theme", "Загрузка темы")),
        );

        self.hub.rt.spawn(async move {
            let fetched = match client.fetch_shared_theme(&base_url, &code).await {
                Ok(p) => p,
                Err(e) => {
                    busy.store(false, std::sync::atomic::Ordering::Release);
                    let _ = tx.send(ThemeAsyncResult::Error(format!(
                        "{} {code}: {e}",
                        rc_ui_core::i18n::loc(
                            "Failed to load theme",
                            "Не удалось загрузить тему",
                        )
                    )));
                    return;
                }
            };
            let mut cfg = match rc_ui_core::theme::CustomStudioConfig::import_share_code(
                &fetched.theme_json,
            ) {
                Ok(c) => c,
                Err(e) => {
                    busy.store(false, std::sync::atomic::Ordering::Release);
                    let _ = tx.send(ThemeAsyncResult::Error(format!(
                        "{}: {e}",
                        rc_ui_core::i18n::loc("Corrupted theme", "Повреждённая тема")
                    )));
                    return;
                }
            };
            if let Some(asset_id) = fetched
                .wallpaper_asset_id
                .or_else(|| cfg.wallpaper.server_asset_id.clone())
            {
                let ext = cfg
                    .wallpaper
                    .asset_ext
                    .clone()
                    .unwrap_or_else(|| {
                        if cfg.wallpaper.kind == rc_ui_core::theme::WallpaperKind::VideoMp4 {
                            "mp4".to_string()
                        } else {
                            "png".to_string()
                        }
                    });
                let dest = crate::wallpaper::wallpapers_cache_dir(&themes_dir)
                    .join(format!("{asset_id}.{ext}"));
                if !dest.is_file()
                    && let Err(e) = client
                        .download_theme_asset_to_file(&base_url, &asset_id, &dest)
                        .await
                {
                    busy.store(false, std::sync::atomic::Ordering::Release);
                    let _ = tx.send(ThemeAsyncResult::Error(format!(
                        "{}: {e}",
                        rc_ui_core::i18n::loc(
                            "Theme received, but wallpaper failed to download",
                            "Тема получена, но обои не скачались",
                        )
                    )));
                    return;
                }
                cfg.wallpaper.sha256 = Some(asset_id.clone());
                cfg.wallpaper.server_asset_id = Some(asset_id);
                cfg.wallpaper.asset_ext = Some(ext);
                cfg.wallpaper.local_path = Some(dest.to_string_lossy().to_string());
            }
            cfg.use_custom_colors = true;
            let _ = tx.send(ThemeAsyncResult::Imported {
                code: fetched.code,
                config: Box::new(cfg),
            });
            busy.store(false, std::sync::atomic::Ordering::Release);
        });
    }

    /// Lets the user pick a local MP4 live wallpaper or static/animated image and caches it safely.
    pub fn pick_local_wallpaper(&mut self) {
        let Some(src) = rfd::FileDialog::new()
            .add_filter(
                rc_ui_core::i18n::loc(
                    "Wallpaper (MP4, PNG, JPG, WebP, GIF)",
                    "Обои (MP4, PNG, JPG, WebP, GIF)",
                ),
                &["mp4", "png", "jpg", "jpeg", "webp", "gif"],
            )
            .pick_file()
        else {
            return;
        };
        let themes_dir = self.hub.api.storage().paths().themes_dir.clone();
        match crate::wallpaper::import_wallpaper_file(&src, &themes_dir) {
            Ok((dest, hash, ext, kind)) => {
                self.theme.mode = UiMode::CustomGlassStudio;
                self.theme.studio.use_custom_colors = true;
                self.theme.studio.wallpaper.kind = kind;
                self.theme.studio.wallpaper.local_path = Some(dest.to_string_lossy().to_string());
                self.theme.studio.wallpaper.sha256 = Some(hash);
                self.theme.studio.wallpaper.asset_ext = Some(ext);
                self.theme.studio.wallpaper.server_asset_id = None;
                self.save_theme();
                self.hub.push_toast_with_kind(
                    rc_ui_core::hub::ToastKind::Success,
                    rc_ui_core::i18n::loc("Wallpaper applied", "Обои установлены"),
                );
            }
            Err(e) => {
                self.hub.push_toast_with_kind(
                    rc_ui_core::hub::ToastKind::Error,
                    format!("{e}"),
                );
            }
        }
    }

    pub fn reset_custom_theme(&mut self) {
        let is_light = self.theme.classic_variant == rc_ui_core::theme::ClassicVariant::Light;
        self.theme.studio = if is_light {
            rc_ui_core::theme::CustomStudioConfig::preset_new_light()
        } else {
            rc_ui_core::theme::CustomStudioConfig::preset_new_dark()
        };
        self.theme.studio.use_custom_colors = false;
        self.theme.mode = UiMode::CustomGlassStudio;
        self.wallpaper_player.clear();
        self.theme_last_exported_key = None;
        self.save_theme();
        self.hub.push_toast_with_kind(
            rc_ui_core::hub::ToastKind::Success,
            rc_ui_core::i18n::loc("Theme reset to default", "Тема сброшена"),
        );
    }

    /// Saves or updates a theme preset in local "My Themes" (`theme.saved_presets`).
    pub fn save_preset_to_my_themes(&mut self, mut cfg: rc_ui_core::theme::CustomStudioConfig) {
        cfg.sanitize();
        let name_trimmed = cfg.preset_name.trim();
        if name_trimmed.is_empty()
            || name_trimmed.eq_ignore_ascii_case("Dark")
            || name_trimmed.eq_ignore_ascii_case("Light")
        {
            let count = self
                .theme
                .saved_presets
                .iter()
                .filter(|p| p.preset_name != "Dark" && p.preset_name != "Light")
                .count();
            cfg.preset_name = format!("Custom {}", count + 1);
        }
        if let Some(pos) = self.theme.saved_presets.iter().position(|p| {
            (cfg.shared_key.is_some() && p.shared_key == cfg.shared_key)
                || p.preset_name.eq_ignore_ascii_case(&cfg.preset_name)
        }) {
            self.theme.saved_presets[pos] = cfg;
        } else {
            self.theme.saved_presets.push(cfg);
            if self.theme.saved_presets.len() > 40 {
                let first_custom = self
                    .theme
                    .saved_presets
                    .iter()
                    .position(|p| p.preset_name != "Dark" && p.preset_name != "Light");
                if let Some(idx) = first_custom {
                    self.theme.saved_presets.remove(idx);
                }
            }
        }
        self.save_theme();
    }

    pub fn apply_saved_theme(&mut self, mut cfg: rc_ui_core::theme::CustomStudioConfig) {
        cfg.sanitize();
        self.theme.mode = UiMode::CustomGlassStudio;
        if cfg.preset_name == "Light" {
            self.theme.classic_variant = rc_ui_core::theme::ClassicVariant::Light;
            cfg.is_light_base = true;
        } else if cfg.preset_name == "Dark" {
            self.theme.classic_variant = rc_ui_core::theme::ClassicVariant::Dark;
            cfg.is_light_base = false;
        } else {
            self.theme.classic_variant = if cfg.is_light_base {
                rc_ui_core::theme::ClassicVariant::Light
            } else {
                rc_ui_core::theme::ClassicVariant::Dark
            };
        }
        self.theme_last_exported_key = cfg.shared_key.clone();
        self.theme.studio = cfg;
        self.save_theme();
        self.hub.push_toast_with_kind(
            rc_ui_core::hub::ToastKind::Success,
            format!(
                "{}: {}",
                rc_ui_core::i18n::loc("Theme applied", "Тема применена"),
                self.theme.studio.preset_name
            ),
        );
    }

    pub fn delete_saved_theme(&mut self, idx: usize) {
        if let Some(p) = self.theme.saved_presets.get(idx)
            && matches!(p.preset_name.as_str(), "Dark" | "Light" | "New Dark" | "New Light")
        {
            return;
        }
        if idx < self.theme.saved_presets.len() {
            self.theme.saved_presets.remove(idx);
            self.save_theme();
        }
    }

    pub fn copy_theme_share_link(&mut self, code: &str, cx: &mut Context<Self>) {
        let Some(norm) = rc_ui_core::theme::normalize_theme_key(code) else {
            return;
        };
        let link = format!("nimbus://theme?code={norm}");
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(link.clone()));
        self.hub.push_toast_with_kind(
            rc_ui_core::hub::ToastKind::Success,
            format!(
                "{} {link}",
                rc_ui_core::i18n::loc("Share link copied:", "Ссылка скопирована:")
            ),
        );
    }

    pub fn save_wave_filter(&mut self) {
        if self.hub.jam_is_guest() {
            self.notify_guest_wave_blocked();
            return;
        }
        let st = self.hub.api.storage();
        let wf = self.wave_filter;
        self.audio.set_wave_filter(wf);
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

    pub fn set_season_mode(&mut self, mode: SeasonMode) {
        if self.season_mode == mode {
            return;
        }
        self.season_mode = mode;
        self.season_state.refresh_date();
        let st = self.hub.api.storage();
        let tag = mode.storage_tag().to_string();
        self.hub.rt.spawn_blocking(move || {
            let _ = st.set_json(SEASON_MODE_STORAGE_KEY, &tag);
        });
    }

    #[inline]
    pub fn active_season(&self) -> ActiveSeason {
        self.season_state.cached_active_season(self.season_mode)
    }

    pub fn trigger_like(&mut self, tr: &rc_core::Track) {
        let was_liked = self.hub.liked_ids.contains(&tr.id);
        self.hub.toggle_like(tr);
        if !was_liked {
            self.like_pulse_at = Some(Instant::now());
        }
    }

    pub fn save_dsp_config(&self, cfg: rc_audio::DspConfig) {
        let st = self.hub.api.storage();
        self.hub.rt.spawn_blocking(move || {
            let _ = st.set_json("dsp_config", &cfg);
        });
    }

    pub fn set_hovered_cover_url(&mut self, url: &str) {
        if let Some(acc) = self.images.accent_for_url(url) {
            self.hovered_cover_accent = Some([acc[0], acc[1], acc[2]]);
        }
    }

    pub fn clear_hovered_cover(&mut self) {
        self.hovered_cover_accent = None;
    }

    pub fn ensure_stats_loaded(&mut self, force: bool) {
        let sc_dirty = SC_STATS_NEEDS_RELOAD.swap(false, std::sync::atomic::Ordering::AcqRel);
        if !force && !sc_dirty && self.stats_loaded_period == Some(self.stats_period) {
            return;
        }
        if self
            .stats_loading
            .swap(true, std::sync::atomic::Ordering::AcqRel)
        {
            return;
        }
        self.stats_loaded_period = Some(self.stats_period);
        let period = self.stats_period;
        let user_display_name = match &self.hub.auth {
            AuthPhase::Authenticated(m) => m.display_name().to_string(),
            _ => String::new(),
        };
        let st = self.hub.api.storage();
        let liked_len = self.hub.liked_ids.len();
        let mut fallback_meta: HashMap<u64, (String, String, Option<String>)> = HashMap::new();
        let mut artist_art_fallback: HashMap<String, (Option<String>, u64)> = HashMap::new();
        let mut artist_avatar_map: HashMap<String, String> = HashMap::new();
        type TrackTasteMeta = (Option<String>, Option<String>, Option<i32>);
        let mut track_taste_meta: HashMap<u64, TrackTasteMeta> = HashMap::new();
        let parse_release_year = |raw: Option<&str>| -> Option<i32> {
            let s = raw?.trim();
            if s.len() < 4 {
                return None;
            }
            let y: i32 = s.get(..4)?.parse().ok()?;
            let cur_y = chrono::Datelike::year(&chrono::Local::now());
            (1950..=cur_y + 1).contains(&y).then_some(y)
        };
        let is_real_avatar = |u: &str| -> bool {
            let s = u.trim();
            !s.is_empty() && !s.contains("default_avatar")
        };
        for user in self
            .hub
            .social
            .followings
            .iter()
            .chain(self.hub.social.followers.iter())
            .chain(self.hub.social.mutual_friends.iter())
        {
            if let Some(av) = user.avatar_hq().filter(|s| is_real_avatar(s)) {
                artist_avatar_map
                    .entry(user.display_name().trim().to_lowercase())
                    .or_insert_with(|| av.clone());
                let uname = user.username.trim().to_lowercase();
                if !uname.is_empty() {
                    artist_avatar_map.entry(uname).or_insert(av);
                }
            }
        }
        for t in self
            .hub
            .likes
            .iter()
            .chain(self.hub.history.iter())
            .chain(self.hub.offline.iter().map(|o| &o.track))
        {
            let title = t.title.trim();
            let artist = t.user.display_name().trim();
            let art = t.best_artwork_url();
            if !title.is_empty() && title != "—" {
                fallback_meta.entry(t.id).or_insert_with(|| {
                    (title.to_string(), artist.to_string(), art.clone())
                });
            }
            if !artist.is_empty() && art.is_some() {
                artist_art_fallback
                    .entry(artist.to_lowercase())
                    .or_insert_with(|| (art, t.id));
            }
            if !artist.is_empty()
                && let Some(av) = t.user.avatar_hq().filter(|s| is_real_avatar(s))
            {
                artist_avatar_map
                    .entry(artist.to_lowercase())
                    .or_insert(av);
            }
            let g = t.genre.clone().filter(|s| !s.trim().is_empty());
            let tags = t.tag_list.clone().filter(|s| !s.trim().is_empty());
            let yr = parse_release_year(t.created_at.as_deref());
            if g.is_some() || tags.is_some() || yr.is_some() {
                track_taste_meta
                    .entry(t.id)
                    .and_modify(|e| {
                        if e.0.is_none() { e.0 = g.clone(); }
                        if e.1.is_none() { e.1 = tags.clone(); }
                        if e.2.is_none() { e.2 = yr; }
                    })
                    .or_insert((g, tags, yr));
            }
        }
        // Also harvest metadata from cached user playlists (broadens genre/year coverage!)
        for pl in &self.hub.playlists {
            for t in &pl.tracks {
                let g = t.genre.clone().filter(|s| !s.trim().is_empty());
                let tags = t.tag_list.clone().filter(|s| !s.trim().is_empty());
                let yr = parse_release_year(t.created_at.as_deref());
                if g.is_some() || tags.is_some() || yr.is_some() {
                    track_taste_meta
                        .entry(t.id)
                        .and_modify(|e| {
                            if e.0.is_none() { e.0 = g.clone(); }
                            if e.1.is_none() { e.1 = tags.clone(); }
                            if e.2.is_none() { e.2 = yr; }
                        })
                        .or_insert((g, tags, yr));
                }
            }
        }
        let out_arc = Arc::clone(&self.stats_data);
        let loading_flag = Arc::clone(&self.stats_loading);
        let rt = self.hub.rt.clone();
        // Throttled background sync of SoundCloud `/me/play-history/tracks` (max once per 10 min)
        // merged cleanly into local SQLite with `source = 'soundcloud'`, deduped ±90s against Nimbus plays.
        {
            static LAST_SC_SYNC: std::sync::atomic::AtomicI64 =
                std::sync::atomic::AtomicI64::new(0);
            let now_s = chrono::Utc::now().timestamp();
            let prev = LAST_SC_SYNC.load(std::sync::atomic::Ordering::Relaxed);
            if matches!(self.hub.auth, AuthPhase::Authenticated(_)) && now_s - prev >= 600 {
                LAST_SC_SYNC.store(now_s, std::sync::atomic::Ordering::Relaxed);
                let api_sc = self.hub.api.clone();
                let st_sc = st.clone();
                let rt_sc = rt.clone();
                rt_sc.spawn(async move {
                    if let Ok(events) = api_sc.get_play_history_events(300).await
                        && !events.is_empty()
                    {
                        let st_m = st_sc.clone();
                        let added = tokio::task::spawn_blocking(move || {
                            st_m.merge_remote_plays(&events).unwrap_or(0)
                        })
                        .await
                        .unwrap_or(0);
                        if added > 0 {
                            SC_STATS_NEEDS_RELOAD.store(true, std::sync::atomic::Ordering::Release);
                        }
                    }
                });
            }
        }
        rt.spawn_blocking(move || {
            let now_ts = chrono::Utc::now().timestamp();
            let cutoff: i64 = match period {
                1 => now_ts - 86_400,
                2 => now_ts - 7 * 86_400,
                3 => now_ts - 30 * 86_400,
                4 => now_ts - 365 * 86_400,
                _ => i64::MIN,
            };
            let is_broken_title = |s: &str| -> bool {
                let t = s.trim();
                t.is_empty() || t == "—" || t == "-" || t == "–"
            };
            let is_generic_artist = |s: &str| -> bool {
                let a = s.trim();
                a.is_empty()
                    || a == "—"
                    || a == "-"
                    || a.eq_ignore_ascii_case("soundcloud user")
                    || a.eq_ignore_ascii_case("unknown")
            };

            let raw_history: Vec<_> = st
                .list_play_history()
                .into_iter()
                .filter(|r| r.started_at >= cutoff && r.listened_ms >= 3_000)
                .collect();

            let mut history = Vec::with_capacity(raw_history.len());
            for mut r in raw_history {
                if (is_broken_title(&r.title)
                    || is_generic_artist(&r.artist)
                    || r.artwork_url.as_deref().is_none_or(|s| s.trim().is_empty()))
                    && let Some((fb_title, fb_artist, fb_art)) = fallback_meta.get(&r.track_id)
                {
                    if is_broken_title(&r.title) {
                        r.title = fb_title.clone();
                    }
                    if is_generic_artist(&r.artist) && !is_generic_artist(fb_artist) {
                        r.artist = fb_artist.clone();
                    }
                    if r.artwork_url.as_deref().is_none_or(|s| s.trim().is_empty()) {
                        r.artwork_url = fb_art.clone();
                    }
                }
                // Drop genuinely broken rows with no usable title (e.g. "— SoundCloud User")
                if is_broken_title(&r.title) {
                    continue;
                }
                history.push(r);
            }

            let total_plays = history.len() as u64;
            let unique_tracks: std::collections::HashSet<u64> =
                history.iter().map(|r| r.track_id).collect();
            let total_ms = history.iter().map(|r| r.listened_ms).sum::<u64>();
            let total_hours = total_ms as f64 / 3_600_000.0;
            let total_minutes = total_ms / 60_000;

            let first_track = history
                .iter()
                .filter(|r| r.started_at > 0)
                .min_by_key(|r| r.started_at)
                .map(|r| {
                    (
                        r.track_id,
                        r.title.clone(),
                        r.artist.clone(),
                        r.artwork_url.clone(),
                        r.started_at,
                    )
                });

            let mut artist_map: HashMap<String, (u64, u64, Option<String>, u64)> = HashMap::new();
            let mut artist_track_sets: HashMap<String, std::collections::HashSet<u64>> = HashMap::new();
            let mut track_map: HashMap<u64, CachedStatsTrack> = HashMap::new();
            let mut hour_counts = [0u64; 24];
            let mut weekday_counts = [0u64; 7];
            let mut month_counts = [0u64; 12];
            let mut day_counts: HashMap<i64, (i64, u64, u64)> = HashMap::new();
            let mut hour_tracks: HashMap<(usize, u64), CachedStatsTrack> = HashMap::new();
            let mut month_tracks: HashMap<(usize, u64), CachedStatsTrack> = HashMap::new();
            let mut day_set: std::collections::BTreeSet<i64> = std::collections::BTreeSet::new();
            let mut timestamps: Vec<i64> = Vec::with_capacity(history.len());
            let mut night_count = 0u64;

            for r in &history {
                let secs = r.listened_ms / 1_000;
                if !is_generic_artist(&r.artist) {
                    let a = artist_map
                        .entry(r.artist.clone())
                        .or_insert_with(|| (0, 0, None, r.track_id));
                    a.0 += 1;
                    a.1 += secs;
                    if a.2.is_none() && r.artwork_url.as_deref().is_some_and(|u| !u.trim().is_empty()) {
                        a.2 = r.artwork_url.clone();
                        a.3 = r.track_id;
                    }
                    artist_track_sets
                        .entry(r.artist.clone())
                        .or_default()
                        .insert(r.track_id);
                }
                let t = track_map.entry(r.track_id).or_insert_with(|| CachedStatsTrack {
                    track_id: r.track_id,
                    title: r.title.clone(),
                    artist: r.artist.clone(),
                    artwork_url: r.artwork_url.clone(),
                    plays: 0,
                    secs: 0,
                });
                t.plays += 1;
                t.secs += secs;
                if t.artwork_url.as_deref().is_none_or(|u| u.trim().is_empty())
                    && r.artwork_url.as_deref().is_some_and(|u| !u.trim().is_empty())
                {
                    t.artwork_url = r.artwork_url.clone();
                }

                if r.started_at > 0 {
                    timestamps.push(r.started_at);
                    let dt_opt = chrono::TimeZone::timestamp_opt(&chrono::Local, r.started_at, 0).single();
                    let h = dt_opt
                        .map(|dt| chrono::Timelike::hour(&dt) as usize)
                        .unwrap_or_else(|| ((r.started_at as u64 / 3600) % 24) as usize);
                    hour_counts[h] += 1;
                    if h >= 21 || h <= 5 {
                        night_count += 1;
                    }
                    let ht = hour_tracks.entry((h, r.track_id)).or_insert_with(|| CachedStatsTrack {
                        track_id: r.track_id,
                        title: r.title.clone(),
                        artist: r.artist.clone(),
                        artwork_url: r.artwork_url.clone(),
                        plays: 0,
                        secs: 0,
                    });
                    ht.plays += 1;
                    ht.secs += secs;

                    if let Some(dt) = dt_opt {
                        let wd = chrono::Datelike::weekday(&dt).num_days_from_monday() as usize;
                        weekday_counts[wd.min(6)] += 1;
                        let mo = chrono::Datelike::month0(&dt) as usize;
                        month_counts[mo.min(11)] += 1;
                        let mt = month_tracks.entry((mo.min(11), r.track_id)).or_insert_with(|| CachedStatsTrack {
                            track_id: r.track_id,
                            title: r.title.clone(),
                            artist: r.artist.clone(),
                            artwork_url: r.artwork_url.clone(),
                            plays: 0,
                            secs: 0,
                        });
                        mt.plays += 1;
                        mt.secs += secs;
                    }

                    let day_key = dt_opt
                        .map(|dt| chrono::Datelike::num_days_from_ce(&dt.date_naive()) as i64)
                        .unwrap_or(r.started_at / 86_400);
                    day_set.insert(day_key);
                    let dc = day_counts.entry(day_key).or_insert((r.started_at, 0, 0));
                    dc.1 += 1;
                    dc.2 += secs;
                }
            }

            timestamps.sort_unstable();
            let mut longest_session_tracks = if timestamps.is_empty() { 0u32 } else { 1u32 };
            let mut cur_session = 1u32;
            for pair in timestamps.windows(2) {
                if pair[1] - pair[0] <= 45 * 60 {
                    cur_session += 1;
                } else {
                    cur_session = 1;
                }
                longest_session_tracks = longest_session_tracks.max(cur_session);
            }

            let active_days = day_set.len() as u32;
            let unique_artists = artist_map.len();
            let avg_listen_secs = (total_ms / 1_000) / total_plays.max(1);
            let total_replays = total_plays.saturating_sub(unique_tracks.len() as u64);

            let mut top_artists_rich: Vec<CachedStatsArtist> = artist_map
                .into_iter()
                .map(|(k, (c, secs, art, tid))| {
                    let key_l = k.to_lowercase();
                    let (final_art, final_tid) = if let Some(av) = artist_avatar_map.get(&key_l) {
                        (Some(av.clone()), tid)
                    } else if art.is_some() {
                        (art, tid)
                    } else if let Some((fb_art, fb_tid)) = artist_art_fallback.get(&key_l) {
                        (fb_art.clone(), *fb_tid)
                    } else {
                        (None, tid)
                    };
                    CachedStatsArtist {
                        artist: k,
                        artwork_url: final_art,
                        top_track_id: final_tid,
                        plays: c,
                        secs,
                    }
                })
                .collect();
            top_artists_rich.sort_by(|a, b| {
                b.plays
                    .cmp(&a.plays)
                    .then_with(|| b.secs.cmp(&a.secs))
                    .then_with(|| a.artist.to_lowercase().cmp(&b.artist.to_lowercase()))
            });

            let mut top_tracks_rich: Vec<CachedStatsTrack> = track_map.into_values().collect();
            top_tracks_rich.sort_by(|a, b| {
                b.plays
                    .cmp(&a.plays)
                    .then_with(|| b.secs.cmp(&a.secs))
                    .then_with(|| a.title.to_lowercase().cmp(&b.title.to_lowercase()))
            });

            let mut streak_days = 0u32;
            let mut cur_streak = 0u32;
            let mut prev_day: Option<i64> = None;
            for d in day_set {
                if prev_day.is_some_and(|p| d == p + 1) {
                    cur_streak += 1;
                } else {
                    cur_streak = 1;
                }
                streak_days = streak_days.max(cur_streak);
                prev_day = Some(d);
            }

            let peak_hour = hour_counts
                .iter()
                .enumerate()
                .max_by_key(|(_, c)| *c)
                .map(|(h, _)| h as u32)
                .unwrap_or(20);
            let peak_weekday = weekday_counts
                .iter()
                .enumerate()
                .max_by_key(|(_, c)| *c)
                .map(|(d, _)| d)
                .unwrap_or(4);
            let peak_month = month_counts
                .iter()
                .enumerate()
                .max_by_key(|(_, c)| *c)
                .map(|(m, _)| m)
                .unwrap_or(11);
            let peak_day = day_counts
                .into_values()
                .max_by_key(|&(_, plays, secs)| (plays, secs));
            let peak_hour_track = hour_tracks
                .into_iter()
                .filter(|((h, _), _)| *h == peak_hour as usize)
                .map(|(_, tr)| tr)
                .max_by_key(|tr| (tr.plays, tr.secs));
            let peak_month_top_track = month_tracks
                .into_iter()
                .filter(|((m, _), _)| *m == peak_month)
                .map(|(_, tr)| tr)
                .max_by_key(|tr| (tr.plays, tr.secs));
            let top_artist_track_count = top_artists_rich
                .first()
                .and_then(|a| artist_track_sets.get(&a.artist))
                .map(|s| s.len())
                .unwrap_or(0);

            let max_cnt = top_artists_rich.first().map(|a| a.plays).unwrap_or(1).max(1) as f32;
            let top_artist_share = (max_cnt / (total_plays.max(1) as f32)).clamp(0.0, 1.0);
            let variety_ratio =
                ((unique_tracks.len() as f32) / (total_plays.max(1) as f32)).clamp(0.0, 1.0);
            let night_ratio = (night_count as f32 / (total_plays.max(1) as f32)).clamp(0.0, 1.0);

            // Real Genre / Style, Music Eras, and Listening Age from SoundCloud track metadata
            let normalize_genre = |raw: &str| -> Option<&'static str> {
                let g = raw.trim().to_lowercase();
                if g.is_empty() || g == "none" || g == "other" || g == "audio" || g == "music" {
                    return None;
                }
                if g.contains("hyperpop") || g.contains("glitch") || g.contains("digicore") {
                    Some("Hyperpop")
                } else if g.contains("phonk") || g.contains("drift") || g.contains("memphis") {
                    Some("Phonk")
                } else if g.contains("rage") || g.contains("plugg") || g.contains("opium") {
                    Some("Rage / Plugg")
                } else if g.contains("cloud rap") || g.contains("cloud") {
                    Some("Cloud Rap")
                } else if g.contains("trap") {
                    Some("Trap")
                } else if g.contains("drill") {
                    Some("Drill")
                } else if g.contains("hip-hop") || g.contains("hip hop") || g.contains("rap") || g.contains("рэп") || g.contains("хип") {
                    Some("Hip-Hop & Rap")
                } else if g.contains("dnb") || g.contains("drum & bass") || g.contains("drum and bass") || g.contains("jungle") {
                    Some("Drum & Bass")
                } else if g.contains("house") || g.contains("deep house") || g.contains("garage") {
                    Some("House / Garage")
                } else if g.contains("techno") || g.contains("trance") || g.contains("hardstyle") {
                    Some("Techno / Club")
                } else if g.contains("ambient") || g.contains("lo-fi") || g.contains("lofi") || g.contains("chill") {
                    Some("Lo-Fi / Ambient")
                } else if g.contains("electro") || g.contains("synth") || g.contains("edm") || g.contains("dance") {
                    Some("Electronic")
                } else if g.contains("r&b") || g.contains("rnb") || g.contains("soul") {
                    Some("R&B / Soul")
                } else if g.contains("post-punk") || g.contains("post punk") || g.contains("пост-панк") {
                    Some("Post-Punk")
                } else if g.contains("punk") || g.contains("metal") || g.contains("grunge") {
                    Some("Punk / Metal")
                } else if g.contains("indie") || g.contains("alt") || g.contains("инди") {
                    Some("Indie / Alt")
                } else if g.contains("rock") || g.contains("рок") {
                    Some("Rock")
                } else if g.contains("pop") || g.contains("поп") {
                    Some("Pop")
                } else {
                    None
                }
            };
            let title_case_fallback = |raw: &str| -> String {
                let t = raw.trim();
                let mut cs = t.chars();
                match cs.next() {
                    Some(c) => format!("{}{}", c.to_uppercase(), cs.as_str()),
                    None => String::new(),
                }
            };
            let cur_year = chrono::Datelike::year(&chrono::Local::now());
            let mut genre_counts: HashMap<String, u64> = HashMap::new();
            let mut era_buckets = [0u64; 4]; // [2020s, 2010s, 2000s, 90s-]
            let mut year_counts: HashMap<i32, u64> = HashMap::new();
            let mut weighted_year_sum = 0.0_f64;
            let mut weighted_year_n = 0.0_f64;

            for r in &history {
                let Some((g_opt, tags_opt, yr_opt)) = track_taste_meta.get(&r.track_id) else {
                    continue;
                };
                // Weight by listening count (1 per play)
                if let Some(g_raw) = g_opt.as_deref() {
                    if let Some(norm) = normalize_genre(g_raw) {
                        *genre_counts.entry(norm.to_string()).or_insert(0) += 1;
                    } else if g_raw.trim().len() >= 2 && g_raw.trim().len() <= 24 {
                        let clean = title_case_fallback(g_raw);
                        if !clean.is_empty()
                            && !clean.eq_ignore_ascii_case("other")
                            && !clean.eq_ignore_ascii_case("none")
                        {
                            *genre_counts.entry(clean).or_insert(0) += 1;
                        }
                    }
                } else if let Some(tags) = tags_opt.as_deref()
                    && let Some(norm) = normalize_genre(tags)
                {
                    *genre_counts.entry(norm.to_string()).or_insert(0) += 1;
                }
                if let Some(yr) = *yr_opt {
                    let b = if yr >= 2020 {
                        0
                    } else if yr >= 2010 {
                        1
                    } else if yr >= 2000 {
                        2
                    } else {
                        3
                    };
                    era_buckets[b] += 1;
                    *year_counts.entry(yr).or_insert(0) += 1;
                    weighted_year_sum += yr as f64;
                    weighted_year_n += 1.0;
                }
            }
            // Fallback to whole likes/history metadata if play_history had sparse IDs
            if genre_counts.is_empty() {
                for (g_opt, tags_opt, _) in track_taste_meta.values() {
                    if let Some(g_raw) = g_opt.as_deref() {
                        if let Some(norm) = normalize_genre(g_raw) {
                            *genre_counts.entry(norm.to_string()).or_insert(0) += 1;
                        }
                    } else if let Some(tags) = tags_opt.as_deref()
                        && let Some(norm) = normalize_genre(tags)
                    {
                        *genre_counts.entry(norm.to_string()).or_insert(0) += 1;
                    }
                }
            }
            if era_buckets.iter().sum::<u64>() == 0 {
                for (_, _, yr_opt) in track_taste_meta.values() {
                    if let Some(yr) = *yr_opt {
                        let b = if yr >= 2020 { 0 } else if yr >= 2010 { 1 } else if yr >= 2000 { 2 } else { 3 };
                        era_buckets[b] += 1;
                        *year_counts.entry(yr).or_insert(0) += 1;
                        weighted_year_sum += yr as f64;
                        weighted_year_n += 1.0;
                    }
                }
            }
            let mut top_genres: Vec<(String, u64)> = genre_counts.into_iter().collect();
            top_genres.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
            let genre_total: u64 = top_genres.iter().map(|(_, c)| *c).sum();
            let top_genre = top_genres
                .first()
                .map(|(n, _)| n.clone())
                .unwrap_or_else(|| loc("New Wave", "Новая волна").to_string());
            top_genres.truncate(4);

            let era_total: u64 = era_buckets.iter().sum();
            let peak_release_year = year_counts
                .into_iter()
                .max_by_key(|(yr, c)| (*c, *yr))
                .map(|(yr, _)| yr)
                .unwrap_or(cur_year);
            let avg_release_year = if weighted_year_n > 0.0 {
                weighted_year_sum / weighted_year_n
            } else {
                cur_year as f64 - 1.5
            };
            let music_age_gap = ((cur_year as f64) - avg_release_year).clamp(0.0, 45.0);
            // Listening Age calibrated like Spotify Wrapped 2025: reflects release-year taste + late-night habit
            let raw_age = 17.5 + music_age_gap * 1.15 + if night_ratio > 0.45 { 1.0 } else { 0.0 }
                - if variety_ratio > 0.78 { 1.0 } else { 0.0 };
            let listening_age = raw_age.round().clamp(16.0, 68.0) as u32;
            let (listening_age_label, listening_age_note) = match listening_age {
                0..=21 => (
                    loc("New School", "Новая школа").to_string(),
                    loc(
                        "Catching fresh drops faster than the algorithms.",
                        "Ловишь свежие дропы быстрее алгоритмов.",
                    )
                    .to_string(),
                ),
                22..=26 => (
                    loc("Streaming Era", "Эпоха стриминга").to_string(),
                    loc(
                        "Recent releases and hits from the last few years are your core.",
                        "Свежие релизы и хиты последних лет - твоя база.",
                    )
                    .to_string(),
                ),
                27..=32 => (
                    loc("SoundCloud Golden Era", "Золотая эра SoundCloud").to_string(),
                    loc(
                        "The warmest balance of the new wave and 2010s classics.",
                        "Самый тёплый баланс новой волны и классики 2010-х.",
                    )
                    .to_string(),
                ),
                33..=40 => (
                    loc("2010s Classics", "Классика десятых").to_string(),
                    loc(
                        "You know the value of tracks that stood the test of time.",
                        "Ты знаешь цену трекам, которые выдержали время.",
                    )
                    .to_string(),
                ),
                41..=52 => (
                    loc("2000s DNA", "ДНК нулевых").to_string(),
                    loc(
                        "Seasoned taste — timeless sound from past eras.",
                        "Вкус с выдержкой - проверенный звук прошлых эпох.",
                    )
                    .to_string(),
                ),
                _ => (
                    loc("Old School", "Старая школа").to_string(),
                    loc(
                        "Rare depth: timeless classics live in your playlists.",
                        "Редкая глубина: в плейлистах живёт вечная классика.",
                    )
                    .to_string(),
                ),
            };

            *out_arc.lock() = Some(CachedStatsSummary {
                total_plays,
                unique_tracks: unique_tracks.len(),
                unique_artists,
                total_hours,
                total_minutes,
                active_days,
                streak_days,
                peak_hour,
                peak_weekday,
                peak_month,
                peak_day,
                longest_session_tracks,
                avg_listen_secs,
                top_artist_track_count,
                likes_count: liked_len,
                total_replays,
                hour_counts,
                weekday_counts,
                month_counts,
                night_ratio,
                top_artist_share,
                variety_ratio,
                first_track,
                peak_hour_track,
                peak_month_top_track,
                user_display_name,
                top_artists_rich,
                top_tracks_rich,
                top_genre,
                top_genres,
                genre_total,
                era_buckets,
                era_total,
                peak_release_year,
                listening_age,
                listening_age_label,
                listening_age_note,
            });
            loading_flag.store(false, std::sync::atomic::Ordering::Release);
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
        self.island_sync_cache.lock().enabled = self.island_enabled;
        self.island_state.lock().enabled = self.island_enabled;
        wake_island_thread();
    }

    /// Processes global `Ctrl+Alt+L` like hotkey presses even when the main window is minimized
    /// or occluded by a fullscreen game, and pops a brief Dynamic Island confirmation.
    pub fn process_global_hotkey_likes(&mut self, _cx: &mut Context<Self>) -> bool {
        let count = self.hotkey_like_pending.swap(0, Ordering::AcqRel);
        if count == 0 {
            return false;
        }
        if !self.hub.prefs.hotkey_like_enabled {
            return false;
        }
        if let Some(tr) = self.audio.current_track() {
            let was_liked = self.hub.liked_ids.contains(&tr.id);
            self.trigger_like(&tr);
            let now_liked = !was_liked;
            self.island_sync_cache.lock().liked_ids = self.hub.liked_ids.clone();
            self.ensure_island_window();
            {
                let mut st = self.island_state.lock();
                st.is_liked = now_liked;
                st.notif_seq = st.notif_seq.wrapping_add(1);
                st.notif_is_error = false;
                st.notif_kind = crate::island::IslandNotifKind::Track;
                st.notif_can_retry_like = false;
                st.notif_title = tr.title.clone();
                st.notif_sub = if now_liked {
                    loc("Added to Likes", "Добавлено в лайки").into()
                } else {
                    loc("Removed from Likes", "Убрано из лайков").into()
                };
            }
            wake_island_thread();
            true
        } else {
            false
        }
    }

    fn sync_background_flags(&mut self) {
        let prev_hk = self
            .hotkey_like_enabled_atomic
            .swap(self.hub.prefs.hotkey_like_enabled, Ordering::AcqRel);
        if prev_hk != self.hub.prefs.hotkey_like_enabled {
            #[cfg(target_os = "windows")]
            {
                let tid = self.hotkey_like_thread_id.load(Ordering::Acquire);
                if tid != 0 {
                    unsafe {
                        windows_sys::Win32::UI::WindowsAndMessaging::PostThreadMessageW(
                            tid,
                            WM_HOTKEY_SYNC,
                            0,
                            0,
                        );
                    }
                }
            }
        }
        let desired_gm_u8 = game_mode_to_u8(self.hub.prefs.game_mode);
        let prev_gm_u8 = self
            .game_mode_setting_atomic
            .swap(desired_gm_u8, Ordering::AcqRel);
        if prev_gm_u8 != desired_gm_u8 {
            {
                let mut g = self.game_mode_wake.0.lock();
                *g = desired_gm_u8;
                self.game_mode_wake.1.notify_one();
            }
            let immediate = match self.hub.prefs.game_mode {
                GameMode::AlwaysOn => true,
                GameMode::Off => false,
                GameMode::AutoFullscreen => rc_ui_core::win_sys::is_fullscreen_game_active(),
            };
            self.game_mode_active_atomic.store(immediate, Ordering::Release);
        }
        let active = self.game_mode_active_atomic.load(Ordering::Acquire);
        if active != self.game_mode_active {
            self.game_mode_active = active;
            self.audio.set_game_mode(active);
            crate::views::settings::set_game_mode_active(active);
        }
    }

    fn ensure_island_window(&mut self) {
        if self.island_spawned {
            return;
        }
        self.island_spawned = true;
        ensure_island_thread(self.island_state.clone(), self.audio.clone());
    }

    pub fn open_track_context_menu(&mut self, track: rc_core::Track, pos: gpui::Point<gpui::Pixels>) {
        self.open_context_menu(ContextMenuKind::Track(track), pos);
    }

    pub fn open_playlist_context_menu(&mut self, playlist: rc_core::Playlist, pos: gpui::Point<gpui::Pixels>) {
        self.open_context_menu(ContextMenuKind::Playlist(playlist), pos);
    }

    pub fn open_jam_member_context_menu(
        &mut self,
        member: rc_core::JamMember,
        room_code: String,
        pos: gpui::Point<gpui::Pixels>,
    ) {
        self.open_context_menu(ContextMenuKind::JamMember { member, room_code }, pos);
    }

    fn open_context_menu(&mut self, kind: ContextMenuKind, pos: gpui::Point<gpui::Pixels>) {
        self.context_menu_closing = None;
        self.context_menu = Some(AppContextMenu {
            kind,
            pos: [f32::from(pos.x), f32::from(pos.y)],
        });
        if self.hub.prefs.animations_enabled {
            self.context_menu_raw = 0.0;
            self.context_menu_anim = 0.0;
        } else {
            self.context_menu_raw = 1.0;
            self.context_menu_anim = 1.0;
        }
    }

    pub fn close_context_menu(&mut self) {
        if let Some(menu) = self.context_menu.take() {
            if self.hub.prefs.animations_enabled && self.context_menu_raw > 0.02 {
                self.context_menu_closing = Some(menu);
            } else {
                self.context_menu_closing = None;
                self.context_menu_raw = 0.0;
                self.context_menu_anim = 0.0;
            }
        }
    }

    pub fn focus_text_field(&mut self, field: ActiveTextField) {
        self.active_field = field;
        match field {
            ActiveTextField::Search => {
                self.text_edits.focus_at_end(field, &self.hub.search_query);
            }
            ActiveTextField::AuthToken => {
                self.text_edits.focus_at_end(field, &self.hub.token_input);
            }
            ActiveTextField::ProxyUrl => {
                self.text_edits
                    .focus_at_end(field, &self.hub.net_draft.upstream_proxy);
            }
            ActiveTextField::RelayUrl => {
                self.text_edits
                    .focus_at_end(field, &self.hub.net_draft.api_relay_base);
            }
            ActiveTextField::NewPlaylistTitle => {
                self.text_edits
                    .focus_at_end(field, &self.hub.new_playlist_title);
            }
            ActiveTextField::LikesFilter => {
                self.text_edits
                    .focus_at_end(field, &self.hub.likes_filter_query);
            }
            ActiveTextField::PlaylistFilter => {
                self.text_edits
                    .focus_at_end(field, &self.hub.playlist_filter_query);
            }
            ActiveTextField::CommentDraft => {
                self.text_edits.focus_at_end(field, &self.hub.comment_draft);
            }
            ActiveTextField::ImportUrl => {
                self.text_edits
                    .focus_at_end(field, &self.hub.import_playlist_url);
            }
            ActiveTextField::ImportName => {
                self.text_edits.focus_at_end(field, &self.hub.import_name);
            }
            ActiveTextField::CommandPalette => {
                self.text_edits
                    .focus_at_end(field, &self.command_palette_query);
            }
            ActiveTextField::LyricsManualQuery => {
                self.text_edits
                    .focus_at_end(field, &self.lyrics_manual_query);
            }
            ActiveTextField::WaveBlockTag => {
                self.text_edits
                    .focus_at_end(field, &self.wave_block_tag_input);
            }
            ActiveTextField::JamCode => {
                self.text_edits.focus_at_end(field, &self.hub.jam_code_input);
            }
            ActiveTextField::JamServerUrl => {
                self.text_edits
                    .focus_at_end(field, &self.hub.jam_server_url_draft);
            }
            ActiveTextField::ThemeKeyInput => {
                self.text_edits.focus_at_end(field, &self.theme_key_input);
            }
            ActiveTextField::None => {}
        }
    }

    pub fn copy_playlist_link(&mut self, playlist: &rc_core::Playlist, cx: &mut Context<Self>) {
        if let Some(ref url) = playlist.permalink_url
            && !url.is_empty()
        {
            cx.write_to_clipboard(gpui::ClipboardItem::new_string(url.clone()));
            self.hub.push_toast_with_kind(
                rc_ui_core::hub::ToastKind::Success,
                rc_ui_core::i18n::loc("Link copied", "Ссылка скопирована"),
            );
            return;
        }
        self.hub.push_toast(rc_ui_core::i18n::loc(
            "Link unavailable",
            "Ссылка недоступна",
        ));
    }

    pub fn copy_track_link(&mut self, track: &rc_core::Track, cx: &mut Context<Self>) {
        let url = track
            .permalink_url
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| format!("https://soundcloud.com/tracks/{}", track.id));
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(url));
        self.hub.push_toast_with_kind(
            rc_ui_core::hub::ToastKind::Success,
            loc("SoundCloud link copied", "Ссылка SoundCloud скопирована"),
        );
    }

    pub fn toggle_offline_track(&mut self, track: rc_core::Track) {
        if track.is_local() {
            return;
        }
        if self.hub.offline.iter().any(|e| e.track.id == track.id) {
            self.hub.remove_offline_track(track.id);
            return;
        }
        let audio = self.audio.clone();
        self.hub.download_track_offline(track, audio);
    }

    fn sync_island_state(&mut self, snap: &PlaybackSnapshot, pal: &crate::theme::GpuiPalette, window: &mut Window, cx: &mut Context<Self>) {
        set_island_main_hwnd(Self::window_hwnd(window));
        let commands = self.island_state.lock().drain_commands();
        for cmd in commands {
            match cmd {
                IslandCommand::TogglePlayPause => {
                    if self.hub.jam_is_guest() {
                        // Island thread skips direct toggle when guest-locked; handle local pause here.
                        self.jam_guest_toggle_local_pause();
                    }
                    cx.notify();
                }
                IslandCommand::Prev | IslandCommand::Next => {
                    // Already executed directly on the island thread; avoid double-firing.
                    cx.notify();
                }
                IslandCommand::OpenMain => {
                    rc_ui_core::win_sys::restore_and_focus_window(Self::window_hwnd(window));
                    window.activate_window();
                    cx.activate(true);
                }
                IslandCommand::OpenUpdate => {
                    rc_ui_core::win_sys::restore_and_focus_window(Self::window_hwnd(window));
                    window.activate_window();
                    cx.activate(true);
                    self.hub.open_update_modal();
                    cx.notify();
                }
                IslandCommand::RetryLike => {
                    self.hub.retry_last_failed_like();
                }
                IslandCommand::ToggleLike => {
                    if let Some(tr) = self.audio.current_track() {
                        self.hub.toggle_like(&tr);
                        self.ensure_island_window();
                        let mut st = self.island_state.lock();
                        st.notif_seq = st.notif_seq.wrapping_add(1);
                        st.notif_is_error = false;
                        st.notif_kind = crate::island::IslandNotifKind::Track;
                        st.notif_can_retry_like = false;
                        st.notif_title = tr.title.clone();
                        st.notif_sub = if self.hub.liked_ids.contains(&tr.id) {
                            loc("Added to likes", "Добавлено в лайки").into()
                        } else {
                            loc("Removed from likes", "Убрано из лайков").into()
                        };
                    }
                }
            }
        }
        if self.hub.toast_seq != self.last_toast_seq {
            self.last_toast_seq = self.hub.toast_seq;
            if let Some((toast_text, is_error, toast_kind)) = self
                .hub
                .toasts
                .last()
                .map(|t| (t.text.clone(), t.is_error, t.kind))
            {
                self.ensure_island_window();
                let can_retry = is_error
                    && self.hub.last_failed_like.is_some()
                    && (toast_text.contains("лайк")
                        || toast_text.to_ascii_lowercase().contains("like"));
                let island_kind = if is_error {
                    crate::island::IslandNotifKind::Error
                } else {
                    match toast_kind {
                        rc_ui_core::hub::ToastKind::Success => {
                            crate::island::IslandNotifKind::Success
                        }
                        rc_ui_core::hub::ToastKind::Error => crate::island::IslandNotifKind::Error,
                        rc_ui_core::hub::ToastKind::Save => crate::island::IslandNotifKind::Save,
                        rc_ui_core::hub::ToastKind::Info => crate::island::IslandNotifKind::Info,
                    }
                };
                let mut st = self.island_state.lock();
                st.notif_seq = st.notif_seq.wrapping_add(1);
                st.notif_is_error = is_error;
                st.notif_kind = island_kind;
                st.notif_can_retry_like = can_retry;
                st.notif_is_update = false;
                st.notif_title = match island_kind {
                    crate::island::IslandNotifKind::Error => loc("Error", "Ошибка").into(),
                    _ => "Nimbus".into(),
                };
                st.notif_sub = crate::views::clean_toast_text(&toast_text);
            }
        }
        // Always surface available updates in Dynamic Island once per version at launch,
        // even if another toast (e.g. login success) arrived on the same frame.
        if let Some(ref rel) = self.hub.available_update {
            let dismissed = self.hub.update_dismissed_version.as_deref() == Some(rel.version.as_str());
            let already_shown = self.last_island_update_ver.as_deref() == Some(rel.version.as_str());
            if !dismissed && !already_shown {
                let ver = rel.version.clone();
                self.last_island_update_ver = Some(ver.clone());
                self.ensure_island_window();
                {
                    let mut st = self.island_state.lock();
                    st.notif_seq = st.notif_seq.wrapping_add(1);
                    st.notif_is_error = false;
                    st.notif_kind = crate::island::IslandNotifKind::Info;
                    st.notif_can_retry_like = false;
                    st.notif_is_update = true;
                    st.notif_title = format!("Nimbus v{ver}");
                    st.notif_sub = loc(
                        "Update available - click to view",
                        "Доступно обновление - нажми",
                    )
                    .into();
                }
                crate::island::wake_island_thread();
            }
        }
        if self.hub.should_quit_for_update {
            self.hub.should_quit_for_update = false;
            self.hub.api.storage().checkpoint_wal_truncate();
            cx.quit();
            return;
        }

        let cur = snap.current_track.as_ref();
        let cur_tid = cur.map(|t| t.id).unwrap_or(0);
        let art_url = cur
            .and_then(|t| t.small_artwork_url())
            .unwrap_or_default();

        // Update background sync cache for decoupled Dynamic Island updates (lyrics + likes + flags)
        let obs_lyric_line = if snap.state.is_active() && cur_tid != 0 {
            self.hub
                .current_lyric_line(cur_tid, snap.position_secs as f32)
                .unwrap_or_default()
        } else {
            String::new()
        };
        let active_lyric_line = if self.hub.prefs.island_show_lyrics {
            obs_lyric_line.clone()
        } else {
            String::new()
        };
        self.audio.set_obs_lyric_line(cur_tid, obs_lyric_line);
        {
            let mut c = self.island_sync_cache.lock();
            c.enabled = self.island_enabled;
            c.hide_in_fullscreen = self.hub.prefs.hide_island_in_fullscreen;
            c.show_lyrics = self.hub.prefs.island_show_lyrics;
            c.is_light = pal.is_light;
            c.accent_rgb = pal.accent_rgb;
            if c.liked_ids.len() != self.hub.liked_ids.len()
                || (cur_tid != 0 && c.liked_ids.contains(&cur_tid) != self.hub.liked_ids.contains(&cur_tid))
            {
                c.liked_ids = self.hub.liked_ids.clone();
            }
            let hub_lyr = self
                .hub
                .current_lyrics
                .as_ref()
                .filter(|l| l.track_id == cur_tid);
            let same_lyr = match (c.lyrics.as_deref(), hub_lyr) {
                (Some(a), Some(b)) => {
                    a.track_id == b.track_id
                        && a.synced.len() == b.synced.len()
                        && (a.offset_secs - b.offset_secs).abs() < 0.001
                }
                (None, None) => true,
                _ => false,
            };
            if !same_lyr {
                c.lyrics = hub_lyr.map(|l| Arc::new(l.clone()));
            }
        }

        // Update metadata & track_id FIRST so async cover decode never races against stale track_id!
        let mut island_changed = false;
        let need_cover = {
            let mut st = self.island_state.lock();
            let prev_playing = st.is_playing;
            let prev_loading = st.is_loading;
            let prev_liked = st.is_liked;
            let prev_tid = st.track_id;
            let prev_enabled = st.enabled;
            let prev_hide_fs = st.hide_in_fullscreen;
            let prev_show_lyrics = st.show_lyrics;
            st.enabled = self.island_enabled;
            st.hide_in_fullscreen = self.hub.prefs.hide_island_in_fullscreen;
            st.show_lyrics = self.hub.prefs.island_show_lyrics;
            if prev_hide_fs != st.hide_in_fullscreen {
                island_changed = true;
            }
            st.is_light = pal.is_light;
            st.is_playing = snap.state.is_active();
            st.is_loading = snap.state == rc_audio::PlayState::Loading;
            st.is_liked = cur.is_some_and(|t| self.hub.liked_ids.contains(&t.id));
            if st.track_id != cur_tid {
                st.track_id = cur_tid;
                st.cover_rgba = None;
                st.lyric_line.clear();
                self.island_cover_attempted = (0, String::new());
                island_changed = true;
            }
            if st.lyric_line != active_lyric_line {
                st.lyric_line = active_lyric_line;
                island_changed = true;
            }
            st.title = cur.map(|t| t.title.clone()).unwrap_or_default();
            st.artist = cur
                .map(|t| t.user.display_name().to_string())
                .unwrap_or_default();
            st.position_secs = if st.is_loading && snap.position_secs <= 0.001 {
                0.0
            } else {
                snap.position_secs
            };
            st.duration_secs = snap.duration_secs;
            st.accent_rgb = pal.accent_rgb;
            if prev_playing != st.is_playing
                || prev_loading != st.is_loading
                || prev_liked != st.is_liked
                || prev_tid != st.track_id
                || prev_enabled != st.enabled
                || prev_show_lyrics != st.show_lyrics
            {
                island_changed = true;
            }
            st.cover_rgba.is_none()
        };
        if island_changed {
            wake_island_thread();
        }

        // Strictly use exact-match cover loader (NEVER `get_or_load_current_track`, which returns previous track's cover!)
        if need_cover
            && cur_tid != 0
            && !art_url.is_empty()
            && (self.island_cover_attempted.0 != cur_tid || self.island_cover_attempted.1 != art_url)
            && let Some(img_arc) = self.images.get_exact_or_load(&art_url)
        {
            self.island_cover_attempted = (cur_tid, art_url);
            let island_st = Arc::clone(&self.island_state);
            let bytes = img_arc.bytes().to_vec();
            self.hub.rt.spawn_blocking(move || {
                if let Ok(dec) = image::load_from_memory(&bytes) {
                    let rgba = dec
                        .resize_exact(64, 64, image::imageops::FilterType::Triangle)
                        .to_rgba8();
                    let mut st = island_st.lock();
                    if st.track_id == cur_tid {
                        st.cover_rgba = Some((rgba.width(), rgba.height(), Arc::new(rgba.into_raw())));
                    }
                    drop(st);
                    wake_island_thread();
                }
            });
        }
    }

    pub fn set_karaoke_mode(&mut self, enable: bool) {
        if self.karaoke_mode == enable {
            return;
        }
        self.karaoke_mode = enable;
        self.anims.enabled = self.hub.prefs.animations_enabled;
        self.anims.animate(
            AnimSlot::ZenOverlay,
            if enable { 1.0 } else { 0.0 },
            if enable { AnimKind::ZenEnter } else { AnimKind::ZenExit },
        );
        if enable && let Some(tr) = self.audio.current_track() {
            self.hub.ensure_lyrics_for_track(&tr);
        }
    }

    pub fn open_equalizer_in_settings(&mut self) {
        self.karaoke_mode = false;
        self.settings_focus_eq = true;
        self.hub.navigate_to(NavPage::Settings);
    }

    /// Computes a smart drop preview start timestamp in seconds.
    /// When SoundCloud waveform peaks are cached for the track, locates the strongest
    /// sustained energy jump (intro -> drop/chorus) within 15%..62% of the track.
    /// Otherwise falls back cleanly to 28% of duration (capped at 55 s, never past track end).
    pub fn compute_drop_offset_secs(&mut self, track: &rc_core::Track) -> f64 {
        let dur = (track.duration_ms() as f64 / 1000.0).max(0.0);
        if dur < 18.0 {
            return 0.0;
        }
        if !self.hub.waveforms.contains_key(&track.id) {
            self.hub.request_waveform(track);
        }
        if let Some(peaks) = self.hub.waveforms.get(&track.id)
            && peaks.len() >= 24
        {
            let n = peaks.len();
            let win = (n / 18).clamp(3, 10);
            let start_i = ((n as f32 * 0.14) as usize).max(win);
            let end_i = ((n as f32 * 0.62) as usize).min(n.saturating_sub(win));
            let mut best_idx = None;
            let mut best_score = 0.0_f32;
            for i in start_i..end_i {
                let prev_avg = peaks[i - win..i].iter().copied().sum::<f32>() / win as f32;
                let next_avg = peaks[i..i + win].iter().copied().sum::<f32>() / win as f32;
                let jump = (next_avg - prev_avg).max(0.0);
                // Favor real energy drops (loud sustained section following a quieter intro/build)
                let score = next_avg * 0.55 + jump * 1.45;
                if next_avg > 0.45 && score > best_score {
                    best_score = score;
                    best_idx = Some(i);
                }
            }
            if let Some(bi) = best_idx {
                let frac = (bi as f64 / n as f64).clamp(0.14, 0.62);
                return (dur * frac).clamp(8.0, (dur - 12.0).max(8.0));
            }
        }
        (dur * 0.28).clamp(8.0, (dur - 12.0).max(8.0)).min(55.0)
    }

    /// Single-source-of-truth Reels playback starter.
    pub fn reels_play_index(&mut self, idx: usize) {
        if self.hub.jam_is_guest() {
            self.notify_host_controls_only();
            return;
        }
        if self.hub.reels_tracks.is_empty() {
            self.hub.load_reels(false);
            return;
        }
        let clamped = idx.min(self.hub.reels_tracks.len() - 1);
        let Some(track) = self.hub.reels_tracks.get(clamped).cloned() else {
            return;
        };
        let same_as_current = self
            .audio
            .current_track()
            .is_some_and(|c| c.id == track.id);
        self.reels_queue_active = true;
        if self.hub.reels_index != clamped {
            self.hub.reels_index = clamped;
            self.reels_switch_raw = 0.0;
            self.reels_switch_anim = 0.0;
        }
        self.reels_last_synced_track_id = track.id;
        if clamped + 8 >= self.hub.reels_tracks.len() && !self.hub.loading_reels {
            self.hub.load_reels(true);
        }
        if same_as_current && self.hub.reels_index == clamped {
            // Avoid restarting the already-loaded track when UI is only re-syncing.
            self.player_toggle_play_pause();
            return;
        }
        let drop_off = self.compute_drop_offset_secs(&track);
        self.reels_pending_drop_seek = None;
        self.player_play_at_offset(self.hub.reels_tracks.clone(), clamped, drop_off);
    }

    /// Steps Reels forward (`+1`) or backward (`-1`), syncing global playback cleanly.
    pub fn reels_step(&mut self, delta: isize) {
        if self.hub.jam_is_guest() {
            self.notify_host_controls_only();
            return;
        }
        if self.hub.reels_tracks.is_empty() {
            self.hub.load_reels(false);
            return;
        }
        let len = self.hub.reels_tracks.len();
        let next_idx = if delta > 0 {
            let candidate = self.hub.reels_index.saturating_add(delta as usize);
            if candidate >= len {
                if !self.hub.loading_reels {
                    self.hub.load_reels(true);
                }
                return;
            }
            candidate
        } else {
            if self.hub.reels_index == 0 {
                return;
            }
            self.hub.reels_index.saturating_sub((-delta) as usize)
        };
        let Some(track) = self.hub.reels_tracks.get(next_idx).cloned() else {
            return;
        };
        self.reels_queue_active = true;
        self.hub.reels_index = next_idx;
        self.reels_last_synced_track_id = track.id;
        self.reels_switch_raw = 0.0;
        self.reels_switch_anim = 0.0;
        if next_idx + 8 >= len && !self.hub.loading_reels {
            self.hub.load_reels(true);
        }
        let drop_off = self.compute_drop_offset_secs(&track);
        self.reels_pending_drop_seek = None;
        self.player_play_at_offset(self.hub.reels_tracks.clone(), next_idx, drop_off);
    }

    /// Keeps Reels strictly synchronized to the global player state and jumps auto-advanced tracks
    /// straight to their drop timestamp when playing inside the Reels queue.
    fn sync_reels_from_player(&mut self, snap: &PlaybackSnapshot) {
        // Apply any queued drop seek once the newly auto-advanced track is ready to seek.
        if let Some((target_tid, target_drop)) = self.reels_pending_drop_seek {
            if snap.current_track.as_ref().map(|t| t.id) != Some(target_tid) {
                self.reels_pending_drop_seek = None;
            } else if snap.state.is_active() && snap.duration_secs > 1.0 {
                self.reels_pending_drop_seek = None;
                if snap.position_secs < 4.5 && target_drop > 2.0 {
                    self.player_seek_seconds(target_drop);
                }
            }
        }
        if self.hub.reels_tracks.is_empty() {
            return;
        }
        let Some(cur) = snap.current_track.clone() else {
            return;
        };
        let tid = cur.id;
        if tid == self.reels_last_synced_track_id {
            return;
        }
        if !self.reels_queue_active && self.hub.page != NavPage::Reels {
            return;
        }
        let matched_idx = if self.reels_queue_active
            && self.hub.reels_tracks.get(snap.queue_index).is_some_and(|t| t.id == tid)
        {
            Some(snap.queue_index)
        } else {
            self.hub.reels_tracks.iter().position(|t| t.id == tid)
        };
        if let Some(idx) = matched_idx {
            self.reels_last_synced_track_id = tid;
            if self.hub.reels_index != idx {
                self.hub.reels_index = idx;
                self.reels_switch_raw = 0.0;
                self.reels_switch_anim = 0.0;
            }
            // If the track auto-advanced naturally inside the Reels queue, start it from its drop!
            if self.reels_queue_active && !self.hub.jam_is_guest() && snap.position_secs < 4.5 {
                let drop_off = self.compute_drop_offset_secs(&cur);
                if snap.state.is_active() && snap.duration_secs > 1.0 {
                    self.player_seek_seconds(drop_off);
                } else {
                    self.reels_pending_drop_seek = Some((tid, drop_off));
                }
            }
            if idx + 8 >= self.hub.reels_tracks.len() && !self.hub.loading_reels {
                self.hub.load_reels(true);
            }
        }
    }

    pub fn window_hwnd(window: &Window) -> isize {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        match HasWindowHandle::window_handle(window) {
            Ok(h) => match h.as_raw() {
                RawWindowHandle::Win32(w) => w.hwnd.get(),
                _ => 0,
            },
            Err(_) => 0,
        }
    }

    pub fn reset_pointer_interactions(&mut self) {
        self.scrub_dragging = false;
        self.vol_dragging = false;
        self.eq_drag_band = None;
        self.crossfade_dragging = false;
        self.fx_drag_slider = None;
        self.queue_drag_from = None;
        self.queue_drag_over = None;
        self.hovered_cover_accent = None;
        crate::views::clear_all_hover_states();
    }

    pub fn capture_windowed_bounds(&mut self, window: &Window) {
        let hwnd = Self::window_hwnd(window);
        if window.is_fullscreen()
            || rc_ui_core::win_sys::is_window_maximized(hwnd)
            || rc_ui_core::win_sys::is_window_minimized(hwnd)
        {
            return;
        }
        let vp = window.viewport_size();
        let w = f32::from(vp.width);
        let h = f32::from(vp.height);
        if w >= 400.0 && h >= 140.0 {
            self.windowed_size = [w, h];
        }
        if let Some(rect) = rc_ui_core::win_sys::window_rect_physical(hwnd) {
            self.windowed_physical_rect = Some(rect);
        }
    }

    fn schedule_restore_window_to_rect(
        &mut self,
        hwnd: isize,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let saved_rect = self.windowed_physical_rect;
        let win_handle = window.window_handle();
        let mut async_cx = cx.to_async();
        cx.foreground_executor()
            .spawn(async move {
                rc_ui_core::win_sys::restore_window_to_rect(hwnd, saved_rect);
                let _ = win_handle.update(&mut async_cx, |_, window, cx| {
                    window.bounds_changed(cx);
                    window.refresh();
                });
            })
            .detach();
    }

    fn schedule_bounds_sync(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.resize_sync_pending {
            return;
        }
        self.resize_sync_pending = true;
        let win_handle = window.window_handle();
        let mut async_cx = cx.to_async();
        cx.foreground_executor()
            .spawn(async move {
                let _ = win_handle.update(&mut async_cx, |_, window, cx| {
                    window.bounds_changed(cx);
                    window.refresh();
                });
            })
            .detach();
    }

    /// Exits both fullscreen and maximized states and restores the saved windowed size/position.
    pub fn restore_to_windowed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let hwnd = Self::window_hwnd(window);
        self.reset_pointer_interactions();
        self.resize_sync_skips = 0;
        if window.is_fullscreen() {
            self.pending_fullscreen_restore = true;
            self.pending_resume_dt_reset = true;
            window.toggle_fullscreen();
            self.is_fullscreen_cached = false;
            return;
        }
        self.pending_fullscreen_restore = false;
        self.pending_resume_dt_reset = true;
        self.is_maximized_cached = false;
        self.is_fullscreen_cached = false;
        // Defer SetWindowPos out of the active App/Window borrow so synchronous WM_SIZE
        // updates GPUI's viewport_size and D3D11 surface size together without a stale frame.
        self.schedule_restore_window_to_rect(hwnd, window, cx);
        window.refresh();
    }

    /// Toggles between normal windowed mode and maximized mode; exits fullscreen if active.
    pub fn toggle_maximize_restore(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let hwnd = Self::window_hwnd(window);
        let is_max = rc_ui_core::win_sys::is_window_maximized(hwnd);
        if window.is_fullscreen() || is_max {
            self.restore_to_windowed(window, cx);
        } else {
            self.capture_windowed_bounds(window);
            self.reset_pointer_interactions();
            self.pending_resume_dt_reset = true;
            rc_ui_core::win_sys::maximize_window(hwnd);
            self.is_maximized_cached = true;
        }
    }

    /// Toggles borderless fullscreen (`F11`), preserving the normal windowed rect beforehand.
    pub fn toggle_app_fullscreen(&mut self, window: &mut Window) {
        let hwnd = Self::window_hwnd(window);
        self.reset_pointer_interactions();
        self.resize_sync_skips = 0;
        self.pending_resume_dt_reset = true;
        if window.is_fullscreen() {
            self.pending_fullscreen_restore = true;
            window.toggle_fullscreen();
            self.is_fullscreen_cached = false;
        } else {
            if !rc_ui_core::win_sys::is_window_maximized(hwnd) {
                self.capture_windowed_bounds(window);
            }
            self.pending_fullscreen_restore = false;
            window.toggle_fullscreen();
            self.is_fullscreen_cached = true;
        }
    }

    /// Reclaims cached cover textures, D3D11 glass buffers, idle TLS sockets, and dormant
    /// Windows working set when minimizing or hiding to tray. Restores smoothly from disk cache.
    pub fn reclaim_dormant_memory(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.pending_resume_dt_reset = true;
        self.cover_prev_image = None;
        self.cover_cur_image = None;
        self.cover_cur_url.clear();
        self.cover_blurred_gen = self.cover_blurred_gen.wrapping_add(1);
        self.cover_blurred_url.clear();
        self.cover_blurred_fade_t = 1.0;
        if let Some(old) = self.cover_prev_blurred.take() {
            window.drop_image(old).ok();
        }
        if let Some(old) = self.cover_cur_blurred.take() {
            window.drop_image(old).ok();
        }
        for old in self.cover_blurred_dropped.drain(..) {
            window.drop_image(old).ok();
        }
        self.images.clear_cache();
        self.images.drain_evictions(window, cx);
        crate::shader_bridge::set_nimbus_shader_state(Default::default());
        self.hub.api.net().prune_idle_connections(true);
        let playing = self.audio.snapshot().state.is_active();
        self.audio
            .set_spectrum_enabled(self.island_enabled && playing && !self.game_mode_active);
        rc_ui_core::win_sys::trim_process_working_set();
    }

    pub fn handle_close_request(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.hub.prefs.close_behavior {
            CloseBehavior::MinimizeToTray => {
                if self.tray_rx.is_some() {
                    self.reset_pointer_interactions();
                    self.cancel_frame_ticker();
                    self.reclaim_dormant_memory(window, cx);
                    rc_ui_core::win_sys::hide_window_to_tray(Self::window_hwnd(window));
                    self.was_minimized = true;
                    self.pending_resume_dt_reset = true;
                } else {
                    self.audio.flush_playback_storage();
                    self.hub.api.storage().checkpoint_wal_truncate();
                    cx.quit();
                }
            }
            CloseBehavior::QuitApp | CloseBehavior::AskEveryTime => {
                self.audio.flush_playback_storage();
                self.hub.api.storage().checkpoint_wal_truncate();
                cx.quit();
            }
        }
    }

    pub fn execute_palette_command(&mut self, cmd: &str, _window: &mut Window) {
        self.command_palette_open = false;
        self.command_palette_query.clear();
        self.active_field = ActiveTextField::None;
        match cmd {
            "play_pause" => self.player_toggle_play_pause(),
            "next" => self.player_next_track(),
            "prev" => self.player_prev_track(),
            "shuffle" => self.player_toggle_shuffle(),
            "repeat" => self.player_cycle_repeat(),
            "karaoke" | "zen" | "lyrics" => self.set_karaoke_mode(!self.karaoke_mode),
            "eq" | "dsp" => self.open_equalizer_in_settings(),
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
        let net = self.hub.api.net();
        let cfg = net.config();
        let telem = net.telemetry_snapshot();
        let net_env = rc_net::detect_net_env();
        let network_routes: Vec<String> = net
            .route_snapshot()
            .into_iter()
            .map(|(group, strat, ip, ms)| {
                format!(
                    "{}: {} | ip={} | {} ms",
                    group.label(),
                    strat.title(),
                    ip.as_deref().unwrap_or("none"),
                    ms
                )
            })
            .collect();
        let format_attempt = |ev: &rc_net::AttemptEvent| {
            let outcome = if ev.ok {
                match ev.status {
                    Some(code) => format!("OK {code}"),
                    None => "OK".to_string(),
                }
            } else {
                format!("ERR {}", ev.error.as_deref().unwrap_or("unknown"))
            };
            format!(
                "[{}] {} ({}) via {} ip={} -> {} ({} ms, {} B)",
                ev.stage,
                ev.host,
                ev.group,
                ev.strategy,
                ev.ip.as_deref().unwrap_or("-"),
                outcome,
                ev.ms,
                ev.bytes
            )
        };
        let network_attempts: Vec<String> = telem.recent_attempts.iter().map(format_attempt).collect();
        let network_art_attempts: Vec<String> =
            telem.recent_art_attempts.iter().map(format_attempt).collect();
        let network_details = format!(
            "edge={} ({} ms) | desync={} | ok={} err={} pool_hits={} rx={} B | env={} | last_err={}",
            telem.active_edge_ip.as_deref().unwrap_or("none"),
            telem.edge_latency_ms,
            telem.desync_active,
            telem.requests_ok,
            telem.requests_err,
            telem.pool_hits,
            telem.bytes_rx,
            net_env.summary(),
            telem.last_error.as_deref().unwrap_or("none")
        );
        let hz = self.cached_monitor_hz.max(30);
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
            audio_stage: format!("{:?} · {}", snap.state, snap.playback_stage.label()),
            auth_stage,
            network_mode: format!(
                "{:?} | strategy={} | doh={}",
                cfg.mode, telem.active_strategy, telem.doh_provider
            ),
            network_details,
            audio_last_error: snap.error.clone(),
            network_routes,
            network_attempts,
            network_art_attempts,
        };
        self.perf.build_support_report(&ctx)
    }

    pub(crate) fn drain_tray_and_ipc(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(ref rx) = self.tray_rx {
            let cmds: Vec<TrayCommand> = rx.try_iter().collect();
            for cmd in cmds {
                match cmd {
                    TrayCommand::ShowWindow => {
                        rc_ui_core::win_sys::restore_and_focus_window(Self::window_hwnd(window));
                        window.activate_window();
                        window.refresh();
                        cx.activate(true);
                    }
                    TrayCommand::PrevTrack => self.player_prev_track(),
                    TrayCommand::TogglePlayPause => self.player_toggle_play_pause(),
                    TrayCommand::NextTrack => self.player_next_track(),
                    TrayCommand::LikeCurrentTrack => {
                        if let Some(tr) = self.audio.current_track() {
                            self.hub.toggle_like(&tr);
                        }
                    }
                    TrayCommand::Quit => {
                        self.audio.flush_playback_storage();
                        self.hub.api.storage().checkpoint_wal_truncate();
                        cx.quit();
                    }
                }
            }
        }
        if self.last_ipc_check.elapsed() >= Duration::from_millis(450) {
            self.last_ipc_check = Instant::now();
            for _ in 0..8 {
                let Ok(Some(ev)) = rc_core::ipc::take_inbox_event() else {
                    break;
                };
                match ev {
                    rc_core::ipc::IpcLinkEvent::SoundCloudUrl(url) => {
                        self.hub.search_query = url;
                        self.hub.submit_search();
                    }
                    rc_core::ipc::IpcLinkEvent::JamJoin(code) => {
                        self.hub.navigate_to(NavPage::Friends);
                        crate::views::overlays::notify_jam_joining(&code);
                        self.hub.jam_join_room(&code);
                        self.jam_popover_open = true;
                        self.hub.push_toast_with_kind(
                            rc_ui_core::hub::ToastKind::Info,
                            format!("{} {code}...", loc("Joining Jam", "Подключаюсь к Jam")),
                        );
                    }
                    rc_core::ipc::IpcLinkEvent::ThemeImport(code) => {
                        self.import_theme_from_input(&code);
                    }
                }
                window.activate_window();
            }
        }
    }

    fn sync_tray_snapshot(&mut self, snap: &PlaybackSnapshot) {
        if self.last_tray_sync.elapsed() < Duration::from_millis(260) {
            return;
        }
        self.last_tray_sync = Instant::now();
        let cur = snap.current_track.as_ref();
        let is_liked = cur.is_some_and(|t| self.hub.liked_ids.contains(&t.id));
        let is_light = self.theme.classic_variant == rc_ui_core::theme::ClassicVariant::Light;
        let cover_rgba = if cur.is_some() {
            self.island_state.lock().cover_rgba.clone()
        } else {
            None
        };
        let accent_rgb = [
            self.animated_accent[0].round().clamp(0.0, 255.0) as u8,
            self.animated_accent[1].round().clamp(0.0, 255.0) as u8,
            self.animated_accent[2].round().clamp(0.0, 255.0) as u8,
        ];
        let progress = if snap.duration_secs > 0.1 {
            (snap.position_secs / snap.duration_secs).clamp(0.0, 1.0) as f32
        } else {
            0.0
        };
        let mut guard = self.tray_snapshot.lock();
        guard.track_title = cur.map(|t| t.title.clone());
        guard.track_artist = cur.map(|t| t.user.display_name().to_string());
        guard.is_playing = snap.state.is_active();
        guard.is_liked = is_liked;
        guard.is_russian = is_russian();
        guard.is_light = is_light;
        guard.accent_rgb = accent_rgb;
        guard.progress = progress;
        guard.position_secs = snap.position_secs;
        guard.duration_secs = snap.duration_secs;
        guard.cover_rgba = cover_rgba;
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
            if self.command_palette_open {
                self.active_field = ActiveTextField::CommandPalette;
                self.text_edits.focus_select_all(
                    ActiveTextField::CommandPalette,
                    &self.command_palette_query,
                );
            } else {
                self.active_field = ActiveTextField::None;
            }
            cx.notify();
            return;
        }
        if ctrl && key.eq_ignore_ascii_case("f") {
            self.hub.navigate_to(NavPage::Search);
            self.active_field = ActiveTextField::Search;
            self.text_edits
                .focus_select_all(ActiveTextField::Search, &self.hub.search_query);
            crate::views::trigger_btn_press(crate::views::hover_key_str("tb_search_type_pulse"));
            cx.notify();
            return;
        }
        if key.eq_ignore_ascii_case("f11") {
            self.toggle_app_fullscreen(window);
            cx.notify();
            return;
        }
        if key.eq_ignore_ascii_case("escape") {
            if self.context_menu.is_some() {
                self.close_context_menu();
            } else if self.hub.whats_new_modal.is_some() {
                self.hub.close_whats_new_modal();
            } else if self.snippet_modal.is_some() {
                self.snippet_modal = None;
            } else if self.wave_tune_open {
                self.wave_tune_open = false;
                if self.active_field == ActiveTextField::WaveBlockTag {
                    self.active_field = ActiveTextField::None;
                }
            } else if self.hub.add_to_playlist_track.is_some() {
                self.hub.add_to_playlist_track = None;
                if self.active_field == ActiveTextField::NewPlaylistTitle {
                    self.active_field = ActiveTextField::None;
                }
            } else if self.hub.import_review.is_some() {
                self.hub.import_review = None;
            } else if self.hub.archive_open {
                self.hub.archive_open = false;
            } else if self.fx_popover_open {
                self.fx_popover_open = false;
            } else if self.jam_popover_open {
                self.jam_popover_open = false;
                if self.active_field == ActiveTextField::JamCode {
                    self.active_field = ActiveTextField::None;
                }
            } else if self.command_palette_open {
                self.command_palette_open = false;
                self.active_field = ActiveTextField::None;
            } else if self.active_field != ActiveTextField::None {
                self.active_field = ActiveTextField::None;
            } else if window.is_fullscreen() {
                self.restore_to_windowed(window, cx);
            } else if self.karaoke_mode {
                self.set_karaoke_mode(false);
            } else if self.queue_open {
                self.queue_open = false;
            } else {
                self.hub.navigate_back_or_home();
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
                        let _ = self.hub.apply_net_draft(Some(loc("Connection settings saved", "Настройки подключения сохранены")), false);
                    }
                    ActiveTextField::NewPlaylistTitle => {
                        if let Some(tr) = self.hub.add_to_playlist_track.clone() {
                            let title = self.hub.new_playlist_title.trim().to_string();
                            if !title.is_empty() {
                                if tr.is_local() {
                                    self.hub.create_local_playlist(title, vec![tr]);
                                } else {
                                    self.hub.create_playlist_with_tracks(
                                        title,
                                        vec![tr.id],
                                        self.hub.new_playlist_public,
                                    );
                                }
                                self.hub.new_playlist_title.clear();
                                self.text_edits.focus_at_end(
                                    ActiveTextField::NewPlaylistTitle,
                                    &self.hub.new_playlist_title,
                                );
                                self.active_field = ActiveTextField::None;
                            }
                        }
                    }
                    ActiveTextField::ImportUrl => self.hub.start_external_playlist_import(),
                    ActiveTextField::LyricsManualQuery => {
                        if let Some(tr) = self.audio.current_track() {
                            let q = self.lyrics_manual_query.clone();
                            self.hub.search_lyrics_custom(&tr, &q);
                        }
                        self.active_field = ActiveTextField::None;
                    }
                    ActiveTextField::WaveBlockTag => {
                        let tag = self.wave_block_tag_input.trim().to_string();
                        if !tag.is_empty() {
                            self.hub.add_blocked_tag(&tag);
                            self.wave_block_tag_input.clear();
                        }
                    }
                    ActiveTextField::JamCode => {
                        let code = self.hub.jam_code_input.clone();
                        crate::views::overlays::notify_jam_joining(&code);
                        if !code.trim().is_empty() {
                            self.hub.jam_join_room(&code);
                            self.active_field = ActiveTextField::None;
                        }
                    }
                    ActiveTextField::JamServerUrl => {
                        self.hub.jam_apply_server_url();
                        self.active_field = ActiveTextField::None;
                    }
                    ActiveTextField::ThemeKeyInput => {
                        let raw = self.theme_key_input.clone();
                        self.import_theme_from_input(&raw);
                        self.active_field = ActiveTextField::None;
                    }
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
            let field = self.active_field;
            let key_char = ev.keystroke.key_char.as_deref();
            let mut mark_net_dirty = false;
            let outcome = if let Some(state) = self.text_edits.get_mut(field) {
                match field {
                    ActiveTextField::Search => apply_key_with_state(
                        &mut self.hub.search_query,
                        state,
                        key,
                        key_char,
                        ctrl,
                        shift,
                        clip_text.as_deref(),
                    ),
                    ActiveTextField::AuthToken => apply_key_with_state(
                        &mut self.hub.token_input,
                        state,
                        key,
                        key_char,
                        ctrl,
                        shift,
                        clip_text.as_deref(),
                    ),
                    ActiveTextField::ProxyUrl => {
                        let out = apply_key_with_state(
                            &mut self.hub.net_draft.upstream_proxy,
                            state,
                            key,
                            key_char,
                            ctrl,
                            shift,
                            clip_text.as_deref(),
                        );
                        mark_net_dirty = out.changed;
                        out
                    }
                    ActiveTextField::RelayUrl => {
                        let out = apply_key_with_state(
                            &mut self.hub.net_draft.api_relay_base,
                            state,
                            key,
                            key_char,
                            ctrl,
                            shift,
                            clip_text.as_deref(),
                        );
                        mark_net_dirty = out.changed;
                        out
                    }
                    ActiveTextField::NewPlaylistTitle => apply_key_with_state(
                        &mut self.hub.new_playlist_title,
                        state,
                        key,
                        key_char,
                        ctrl,
                        shift,
                        clip_text.as_deref(),
                    ),
                    ActiveTextField::LikesFilter => apply_key_with_state(
                        &mut self.hub.likes_filter_query,
                        state,
                        key,
                        key_char,
                        ctrl,
                        shift,
                        clip_text.as_deref(),
                    ),
                    ActiveTextField::PlaylistFilter => apply_key_with_state(
                        &mut self.hub.playlist_filter_query,
                        state,
                        key,
                        key_char,
                        ctrl,
                        shift,
                        clip_text.as_deref(),
                    ),
                    ActiveTextField::CommentDraft => apply_key_with_state(
                        &mut self.hub.comment_draft,
                        state,
                        key,
                        key_char,
                        ctrl,
                        shift,
                        clip_text.as_deref(),
                    ),
                    ActiveTextField::ImportUrl => apply_key_with_state(
                        &mut self.hub.import_playlist_url,
                        state,
                        key,
                        key_char,
                        ctrl,
                        shift,
                        clip_text.as_deref(),
                    ),
                    ActiveTextField::ImportName => apply_key_with_state(
                        &mut self.hub.import_name,
                        state,
                        key,
                        key_char,
                        ctrl,
                        shift,
                        clip_text.as_deref(),
                    ),
                    ActiveTextField::CommandPalette => apply_key_with_state(
                        &mut self.command_palette_query,
                        state,
                        key,
                        key_char,
                        ctrl,
                        shift,
                        clip_text.as_deref(),
                    ),
                    ActiveTextField::LyricsManualQuery => apply_key_with_state(
                        &mut self.lyrics_manual_query,
                        state,
                        key,
                        key_char,
                        ctrl,
                        shift,
                        clip_text.as_deref(),
                    ),
                    ActiveTextField::WaveBlockTag => apply_key_with_state(
                        &mut self.wave_block_tag_input,
                        state,
                        key,
                        key_char,
                        ctrl,
                        shift,
                        clip_text.as_deref(),
                    ),
                    ActiveTextField::JamCode => apply_key_with_state(
                        &mut self.hub.jam_code_input,
                        state,
                        key,
                        key_char,
                        ctrl,
                        shift,
                        clip_text.as_deref(),
                    ),
                    ActiveTextField::JamServerUrl => apply_key_with_state(
                        &mut self.hub.jam_server_url_draft,
                        state,
                        key,
                        key_char,
                        ctrl,
                        shift,
                        clip_text.as_deref(),
                    ),
                    ActiveTextField::ThemeKeyInput => apply_key_with_state(
                        &mut self.theme_key_input,
                        state,
                        key,
                        key_char,
                        ctrl,
                        shift,
                        clip_text.as_deref(),
                    ),
                    ActiveTextField::None => Default::default(),
                }
            } else {
                Default::default()
            };
            if mark_net_dirty {
                self.hub.net_draft.mark_dirty();
            }
            if let Some(copy_text) = outcome.copy_text {
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(copy_text));
            }
            if outcome.changed || outcome.selection_changed {
                if outcome.changed && field == ActiveTextField::Search {
                    crate::views::trigger_btn_press(crate::views::hover_key_str(
                        "tb_search_type_pulse",
                    ));
                }
                cx.notify();
            }
            return;
        }

        // Global playback shortcuts when no text field is focused
        if key == "/" {
            self.command_palette_open = true;
            self.focus_text_field(ActiveTextField::CommandPalette);
            cx.notify();
            return;
        }
        if self.hub.page == NavPage::Stats && !self.command_palette_open && !self.karaoke_mode {
            if key.eq_ignore_ascii_case("right") || key.eq_ignore_ascii_case("d") || key == "enter" {
                crate::views::pages::stats::recap_step_cmd(1);
                cx.notify();
                return;
            } else if key.eq_ignore_ascii_case("left") || key.eq_ignore_ascii_case("a") {
                crate::views::pages::stats::recap_step_cmd(-1);
                cx.notify();
                return;
            } else if key == "space" {
                crate::views::pages::stats::recap_toggle_pause_cmd();
                cx.notify();
                return;
            }
        }
        if key == "space" {
            self.player_toggle_play_pause();
            cx.notify();
            return;
        }
        if !ctrl && !shift && !alt && !self.command_palette_open && !self.karaoke_mode {
            let show_np = matches!(self.hub.auth, AuthPhase::Authenticated(_))
                && self.hub.page != NavPage::Stats
                && self.hub.page != NavPage::Reels
                && self.viewport_size[0] >= 1080.0
                && self.hub.prefs.now_playing_side != NowPlayingSide::Hidden
                && self.audio.current_track().is_some();
            if key.eq_ignore_ascii_case("q") {
                if show_np && !self.queue_open {
                    self.np_tab = if self.np_tab == 1 { 0 } else { 1 };
                } else {
                    self.queue_open = !self.queue_open;
                }
                cx.notify();
                return;
            }
            if key.eq_ignore_ascii_case("l") {
                if self.queue_open {
                    self.queue_open = false;
                    self.np_tab = 0;
                } else if show_np {
                    self.np_tab = if self.np_tab == 0 { 1 } else { 0 };
                } else {
                    self.queue_open = true;
                }
                cx.notify();
                return;
            }
        }
        if self.hub.page == NavPage::Reels && !self.command_palette_open && !self.karaoke_mode {
            if key.eq_ignore_ascii_case("down") || key.eq_ignore_ascii_case("j") {
                self.reels_step(1);
                cx.notify();
            } else if key.eq_ignore_ascii_case("up") || key.eq_ignore_ascii_case("k") {
                self.reels_step(-1);
                cx.notify();
            }
        }
    }

    pub fn current_monitor_hz(&mut self, hwnd: isize, window: &Window, cx: &gpui::App) -> u32 {
        if self.last_monitor_hz_check.elapsed() >= Duration::from_secs(2) {
            let from_gpui = window.refresh_interval(cx).and_then(|d| {
                let s = d.as_secs_f64();
                if s > 0.001 && s < 0.1 {
                    Some((1.0 / s).round() as u32)
                } else {
                    None
                }
            });
            self.cached_monitor_hz = from_gpui
                .unwrap_or_else(|| rc_ui_core::win_sys::monitor_refresh_hz(hwnd))
                .clamp(30, 360);
            self.last_monitor_hz_check = Instant::now();
        }
        self.cached_monitor_hz
    }

    pub fn detected_monitor_hz(&self) -> u32 {
        self.cached_monitor_hz.clamp(30, 360)
    }

    fn cancel_frame_ticker(&mut self) {
        if self.ticker_scheduled {
            self.ticker_gen = self.ticker_gen.wrapping_add(1);
            self.ticker_scheduled = false;
        }
        self.next_frame_due = None;
    }

    fn schedule_frame_ticker(
        &mut self,
        pacing: FramePacing,
        high_hz_active: bool,
        monitor_hz: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let monitor_hz = monitor_hz.clamp(30, 360);
        if high_hz_active || matches!(pacing, FramePacing::Immediate) {
            // Respect explicit FPS caps strictly below the real monitor refresh rate across ALL views
            // (including Home lava lamp, ambient canvas, seasonal FX, and Stats). When Auto/Unlimited
            // or cap >= monitor_hz, ride native VSync (`request_animation_frame()` + `Present(0, 0)`)
            // to eliminate OS timer jitter and double-VSync halving.
            let explicit_lower_cap = match self.hub.prefs.fps_limit {
                Some(cap) if cap >= 30 && cap < monitor_hz => Some(cap),
                _ => None,
            };
            if let Some(cap) = explicit_lower_cap {
                let interval = Duration::from_secs_f64(1.0 / f64::from(cap));
                let now = Instant::now();
                if self.ticker_scheduled {
                    // Replace a slower idle/audio timer if user interaction or animation just began.
                    if self.next_frame_due.is_some_and(|d| d <= now + interval) {
                        return;
                    }
                    self.cancel_frame_ticker();
                }
                let next_due = match self.next_frame_due {
                    Some(prev) if prev + interval > now => prev + interval,
                    _ => now + interval,
                };
                self.next_frame_due = Some(next_due);
                let wait = next_due.saturating_duration_since(now);
                self.ticker_scheduled = true;
                self.ticker_gen = self.ticker_gen.wrapping_add(1);
                let my_gen = self.ticker_gen;
                let weak = cx.entity().downgrade();
                cx.spawn(async move |_entity, cx| {
                    cx.background_executor().timer(wait).await;
                    cx.update(|cx| {
                        if let Some(entity) = weak.upgrade() {
                            entity.update(cx, |this, cx| {
                                if this.ticker_gen != my_gen {
                                    return;
                                }
                                this.ticker_scheduled = false;
                                cx.notify();
                            });
                        }
                    });
                })
                .detach();
            } else {
                // Cancel any previously scheduled timer so it cannot jitter against VSync frames.
                self.cancel_frame_ticker();
                window.request_animation_frame();
            }
            return;
        }
        if matches!(pacing, FramePacing::Idle) && !high_hz_active {
            self.cancel_frame_ticker();
            return;
        }
        if self.ticker_scheduled {
            return;
        }
        let delay = match pacing {
            FramePacing::Immediate | FramePacing::Idle => unreachable!(),
            FramePacing::AfterMs(ms) => Duration::from_millis(ms.clamp(4, 1000)),
        };
        let now = Instant::now();
        let next_due = match self.next_frame_due {
            Some(prev) if prev + delay > now => prev + delay,
            _ => now + delay,
        };
        self.next_frame_due = Some(next_due);
        let wait = next_due.saturating_duration_since(now);
        self.ticker_scheduled = true;
        self.ticker_gen = self.ticker_gen.wrapping_add(1);
        let my_gen = self.ticker_gen;
        let weak = cx.entity().downgrade();
        cx.spawn(async move |_entity, cx| {
            cx.background_executor().timer(wait).await;
            cx.update(|cx| {
                if let Some(entity) = weak.upgrade() {
                    entity.update(cx, |this, cx| {
                        if this.ticker_gen != my_gen {
                            return;
                        }
                        this.ticker_scheduled = false;
                        cx.notify();
                    });
                }
            });
        })
        .detach();
    }
}

impl Drop for NimbusGpuiApp {
    fn drop(&mut self) {
        self.audio.flush_playback_storage();
    }
}

impl gpui::Render for NimbusGpuiApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let frame_start = Instant::now();
        let hwnd = Self::window_hwnd(window);
        let vp = window.viewport_size();
        let mut cur_sz = [f32::from(vp.width), f32::from(vp.height)];
        let is_min_now = cur_sz[0] < 16.0
            || cur_sz[1] < 16.0
            || rc_ui_core::win_sys::is_window_effectively_hidden(hwnd);
        if is_min_now {
            let just_minimized = !self.was_minimized;
            self.was_minimized = true;
            self.pending_resume_dt_reset = true;
            self.ambient_was_playing = false;
            self.frame_dt_s = 0.0;
            crate::views::shell::pause_ambient_canvas();
            if just_minimized {
                self.reclaim_dormant_memory(window, cx);
            }
            self.drain_tray_and_ipc(window, cx);
            self.process_global_hotkey_likes(cx);
            self.sync_background_flags();
            // Keep Jam networking, track switching, and drift sync alive even while minimized/hidden!
            let _ = self.hub.poll();
            self.audio.poll_events();
            let snap = self.audio.snapshot();
            // Disable realtime FFT + 4-band filterbank while hidden unless Dynamic Island is active & playing.
            self.audio.set_spectrum_enabled(
                self.island_enabled && snap.state.is_active() && !self.game_mode_active,
            );
            self.sync_jam_and_presence(&snap);
            if self.hub.jam_room.is_some() {
                let monitor_hz = self.current_monitor_hz(hwnd, window, cx);
                self.schedule_frame_ticker(FramePacing::AfterMs(300), false, monitor_hz, window, cx);
            } else {
                self.cancel_frame_ticker();
            }
            return div().into_any_element();
        }
        let dt_ms = self.last_frame_instant.elapsed().as_secs_f32() * 1000.0;
        self.last_frame_instant = frame_start;
        let raw_dt_s = (dt_ms * 0.001).clamp(0.0, 0.05);
        let anim_on = self.hub.prefs.animations_enabled;
        if self.hub.page != self.last_page {
            self.last_page = self.hub.page;
            self.last_artist_id = self.hub.current_artist_id;
            self.anims.enabled = anim_on;
            self.anims.trigger(AnimSlot::PageSwitch, 0.0, 1.0, AnimKind::PageSwitch);
        } else if self.hub.page == NavPage::Artist
            && self.hub.current_artist_id != self.last_artist_id
        {
            self.last_artist_id = self.hub.current_artist_id;
            self.anims.enabled = anim_on;
            self.anims.trigger(AnimSlot::PageSwitch, 0.0, 1.0, AnimKind::PageSwitch);
        }
        self.anims.enabled = anim_on;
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
            // Always spawn the dormant Dynamic Island thread (0% idle CPU when hidden) so
            // unified notifications can smoothly pop out in ANY app state!
            self.ensure_island_window();
        }

        if self.was_minimized {
            self.was_minimized = false;
            self.pending_resume_dt_reset = true;
            self.last_frame_instant = frame_start;
            self.last_monitor_hz_check = Instant::now() - Duration::from_secs(10);
            self.reset_pointer_interactions();
            self.resize_sync_skips = 0;
            self.schedule_bounds_sync(window, cx);
            window.refresh();
        } else {
            self.perf.record_frame(dt_ms.clamp(1.0, 2000.0), "gpui_render");
        }
        let win_focused_now = window.is_window_active();
        if self.was_active && !win_focused_now {
            self.ambient_was_playing = false;
            self.pending_resume_dt_reset = true;
            crate::views::shell::pause_ambient_canvas();
            self.reset_pointer_interactions();
        } else if !self.was_active && win_focused_now {
            self.last_frame_instant = frame_start;
            self.pending_resume_dt_reset = true;
        }
        self.was_active = win_focused_now;

        let is_fs_now = window.is_fullscreen();
        let is_max_now = rc_ui_core::win_sys::is_window_maximized(hwnd);
        if self.pending_fullscreen_restore && !is_fs_now {
            self.pending_fullscreen_restore = false;
            self.pending_resume_dt_reset = true;
            self.is_maximized_cached = false;
            self.is_fullscreen_cached = false;
            self.resize_sync_skips = 0;
            self.schedule_restore_window_to_rect(hwnd, window, cx);
            window.refresh();
            return div().into_any_element();
        }
        if is_fs_now != self.is_fullscreen_cached || is_max_now != self.is_maximized_cached {
            self.pending_resume_dt_reset = true;
        }
        self.is_fullscreen_cached = is_fs_now;
        self.is_maximized_cached = is_max_now;

        // Avoid rendering a stale layout sized for the old window dimensions after
        // exiting maximized/fullscreen or restoring from minimized/tray.
        if let Some([cw, ch]) = rc_ui_core::win_sys::window_client_size_physical(hwnd) {
            let scale = window.scale_factor().max(0.5);
            let actual_sz = [cw as f32 / scale, ch as f32 / scale];
            let mismatch = (actual_sz[0] - cur_sz[0]).abs() > 1.5
                || (actual_sz[1] - cur_sz[1]).abs() > 1.5;
            if mismatch {
                self.pending_resume_dt_reset = true;
                if self.resize_sync_skips < 3 {
                    self.resize_sync_skips += 1;
                    self.schedule_bounds_sync(window, cx);
                    window.refresh();
                    return div().into_any_element();
                }
                cur_sz = actual_sz;
            } else {
                self.resize_sync_skips = 0;
                self.resize_sync_pending = false;
            }
        }

        // Only consume `pending_resume_dt_reset` once a real visible frame proceeds past all
        // early returns, so EVERY lerp (color, alpha, scroll, springs, shader) sees `dt_s == 0.0`
        // right after minimize/restore/fullscreen/focus transitions instead of jumping forward.
        let dt_s = if self.pending_resume_dt_reset {
            self.pending_resume_dt_reset = false;
            self.last_frame_instant = frame_start;
            0.0
        } else {
            raw_dt_s
        };
        self.frame_dt_s = dt_s;

        let monitor_hz = self.current_monitor_hz(hwnd, window, cx);
        let scrolling_active =
            self.smooth_scroll.step_with_hz(dt_s, monitor_hz, anim_on) || self.smooth_scroll.is_active();
        let mut springs_active = false;
        let pill_anim = anim_on && !self.hub.prefs.performance_profile.is_lite();
        for sp in self.pill_springs.values_mut() {
            if sp.step(dt_s, pill_anim) {
                springs_active = true;
            }
        }

        // Save window size & position strictly in normal windowed mode (never maximized/fullscreen/minimized).
        self.viewport_size = cur_sz;
        if !is_fs_now && !is_max_now && cur_sz[0] >= 400.0 && cur_sz[1] >= 140.0 {
            self.windowed_size = cur_sz;
            if let Some(rect) = rc_ui_core::win_sys::window_rect_physical(hwnd) {
                self.windowed_physical_rect = Some(rect);
            }
            if !self.karaoke_mode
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
        }

        self.drain_tray_and_ipc(window, cx);
        self.process_global_hotkey_likes(cx);
        self.sync_background_flags();
        let has_more_hub = self.hub.poll();
        let has_more_img = self.images.poll_decoded();
        self.images
            .set_pinned_covers(self.cover_cur_image.as_ref(), self.cover_prev_image.as_ref());
        self.images.drain_evictions(window, cx);
        self.audio.poll_events();
        let snap = self.audio.snapshot();
        self.sync_reels_from_player(&snap);
        self.sync_tray_snapshot(&snap);

        // Critically-damped spring for Apple Music–style silky lyrics glide + manual scroll auto-resume
        let mut lyrics_animating = false;
        if let Some(ref tr) = snap.current_track
            && let Some(ref lyr) = self.hub.current_lyrics
            && lyr.track_id == tr.id
            && !lyr.synced.is_empty()
        {
            let max_idx = lyr.synced.len().saturating_sub(1) as f32;
            let live_idx = lyr
                .synced
                .iter()
                .rposition(|l| {
                    snap.position_secs + lyr.offset_secs + rc_core::lyrics::LYRIC_LEAD_IN_SECS
                        >= l.time_secs
                })
                .unwrap_or(0) as f32;
            if self.lyrics_anim_track_id != tr.id {
                self.lyrics_anim_track_id = tr.id;
                self.lyrics_display_pos = live_idx;
                self.lyrics_vel = 0.0;
                self.lyrics_scroll_offset = 0.0;
                self.lyrics_scroll_target = 0.0;
                self.lyrics_user_scrolled_at = None;
            } else {
                // Keep lyrics pinned whenever user is picking quote/snippet lines or playback is paused.
                // During normal playback browsing, wait a comfortable 8s before smoothly resuming live sync.
                let hold_manual_scroll = overlays::is_quote_mode_active()
                    || self.snippet_modal.is_some()
                    || !snap.state.is_active();
                let idle_resumed = !hold_manual_scroll
                    && self
                        .lyrics_user_scrolled_at
                        .is_some_and(|at| at.elapsed() >= Duration::from_secs(8));
                if idle_resumed {
                    self.lyrics_user_scrolled_at = None;
                    self.lyrics_scroll_target = 0.0;
                }
                let is_manual_scrolling = self.lyrics_user_scrolled_at.is_some();
                if is_manual_scrolling {
                    lyrics_animating = true;
                }
                // Smoothly ease manual scroll offset toward its target (or back to 0.0 on resume)
                let off_diff = self.lyrics_scroll_target - self.lyrics_scroll_offset;
                if !anim_on {
                    self.lyrics_scroll_offset = self.lyrics_scroll_target;
                } else if off_diff.abs() > 0.003 {
                    let rate = if is_manual_scrolling { 16.0 } else { 8.5 };
                    let k = 1.0 - (-rate * dt_s.clamp(0.001, 0.033)).exp();
                    self.lyrics_scroll_offset += off_diff * k;
                    lyrics_animating = true;
                } else {
                    self.lyrics_scroll_offset = self.lyrics_scroll_target;
                }
                let target_idx = (live_idx + self.lyrics_scroll_offset).clamp(0.0, max_idx);
                if !anim_on {
                    self.lyrics_display_pos = target_idx;
                    self.lyrics_vel = 0.0;
                } else {
                    let diff = target_idx - self.lyrics_display_pos;
                    if diff.abs() > 0.002 || self.lyrics_vel.abs() > 0.005 {
                        let dt = dt_s.clamp(0.001, 0.033);
                        let accel = diff * 115.0 - self.lyrics_vel * 21.4;
                        self.lyrics_vel += accel * dt;
                        self.lyrics_display_pos += self.lyrics_vel * dt;
                        lyrics_animating = true;
                    } else {
                        self.lyrics_display_pos = target_idx;
                        self.lyrics_vel = 0.0;
                    }
                }
            }
        } else {
            self.lyrics_anim_track_id = 0;
            self.lyrics_display_pos = 0.0;
            self.lyrics_vel = 0.0;
            self.lyrics_scroll_offset = 0.0;
            self.lyrics_scroll_target = 0.0;
            self.lyrics_user_scrolled_at = None;
        }

        // Smooth Queue drawer open/close animation
        let target_q = if self.queue_open { 1.0 } else { 0.0 };
        let q_diff = target_q - self.queue_anim;
        let mut queue_animating = false;
        if q_diff.abs() > 0.006 && anim_on {
            self.queue_anim += q_diff * (1.0 - (-12.5 * dt_s).exp());
            queue_animating = true;
        } else {
            self.queue_anim = target_q;
        }

        // Smooth per-bin 48-band FFT spectrum (snappy kick/vocal attack, fluid decay) for Home, EQ & Karaoke
        let playing_now = snap.state.is_active() && !self.game_mode_active;
        let atk_k = if anim_on && !self.game_mode_active {
            1.0 - (-36.0 * dt_s).exp()
        } else {
            1.0
        };
        let dec_k = if anim_on && !self.game_mode_active {
            1.0 - (-9.5 * dt_s).exp()
        } else {
            1.0
        };
        let mut spectrum_animating = false;
        for i in 0..48 {
            let target = if playing_now {
                snap.spectrum[i].clamp(0.0, 1.0)
            } else {
                0.0
            };
            let cur = self.animated_spectrum[i];
            let k = if target > cur { atk_k } else { dec_k };
            let next = cur + (target - cur) * k;
            if next > 0.004 && !self.game_mode_active {
                self.animated_spectrum[i] = next;
                if !playing_now {
                    spectrum_animating = true;
                }
            } else {
                self.animated_spectrum[i] = 0.0;
            }
        }

        if let Some(ref err) = snap.error {
            static LAST_LOGGED_AUDIO_ERR: std::sync::OnceLock<parking_lot::Mutex<String>> =
                std::sync::OnceLock::new();
            let slot = LAST_LOGGED_AUDIO_ERR.get_or_init(|| parking_lot::Mutex::new(String::new()));
            let should_record = {
                let mut prev = slot.lock();
                if *prev != *err {
                    *prev = err.clone();
                    true
                } else {
                    false
                }
            };
            if should_record {
                self.perf.record_error("audio", err);
            }
            self.hub.push_dedup_audio_toast(format!("Audio: {err}"));
        }

        // Auto-load Lyrics + Waveform + Comments + Related whenever current track changes
        if let Some(ref tr) = snap.current_track
            && tr.id != self.last_auto_track_id
        {
            let had_prev = self.last_auto_track_id != 0;
            self.last_auto_track_id = tr.id;
            if had_prev && anim_on {
                self.track_switch_raw = 0.0;
                self.track_switch_anim = 0.0;
            } else {
                self.track_switch_raw = 1.0;
                self.track_switch_anim = 1.0;
            }
            self.hub.ensure_lyrics_for_track(tr);
            self.hub.request_waveform(tr);
            self.hub.request_comments(tr.id);
            self.hub.ensure_related_for_track(tr);
            if self.lyrics_manual_track_id != tr.id {
                self.lyrics_manual_track_id = tr.id;
                self.lyrics_manual_query =
                    format!("{} - {}", tr.user.display_name(), tr.title);
            }
        }

        // Smooth ~200ms ease-out transition after track switch
        let mut track_switch_animating = false;
        if self.track_switch_raw < 0.999 {
            if anim_on {
                self.track_switch_raw = (self.track_switch_raw + dt_s / 0.20).min(1.0);
                let inv = 1.0 - self.track_switch_raw;
                self.track_switch_anim = 1.0 - inv * inv * inv;
                track_switch_animating = self.track_switch_raw < 0.999;
            } else {
                self.track_switch_raw = 1.0;
                self.track_switch_anim = 1.0;
            }
        }
        // Smooth ~220ms ease-out transition after Reels card change (from Reels OR bottom bar)
        if self.reels_switch_raw < 0.999 {
            if anim_on {
                self.reels_switch_raw = (self.reels_switch_raw + dt_s / 0.22).min(1.0);
                let inv = 1.0 - self.reels_switch_raw;
                self.reels_switch_anim = 1.0 - inv * inv * inv;
                track_switch_animating |= self.reels_switch_raw < 0.999;
            } else {
                self.reels_switch_raw = 1.0;
                self.reels_switch_anim = 1.0;
            }
        }

        // Smooth ~140ms ease-out open/close transition for track context menu
        let mut context_menu_animating = false;
        if self.context_menu.is_some() {
            if self.context_menu_raw < 0.999 {
                if anim_on {
                    self.context_menu_raw = (self.context_menu_raw + dt_s / 0.14).min(1.0);
                    let inv = 1.0 - self.context_menu_raw;
                    self.context_menu_anim = 1.0 - inv * inv * inv;
                    context_menu_animating = self.context_menu_raw < 0.999;
                } else {
                    self.context_menu_raw = 1.0;
                    self.context_menu_anim = 1.0;
                }
            } else {
                self.context_menu_anim = 1.0;
            }
        } else if self.context_menu_closing.is_some() {
            if anim_on {
                self.context_menu_raw = (self.context_menu_raw - dt_s / 0.12).max(0.0);
                let r = self.context_menu_raw;
                self.context_menu_anim = r * r * (3.0 - 2.0 * r);
                if self.context_menu_raw <= 0.001 {
                    self.context_menu_closing = None;
                    self.context_menu_raw = 0.0;
                    self.context_menu_anim = 0.0;
                } else {
                    context_menu_animating = true;
                }
            } else {
                self.context_menu_closing = None;
                self.context_menu_raw = 0.0;
                self.context_menu_anim = 0.0;
            }
        } else {
            self.context_menu_raw = 0.0;
            self.context_menu_anim = 0.0;
        }

        // Smooth timed comments state machine (Karaoke: [ts, ts + 5.5s], Player: hovered or [ts, ts + 4.0s])
        let mut comments_animating = false;
        let pick_timed_comment = |comments: &[rc_core::TrackComment], pos_secs: f64, window_secs: f64| {
            let pos_ms = (pos_secs.max(0.0) * 1000.0) as u64;
            let win_ms = (window_secs * 1000.0) as u64;
            comments
                .iter()
                .filter(|c| {
                    !c.body.trim().is_empty()
                        && c.timestamp_ms <= pos_ms
                        && pos_ms.saturating_sub(c.timestamp_ms) <= win_ms
                })
                .max_by_key(|c| (c.timestamp_ms, c.id))
                .cloned()
        };
        let desired_karaoke_comment = if self.karaoke_mode && self.hub.prefs.show_waveform_comments {
            snap.current_track
                .as_ref()
                .and_then(|tr| self.hub.comments.get(&tr.id))
                .and_then(|list| pick_timed_comment(list, snap.position_secs, 5.5))
        } else {
            None
        };
        if !anim_on {
            self.karaoke_comment_alpha = if desired_karaoke_comment.is_some() { 1.0 } else { 0.0 };
            self.karaoke_comment_y = 0.0;
            self.karaoke_comment_active = desired_karaoke_comment;
        } else {
            let same_karaoke = match (&self.karaoke_comment_active, &desired_karaoke_comment) {
                (Some(a), Some(b)) => a.id == b.id,
                (None, None) => true,
                _ => false,
            };
            if !same_karaoke {
                if self.karaoke_comment_active.is_some() && self.karaoke_comment_alpha > 0.02 {
                    self.karaoke_comment_alpha +=
                        (0.0 - self.karaoke_comment_alpha) * (1.0 - (-16.0 * dt_s).exp());
                    self.karaoke_comment_y +=
                        (-7.0 - self.karaoke_comment_y) * (1.0 - (-14.0 * dt_s).exp());
                    comments_animating = true;
                } else {
                    self.karaoke_comment_active = desired_karaoke_comment;
                    if self.karaoke_comment_active.is_some() {
                        self.karaoke_comment_alpha = 0.0;
                        self.karaoke_comment_y = 7.0;
                        comments_animating = true;
                    } else {
                        self.karaoke_comment_alpha = 0.0;
                        self.karaoke_comment_y = 0.0;
                    }
                }
            } else if self.karaoke_comment_active.is_some() {
                if self.karaoke_comment_alpha < 0.996 || self.karaoke_comment_y.abs() > 0.05 {
                    self.karaoke_comment_alpha +=
                        (1.0 - self.karaoke_comment_alpha) * (1.0 - (-11.5 * dt_s).exp());
                    self.karaoke_comment_y +=
                        (0.0 - self.karaoke_comment_y) * (1.0 - (-12.5 * dt_s).exp());
                    comments_animating = true;
                } else {
                    self.karaoke_comment_alpha = 1.0;
                    self.karaoke_comment_y = 0.0;
                }
            }
        }

        // Silently prefetch lyrics for the next track in queue so Karaoke is instant
        if let Some(next_tr) = snap.queue.get(snap.queue_index + 1)
            && next_tr.id != self.last_prefetched_next_id
        {
            self.last_prefetched_next_id = next_tr.id;
            self.hub.prefetch_lyrics_for_track(next_tr);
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

        // Smooth visual track anticipation:
        // - When crossfade is enabled (`crossfade_secs > 0.25`): switch cover, ambient background,
        //   and right-panel track text as soon as the audio fade-out / fade-in begins.
        // - When crossfade is disabled: gently start transitioning right before the end of the track (~1.15s).
        let visual_track_owned: Option<rc_core::Track> = {
            let xfade_active = snap.crossfade_secs > 0.25
                && snap.crossfade_target_track_id != 0
                && snap.crossfade_progress > 0.0;
            if xfade_active {
                snap.queue
                    .iter()
                    .find(|t| t.id == snap.crossfade_target_track_id)
                    .cloned()
                    .or_else(|| snap.current_track.clone())
            } else if snap.crossfade_secs <= 0.25
                && snap.state.is_active()
                && snap.duration_secs > 4.0
                && snap.repeat != rc_audio::RepeatMode::One
                && (snap.duration_secs - snap.position_secs) <= 1.15
                && (snap.duration_secs - snap.position_secs) >= -0.2
                && !snap.queue.is_empty()
            {
                let next_idx = if snap.queue_index + 1 < snap.queue.len() {
                    Some(snap.queue_index + 1)
                } else if snap.repeat == rc_audio::RepeatMode::All {
                    Some(0)
                } else {
                    None
                };
                next_idx
                    .and_then(|i| snap.queue.get(i))
                    .cloned()
                    .or_else(|| snap.current_track.clone())
            } else {
                snap.current_track.clone()
            }
        };
        self.visual_track_override = visual_track_owned.clone();

        // Smooth metadata crossfade state for the Now Playing panel title & artist.
        let meta_key = visual_track_owned
            .as_ref()
            .map(|t| (t.id, t.title.clone(), t.user.display_name().to_string()))
            .unwrap_or_else(|| (0, String::new(), String::new()));
        if meta_key != self.np_meta_cur_key {
            if self.np_meta_cur_key.0 != 0 && anim_on {
                self.np_meta_prev = Some((
                    self.np_meta_cur_key.1.clone(),
                    self.np_meta_cur_key.2.clone(),
                ));
                self.np_meta_fade_t = 0.0;
            } else {
                self.np_meta_prev = None;
                self.np_meta_fade_t = 1.0;
            }
            self.np_meta_cur_key = meta_key;
        }
        let mut meta_fading = false;
        if self.np_meta_fade_t < 1.0 {
            if anim_on {
                self.np_meta_fade_t = (self.np_meta_fade_t + dt_s / 0.48).min(1.0);
                if self.np_meta_fade_t < 1.0 {
                    meta_fading = true;
                } else {
                    self.np_meta_prev = None;
                }
            } else {
                self.np_meta_fade_t = 1.0;
                self.np_meta_prev = None;
            }
        }

        // Smooth ~620ms cover artwork crossfade on track change (Now Playing & Karaoke),
        // guarded by monotonic request_id / track_id token so stale Track A decodes never flash over Track B.
        let cur_track_id = visual_track_owned.as_ref().map(|t| t.id).unwrap_or(0);
        let cur_art_url = visual_track_owned
            .as_ref()
            .and_then(|t| t.best_artwork_url())
            .unwrap_or_default();
        let resolved_cover = self
            .images
            .get_exact_or_load_for_track(cur_track_id, &cur_art_url);
        let cover_in_flight = !cur_art_url.is_empty() && self.images.is_in_flight(&cur_art_url);
        if cur_art_url != self.cover_cur_url {
            if let Some(new_img) = resolved_cover {
                self.cover_prev_image = self.cover_cur_image.clone();
                self.cover_cur_image = Some(new_img);
                self.cover_fade_t = if anim_on && self.cover_prev_image.is_some() {
                    0.0
                } else {
                    1.0
                };
            } else if cur_art_url.is_empty() || !cover_in_flight {
                // No cover or failed load: transition smoothly to neutral fallback without holding stale art.
                self.cover_prev_image = None;
                self.cover_cur_image = None;
                self.cover_fade_t = 1.0;
            } else {
                // New cover is actively in-flight: hold clean transition without flashing old art as current.
                self.cover_prev_image = self.cover_cur_image.clone();
                self.cover_cur_image = None;
                self.cover_fade_t = 0.0;
            }
            self.cover_cur_url = cur_art_url.clone();
        } else if self.cover_cur_image.is_none() {
            if let Some(new_img) = resolved_cover {
                self.cover_cur_image = Some(new_img);
                self.cover_fade_t = if anim_on && self.cover_prev_image.is_some() {
                    0.0
                } else {
                    1.0
                };
            } else if !cover_in_flight && self.cover_prev_image.is_some() {
                // Failed fetch: drop stale previous cover cleanly.
                self.cover_prev_image = None;
                self.cover_fade_t = 1.0;
            }
        }
        let mut cover_fading = meta_fading;
        if self.cover_fade_t < 1.0 && (self.cover_cur_image.is_some() || self.cover_cur_url.is_empty()) {
            if anim_on {
                self.cover_fade_t = (self.cover_fade_t + dt_s / 0.62).min(1.0);
                if self.cover_fade_t < 1.0 {
                    cover_fading = true;
                } else {
                    self.cover_prev_image = None;
                }
            } else {
                self.cover_fade_t = 1.0;
                self.cover_prev_image = None;
            }
        }

        // Real blurred cover backdrop (Apple Music style): baked once per track on a tiny
        // background thread (~0.4 ms, 128x128) and crossfaded cleanly with zero per-frame blur cost.
        while let Ok((gen_id, url, res_img)) = self.cover_blurred_rx.try_recv() {
            if gen_id != self.cover_blurred_gen || url != self.cover_blurred_url {
                if let Some(stale) = res_img {
                    self.cover_blurred_dropped.push(stale);
                }
                continue;
            }
            if let Some(new_b) = res_img {
                let had_prev = self.cover_cur_blurred.is_some();
                if let Some(old_prev) = self.cover_prev_blurred.take() {
                    self.cover_blurred_dropped.push(old_prev);
                }
                self.cover_prev_blurred = self.cover_cur_blurred.take();
                self.cover_cur_blurred = Some(new_b);
                self.cover_blurred_fade_t = if anim_on && had_prev { 0.0 } else { 1.0 };
                cover_fading = cover_fading || self.cover_blurred_fade_t < 1.0;
            } else {
                if let Some(old_prev) = self.cover_prev_blurred.take() {
                    self.cover_blurred_dropped.push(old_prev);
                }
                if let Some(old_cur) = self.cover_cur_blurred.take() {
                    self.cover_blurred_dropped.push(old_cur);
                }
                self.cover_blurred_fade_t = 1.0;
            }
        }
        if self.cover_cur_url.is_empty() {
            if !self.cover_blurred_url.is_empty() {
                self.cover_blurred_gen = self.cover_blurred_gen.wrapping_add(1);
                self.cover_blurred_url.clear();
                if let Some(old_prev) = self.cover_prev_blurred.take() {
                    self.cover_blurred_dropped.push(old_prev);
                }
                if let Some(old_cur) = self.cover_cur_blurred.take() {
                    self.cover_blurred_dropped.push(old_cur);
                }
                self.cover_blurred_fade_t = 1.0;
            }
        } else if self.cover_cur_url != self.cover_blurred_url
            && let Some(ref cur_img) = self.cover_cur_image
        {
            self.cover_blurred_gen = self.cover_blurred_gen.wrapping_add(1);
            let gen_id = self.cover_blurred_gen;
            let url = self.cover_cur_url.clone();
            self.cover_blurred_url = url.clone();
            let raw_bytes = cur_img.bytes().to_vec();
            let is_mono = self
                .images
                .color_class_for_url(&url)
                .is_some_and(|c| c.is_monochrome());
            let tx = self.cover_blurred_tx.clone();
            let wake = self.hub.island_wake_slot();
            std::thread::Builder::new()
                .name("nimbus-cover-blur".to_string())
                .spawn(move || {
                    let img = crate::wallpaper::build_blurred_cover_image(&raw_bytes, is_mono);
                    let _ = tx.send((gen_id, url, img));
                    rc_ui_core::wake_ui(&wake);
                })
                .ok();
        }
        if self.cover_blurred_fade_t < 1.0 {
            if anim_on {
                self.cover_blurred_fade_t = (self.cover_blurred_fade_t + dt_s / 0.58).min(1.0);
                if self.cover_blurred_fade_t < 1.0 {
                    cover_fading = true;
                } else if let Some(old_prev) = self.cover_prev_blurred.take() {
                    self.cover_blurred_dropped.push(old_prev);
                }
            } else {
                self.cover_blurred_fade_t = 1.0;
                if let Some(old_prev) = self.cover_prev_blurred.take() {
                    self.cover_blurred_dropped.push(old_prev);
                }
            }
        }
        for old_img in self.cover_blurred_dropped.drain(..) {
            window.drop_image(old_img).ok();
        }

        // Smoothly lerp ALL ambient colors, hover mood RGB, startup fade, and playback state!
        // Hold the previous stable track cover class while the next cover is still loading (prevents
        // flashing through neutral gray or WaveMood between tracks).
        // On cold startup (even when the restored track is paused!), snap immediately to the first
        // decoded cover color so the app never fades through default blue/orange.
        let is_light_theme = self.theme.classic_variant == rc_ui_core::theme::ClassicVariant::Light;
        let neutral_fallback_acc = if is_light_theme {
            [144, 144, 144, 255]
        } else {
            [112, 112, 112, 255]
        };
        let cur_cover_class = if snap.current_track.is_some() {
            self.images.color_class_for_url(&self.cover_cur_url)
        } else {
            None
        };
        let cur_cover_palette = if snap.current_track.is_some() {
            self.images.palette_for_url(&self.cover_cur_url)
        } else {
            None
        };
        let cur_cover_grid = if snap.current_track.is_some() {
            self.images.grid_for_url(&self.cover_cur_url)
        } else {
            None
        };
        let mut snap_cover_palette = false;
        let effective_cover_class = if let Some(cls) = cur_cover_class {
            if !self.cover_palette_snapped {
                self.cover_palette_snapped = true;
                snap_cover_palette = true;
            }
            self.last_stable_cover_class = Some(cls);
            self.last_stable_cover_palette = cur_cover_palette
                .or_else(|| Some(rc_ui_core::theme::CoverPalette::neutral_for(cls)));
            self.last_stable_cover_grid = cur_cover_grid;
            self.last_stable_accent = cls.chromatic_accent().map(|c| [c[0], c[1], c[2]]);
            Some(cls)
        } else if snap.current_track.is_some() && cover_in_flight {
            self.last_stable_cover_class
        } else {
            self.last_stable_cover_class = None;
            self.last_stable_cover_palette = None;
            self.last_stable_cover_grid = None;
            self.last_stable_accent = None;
            None
        };
        let effective_cover_palette = if snap.current_track.is_some() {
            self.last_stable_cover_palette
        } else {
            None
        };
        let effective_cover_grid = if snap.current_track.is_some() {
            self.last_stable_cover_grid
        } else {
            None
        };
        let target_acc = if let Some(cls) = effective_cover_class {
            cls.backdrop_accent(is_light_theme)
        } else {
            neutral_fallback_acc
        };
        let [target_p1, target_p2, target_p3] = effective_cover_palette
            .map(|p| p.backdrop_colors(is_light_theme))
            .unwrap_or_else(|| {
                let b = [target_acc[0], target_acc[1], target_acc[2]];
                [b, b, b]
            });
        // Calm ~750ms exponential lerp on track switches; instant snap on first cover after launch.
        const BG_ACCENT_TAU_S: f32 = 0.75;
        let lerp_k = if anim_on && !snap_cover_palette {
            1.0 - (-dt_s / BG_ACCENT_TAU_S).exp()
        } else {
            1.0
        };
        let mut accent_animating = false;
        for c in 0..3 {
            let diff = target_p1[c] as f32 - self.animated_accent[c];
            if diff.abs() > 0.5 && anim_on && !snap_cover_palette {
                self.animated_accent[c] += diff * lerp_k;
                accent_animating = true;
            } else {
                self.animated_accent[c] = target_p1[c] as f32;
            }
            let diff2 = target_p2[c] as f32 - self.animated_accent_2[c];
            if diff2.abs() > 0.5 && anim_on && !snap_cover_palette {
                self.animated_accent_2[c] += diff2 * lerp_k;
                accent_animating = true;
            } else {
                self.animated_accent_2[c] = target_p2[c] as f32;
            }
            let diff3 = target_p3[c] as f32 - self.animated_accent_3[c];
            if diff3.abs() > 0.5 && anim_on && !snap_cover_palette {
                self.animated_accent_3[c] += diff3 * lerp_k;
                accent_animating = true;
            } else {
                self.animated_accent_3[c] = target_p3[c] as f32;
            }
        }
        let _ = effective_cover_grid;
        // Hover cover mood color: lerp RGB smoothly AND keep last hovered color while alpha fades out!
        let mut mood_animating = false;
        if let Some(hov) = self.hovered_cover_accent {
            let mood_rgb_k = if anim_on { 1.0 - (-3.2 * dt_s).exp() } else { 1.0 };
            for c in 0..3 {
                let diff = hov[c] as f32 - self.animated_mood_rgb[c];
                if diff.abs() > 0.5 && anim_on {
                    self.animated_mood_rgb[c] += diff * mood_rgb_k;
                    mood_animating = true;
                } else {
                    self.animated_mood_rgb[c] = hov[c] as f32;
                }
            }
        }
        let target_mood = if self.hub.prefs.glass_mood_lens && self.hovered_cover_accent.is_some() {
            1.0
        } else {
            0.0
        };
        let mood_diff = target_mood - self.hovered_mood_alpha;
        if mood_diff.abs() > 0.006 && anim_on {
            self.hovered_mood_alpha += mood_diff * (1.0 - (-3.6 * dt_s).exp());
            mood_animating = true;
        } else {
            self.hovered_mood_alpha = target_mood;
        }

        // Smooth startup & cover-presence & play/pause energy lerps
        let startup_diff = 1.0 - self.animated_startup_alpha;
        if startup_diff.abs() > 0.005 && anim_on && !snap_cover_palette {
            self.animated_startup_alpha += startup_diff * (1.0 - (-2.0 * dt_s).exp());
            accent_animating = true;
        } else {
            self.animated_startup_alpha = 1.0;
        }
        let target_playing = if snap.state.is_active() { 1.0 } else { 0.0 };
        let play_diff = target_playing - self.animated_is_playing;
        if play_diff.abs() > 0.008 && anim_on {
            self.animated_is_playing += play_diff * (1.0 - (-2.2 * dt_s).exp());
            accent_animating = true;
        } else {
            self.animated_is_playing = target_playing;
        }
        let target_cover_a = if self.karaoke_mode {
            0.94
        } else if snap.current_track.is_some() {
            0.78
        } else {
            0.28
        };
        let cov_diff = target_cover_a - self.animated_cover_alpha;
        if cov_diff.abs() > 0.006 && anim_on && !snap_cover_palette {
            self.animated_cover_alpha += cov_diff * (1.0 - (-1.6 * dt_s).exp());
            accent_animating = true;
        } else {
            self.animated_cover_alpha = target_cover_a;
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
            effective_cover_class,
            self.hub.prefs.transparent_window,
            self.safe_mode,
        );
        self.sync_jam_and_presence(&snap);
        self.sync_island_state(&snap, &pal, window, cx);

        let is_lite = self.hub.prefs.performance_profile.is_lite();
        let like_pulse = self
            .like_pulse_at
            .map(|at| (1.0 - at.elapsed().as_secs_f32() / 0.85).clamp(0.0, 1.0))
            .unwrap_or(0.0);
        if like_pulse <= 0.001 {
            self.like_pulse_at = None;
        }
        let win_focused = window.is_window_active();
        let gm_active = self.game_mode_active
            && !(self.hub.prefs.game_mode == GameMode::AutoFullscreen && win_focused);
        let active_audio_anim = snap.state.is_active() && !is_lite && anim_on && !gm_active;
        let win_minimized = cur_sz[0] < 16.0 || cur_sz[1] < 16.0;
        let active_season = self.season_state.active_season(self.season_mode);
        let signing_in_overlay = matches!(self.hub.auth, AuthPhase::SigningIn);
        let season_anim_active = active_season.is_active()
            && anim_on
            && !gm_active
            && win_focused
            && !win_minimized
            && !signing_in_overlay;
        if season_anim_active {
            self.season_state.step(dt_s, active_season);
        }
        let hover_animating = !gm_active
            && (crate::views::has_active_hover_animations()
                || crate::views::has_active_press_animations()
                || crate::views::has_active_tab_transitions()
                || shell::is_topbar_collapse_animating());
        let ambient_eligible = self.hub.prefs.ambient_canvas
            && matches!(self.hub.auth, AuthPhase::Authenticated(_))
            && (self.karaoke_mode
                || (self.hub.prefs.now_playing_side != NowPlayingSide::Hidden
                    && cur_sz[0] >= 1080.0
                    && !self.queue_open))
            && snap.current_track.is_some()
            && anim_on
            && !is_lite
            && !gm_active
            && win_focused
            && !win_minimized;
        let ambient_playing_now = ambient_eligible && snap.state.is_active();
        if ambient_eligible {
            // Monotonic phase accumulator synchronized directly with the frame clock:
            // very calm slow breath on pause, slightly richer cinematic Ken Burns while playing.
            let step_dt = if self.ambient_was_playing {
                self.frame_dt_s.clamp(0.0, 0.05)
            } else {
                0.0
            };
            let rate = if ambient_playing_now { 0.52 } else { 0.22 };
            self.ambient_anim_time_s =
                (self.ambient_anim_time_s + step_dt * rate).rem_euclid(std::f32::consts::TAU * 100.0);
        }
        self.ambient_was_playing = ambient_eligible;
        if !ambient_eligible {
            crate::views::shell::pause_ambient_canvas();
        }
        let ambient_animating = ambient_eligible;
        let live_pulse_active = !is_lite
            && anim_on
            && !gm_active
            && win_focused
            && (self.hub.jam_room.is_some()
                || (self.hub.page == NavPage::Friends && !self.hub.live_friends.is_empty()));
        // Heavily smoothed track energy EMA (~0.72s time constant) exclusively for gentle
        // lava-lamp radius breathing — NEVER drives background brightness or color flashes.
        let wave_playing_now = snap.personal_wave && snap.state.is_active() && !is_lite && !gm_active;
        let audio_playing_now = snap.state.is_active() && !is_lite && !gm_active;
        // True physical lava lamp keeps drifting calmly even when paused/stopped on Home;
        // pauses only on minimize, focus loss, leaving Home, karaoke, Game Mode, Lite, or anims off.
        let lava_anim_active = matches!(self.hub.auth, AuthPhase::Authenticated(_))
            && !self.karaoke_mode
            && self.hub.page == NavPage::Home
            && !win_minimized
            && win_focused
            && !gm_active
            && !is_lite
            && anim_on;
        let stats_anim_active = matches!(self.hub.auth, AuthPhase::Authenticated(_))
            && !self.karaoke_mode
            && self.hub.page == NavPage::Stats
            && !win_minimized
            && win_focused
            && !gm_active
            && !is_lite
            && anim_on;
        // Restore user's saved main track (paused, untouched) and release Recap prebuffers
        // whenever leaving Year Recap or Reels. Recap audio is now warmed lazily on entering Stats.
        if self.hub.page != NavPage::Stats {
            crate::views::pages::stats::on_leave_recap(self);
        }
        if self.hub.page != NavPage::Reels {
            crate::views::pages::reels::on_leave_reels(self);
        }
        let friends_anim_active = self.hub.page == NavPage::Friends
            && crate::views::pages::friends::is_friend_panel_animating();
        let settings_anim_active = self.hub.page == NavPage::Settings
            && crate::views::settings::is_settings_animating();
        let wave_upnext_anim_active = self.hub.page == NavPage::Home
            && crate::views::pages::home::is_wave_upnext_animating();
        let jam_anim_active = crate::views::overlays::step_jam_anim(self, dt_s, anim_on);
        // Snow (`season_anim_active`) is always throttled to 30 FPS (15 FPS Lite) instead of
        // burning full 144-240 Hz VSync. Slow idle ambient/lava/stats/live-pulse animations also
        // throttle to ~30 FPS while paused, keeping full monitor refresh rate when playing/interacting.
        let bg_slow_anim = !win_minimized
            && !gm_active
            && (season_anim_active
                || (!snap.state.is_active()
                    && (ambient_animating
                        || lava_anim_active
                        || stats_anim_active
                        || live_pulse_active)));
        let high_hz = !win_minimized
            && !gm_active
            && ((self.anims.has_active() && anim_on)
                || scrolling_active
                || springs_active
                || accent_animating
                || mood_animating
                || lyrics_animating
                || queue_animating
                || spectrum_animating
                || cover_fading
                || track_switch_animating
                || context_menu_animating
                || comments_animating
                || hover_animating
                || (snap.state.is_active()
                    && (ambient_animating
                        || lava_anim_active
                        || stats_anim_active
                        || live_pulse_active))
                || friends_anim_active
                || settings_anim_active
                || wave_upnext_anim_active
                || jam_anim_active
                || (snap.wave_loading && self.hub.page == NavPage::Home && anim_on)
                || snap.state == rc_audio::PlayState::Loading
                || (like_pulse > 0.001 && anim_on)
                || (active_audio_anim && (win_focused || self.karaoke_mode)));

        // Gate heavy realtime FFT + 4-band Butterworth filterbank in rc-audio to only when
        // audio is actively playing and a visible consumer (UI visualizers/lava/karaoke/island) needs it.
        let spectrum_needed = !gm_active
            && snap.state.is_active()
            && ((!win_minimized && (win_focused || self.karaoke_mode) && (!is_lite || self.karaoke_mode))
                || self.island_enabled);
        self.audio.set_spectrum_enabled(spectrum_needed);

        self.lava_anim_active = lava_anim_active;
        // Real pre-gain, pre-FX 4-band auto-gained audio features from rc-audio (independent of DSP/FX).
        let raw_sub = if audio_playing_now {
            snap.sub_bass_energy.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let raw_kick = if audio_playing_now {
            snap.kick_energy.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let raw_mid_e = if audio_playing_now {
            snap.mid_energy.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let raw_high_e = if audio_playing_now {
            snap.high_energy.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let raw_rms_e = if audio_playing_now {
            snap.rms_energy.clamp(0.0, 1.0)
        } else {
            0.0
        };
        if anim_on && !gm_active {
            // Sub (25-72 Hz): heavy wax pool swell & bottom bulb glow.
            let sub_tau = if raw_sub > self.lava_sub { 0.075 } else { 0.420 };
            let sub_k = 1.0 - (-dt_s / sub_tau).exp();
            self.lava_sub += (raw_sub - self.lava_sub) * sub_k;
            if !audio_playing_now && self.lava_sub < 0.002 {
                self.lava_sub = 0.0;
            }

            // Kick (72-185 Hz): smooth elastic blob swell & gentle buoyancy push.
            let kick_tau = if raw_kick > self.lava_bass { 0.048 } else { 0.340 };
            let kick_k = 1.0 - (-dt_s / kick_tau).exp();
            self.lava_bass += (raw_kick - self.lava_bass) * kick_k;
            if !audio_playing_now && self.lava_bass < 0.002 {
                self.lava_bass = 0.0;
            }

            // Smooth velvet cover zoom breathing EMA: ~82 ms attack / ~360 ms release
            // driven by sub-bass (25-72 Hz) + full kick/punch (72-185 Hz).
            let low_for_cover = raw_sub.max(raw_kick);
            let cb_tau = if low_for_cover > self.cover_bass { 0.082 } else { 0.360 };
            let cb_k = 1.0 - (-dt_s / cb_tau).exp();
            self.cover_bass += (low_for_cover - self.cover_bass) * cb_k;
            if !audio_playing_now && self.cover_bass < 0.002 {
                self.cover_bass = 0.0;
            }

            // Mid (250-2000 Hz, vocals/snare/synths): viscous ~55 ms attack / ~340 ms release.
            let mid_tau = if raw_mid_e > self.lava_mid { 0.055 } else { 0.340 };
            let mid_k = 1.0 - (-dt_s / mid_tau).exp();
            self.lava_mid += (raw_mid_e - self.lava_mid) * mid_k;
            if !audio_playing_now && self.lava_mid < 0.002 {
                self.lava_mid = 0.0;
            }

            // High (2500-9000 Hz, hats/claps): calm ~38 ms attack / ~260 ms release (no hi-hat jitter).
            let high_tau = if raw_high_e > self.lava_high { 0.038 } else { 0.260 };
            let high_k = 1.0 - (-dt_s / high_tau).exp();
            self.lava_high += (raw_high_e - self.lava_high) * high_k;
            if !audio_playing_now && self.lava_high < 0.002 {
                self.lava_high = 0.0;
            }

            let rms_k = 1.0 - (-dt_s / 0.280).exp();
            self.lava_rms += (raw_rms_e - self.lava_rms) * rms_k;
            if !audio_playing_now && self.lava_rms < 0.002 {
                self.lava_rms = 0.0;
            }

            // Buoyancy impulse lifts rising wax smoothly on kick/sub hits.
            let target_buoy = (self.lava_bass * 0.65 + self.lava_sub * 0.25 + self.lava_rms * 0.10).clamp(0.0, 1.0);
            let buoy_tau = if target_buoy > self.lava_buoyancy { 0.16 } else { 0.68 };
            let buoy_k = 1.0 - (-dt_s / buoy_tau).exp();
            self.lava_buoyancy += (target_buoy - self.lava_buoyancy) * buoy_k;
            if !audio_playing_now && self.lava_buoyancy < 0.002 {
                self.lava_buoyancy = 0.0;
            }

            let play_tgt = if audio_playing_now { 1.0 } else { 0.0 };
            let pm_k = 1.0 - (-dt_s / 0.45).exp();
            self.lava_play_mix += (play_tgt - self.lava_play_mix) * pm_k;
            if (play_tgt - self.lava_play_mix).abs() < 0.004 {
                self.lava_play_mix = play_tgt;
            }
        } else {
            self.lava_sub = 0.0;
            self.lava_bass = 0.0;
            self.cover_bass = 0.0;
            self.lava_mid = 0.0;
            self.lava_high = 0.0;
            self.lava_rms = 0.0;
            self.lava_buoyancy = 0.0;
            self.lava_play_mix = 0.0;
        }

        if lava_anim_active {
            // Monotonic f64 clocks with zero jump on resume from pause/minimize/focus-loss/tab-switch.
            let step_dt = if self.lava_was_active {
                dt_s.clamp(0.0, 0.05) as f64
            } else {
                0.0
            };
            self.lava_time_s += step_dt;
            // Calm 0.55x flow on pause/idle; mids gently accelerate convection during vocals/synths.
            let energy_drive =
                (self.lava_mid * 0.65 + self.lava_bass * 0.24 + self.lava_rms * 0.18).clamp(0.0, 1.0);
            let conv_speed =
                (0.55 + 0.20 * self.lava_play_mix + energy_drive * 0.72).clamp(0.55, 1.95) as f64;
            self.lava_conv_phase += step_dt * conv_speed;
            self.lava_mid_phase += step_dt * (0.40 + self.lava_mid * 1.15) as f64;
            self.lava_high_phase += step_dt * (0.30 + self.lava_high * 0.90) as f64;
        }
        self.lava_was_active = lava_anim_active;
        let raw_overall_energy = if wave_playing_now {
            self.lava_rms.max(raw_sub * 0.60).max(raw_kick * 0.65).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let lava_e_k = if anim_on && !gm_active {
            1.0 - (-dt_s / 0.55).exp()
        } else {
            1.0
        };
        self.lava_energy += (raw_overall_energy - self.lava_energy) * lava_e_k;
        if !wave_playing_now && self.lava_energy < 0.002 {
            self.lava_energy = 0.0;
        }
        let target_wave_mix = if snap.personal_wave && snap.current_track.is_some() {
            1.0
        } else {
            0.0
        };
        let wm_k = if anim_on {
            1.0 - (-dt_s / 0.65).exp()
        } else {
            1.0
        };
        self.lava_wave_mix += (target_wave_mix - self.lava_wave_mix) * wm_k;
        if (target_wave_mix - self.lava_wave_mix).abs() < 0.004 {
            self.lava_wave_mix = target_wave_mix;
        }

        // Smoothly damped audio metrics (never injected into the global backdrop shader).
        let raw_bass = if snap.state.is_active() && !is_lite && !gm_active {
            ((snap.spectrum[0] + snap.spectrum[1] + snap.spectrum[2] + snap.spectrum[3]) * 0.25)
                .clamp(0.0, 1.0)
        } else {
            0.0
        };
        let raw_mid = if snap.state.is_active() && !is_lite && !gm_active {
            ((snap.spectrum[6] + snap.spectrum[7] + snap.spectrum[8] + snap.spectrum[9]) * 0.25)
                .clamp(0.0, 1.0)
        } else {
            0.0
        };
        let energy_k = if anim_on && !gm_active {
            1.0 - (-dt_s / 0.72).exp()
        } else {
            1.0
        };
        self.animated_bass += (raw_bass - self.animated_bass) * energy_k;
        self.animated_mid += (raw_mid - self.animated_mid) * energy_k;
        let local_hour = chrono::Local::now().hour();
        let time_warmth: [f32; 4] = if self.hub.prefs.time_atmosphere && effective_cover_class.is_none() {
            match local_hour {
                6..=10 => [0.22, 0.16, 0.08, 0.03],   // subtle morning warmth
                11..=16 => [0.06, 0.12, 0.22, 0.025], // crisp daylight sky
                17..=20 => [0.22, 0.12, 0.14, 0.035], // gentle evening glow
                _ => [0.04, 0.06, 0.16, 0.03],        // calm midnight indigo
            }
        } else {
            [0.0, 0.0, 0.0, 0.0]
        };
        // Compute active main-stage insets once so Top Nav, Main Stage ("Моя волна"), and Bottom Dock share ONE center axis!
        let side = self.hub.prefs.now_playing_side;
        let show_np = matches!(self.hub.auth, AuthPhase::Authenticated(_))
            && !self.karaoke_mode
            && self.hub.page != NavPage::Stats
            && cur_sz[0] >= 1080.0
            && !self.queue_open
            && snap.current_track.is_some();
        let left_inset = if show_np && side == NowPlayingSide::Left { 316.0 } else { 0.0 };
        let right_inset = if self.queue_open && !self.karaoke_mode {
            340.0
        } else if show_np && side == NowPlayingSide::Right {
            316.0
        } else {
            0.0
        };
        self.stage_insets = [left_inset, right_inset];

        // "Моя волна" now renders its own clipped native GPUI lava-lamp canvas; keep global stage wash off.
        let wave_rect_uv = [0.0; 4];
        let bd_alpha = if self.hub.prefs.transparent_window
            && !self.safe_mode
            && self.theme.studio.dwm_backdrop != rc_ui_core::theme::DwmBackdrop::Solid
        {
            if pal.is_light { 0.80 } else { 0.84 }
        } else {
            1.0
        };
        let t_shader = if anim_on && !gm_active {
            self.start_instant.elapsed().as_secs_f32()
        } else {
            0.0
        };
        let has_custom_wallpaper = self.theme.studio.use_custom_colors
            && self.theme.studio.wallpaper.kind != rc_ui_core::theme::WallpaperKind::Default
            && !self.safe_mode;
        crate::shader_bridge::set_nimbus_shader_state(crate::shader_bridge::NimbusShaderState {
            enabled: !pal.is_legacy && !self.safe_mode && !gm_active && !has_custom_wallpaper,
            is_light: pal.is_light,
            time_secs: t_shader,
            backdrop_alpha: bd_alpha,
            accent_primary: [
                self.animated_mood_rgb[0] / 255.0,
                self.animated_mood_rgb[1] / 255.0,
                self.animated_mood_rgb[2] / 255.0,
                if gm_active {
                    0.0
                } else {
                    self.hovered_mood_alpha * 0.62 * self.animated_startup_alpha
                },
            ],
            accent_secondary: time_warmth,
            cover_tint: [
                pal.accent_rgb[0] as f32 / 255.0,
                pal.accent_rgb[1] as f32 / 255.0,
                pal.accent_rgb[2] as f32 / 255.0,
                self.animated_cover_alpha * self.animated_startup_alpha,
            ],
            cover_tint_2: [
                (self.animated_accent_2[0] / 255.0).clamp(0.0, 1.0),
                (self.animated_accent_2[1] / 255.0).clamp(0.0, 1.0),
                (self.animated_accent_2[2] / 255.0).clamp(0.0, 1.0),
                self.animated_cover_alpha * self.animated_startup_alpha,
            ],
            cover_tint_3: [
                (self.animated_accent_3[0] / 255.0).clamp(0.0, 1.0),
                (self.animated_accent_3[1] / 255.0).clamp(0.0, 1.0),
                (self.animated_accent_3[2] / 255.0).clamp(0.0, 1.0),
                self.animated_cover_alpha * self.animated_startup_alpha,
            ],
            // Leave the mushy 4x4 grid off; the real creamy 128x128 blurred cover renders directly behind UI.
            cover_grid: [[0.0f32; 4]; 16],
            wave_rect_uv,
            mouse_uv: [
                self.mouse_pos[0] / cur_sz[0].max(1.0),
                self.mouse_pos[1] / cur_sz[1].max(1.0),
            ],
            // Global background stays calm (zero strobe); gentle smoothed mid warmth lifts silk ribbon.
            bass_energy: 0.0,
            mid_energy: if gm_active { 0.0 } else { self.lava_mid * 0.65 },
            like_pulse: if gm_active { 0.0 } else { like_pulse },
            is_playing: if gm_active { 0.0 } else { self.animated_is_playing },
            wave_intensity: 0.0,
            glass_refraction: if is_lite || gm_active { 0.4 } else { 1.05 },
            glass_dispersion: if is_lite || gm_active { 0.0 } else { 0.36 },
        });
        // Reset cover UV & recap shader state before `render()` paints the active frame.
        crate::shader_bridge::set_nimbus_cover_uv_state(Default::default());
        crate::shader_bridge::set_nimbus_recap_state(Default::default());
        let lava_pal = crate::views::pages::home::step_lava_palette(
            dt_s,
            self.wave_filter.mood,
            self.wave_filter.character,
            effective_cover_class,
            effective_cover_palette,
            anim_on && !gm_active && !win_minimized && win_focused,
            snap_cover_palette,
        );
        crate::shader_bridge::set_nimbus_lava_state(crate::shader_bridge::NimbusLavaState {
            enabled: !pal.is_legacy && !self.safe_mode && !gm_active && !is_lite,
            is_light: pal.is_light,
            time_secs: self.lava_time_s as f32,
            conv_phase: self.lava_conv_phase as f32,
            play_mix: self.lava_play_mix,
            liquid_top: lava_pal.liquid_top_norm(),
            liquid_bot: lava_pal.liquid_bot_norm(),
            wax_hot: lava_pal.wax_hot_norm(),
            wax_cool: lava_pal.wax_cool_norm(),
            bulb_glow: lava_pal.bulb_glow_norm(),
            sub_swell: if gm_active { 0.0 } else { self.lava_sub },
            kick_punch: if gm_active { 0.0 } else { self.lava_bass },
            mid_warmth: if gm_active { 0.0 } else { self.lava_mid },
            high_sparkle: if gm_active { 0.0 } else { self.lava_high },
            energy_rms: if gm_active { 0.0 } else { self.lava_rms },
            buoyancy: if gm_active { 0.0 } else { self.lava_buoyancy },
            mid_phase: self.lava_mid_phase as f32,
            high_phase: self.lava_high_phase as f32,
        });
        let pacing = {
            let base = compute_frame_pacing(FrameScheduleInput {
                monitor_hz,
                fps_limit: self.hub.prefs.fps_limit,
                animations_active: high_hz,
                recent_interaction: false,
                playing_audio: snap.state.is_active(),
                visualizer_visible: !gm_active
                    && (self.karaoke_mode
                        || (self.hub.page == NavPage::Settings && snap.state.is_active())),
                focused: win_focused,
                hidden_or_minimized: win_minimized,
                widgets_active: self.island_enabled,
                battery_or_game_mode: gm_active,
                ultra_lite: gm_active,
                lite: is_lite,
                has_pending_work: has_more_hub || has_more_img || img_m.in_flight > 0,
            });
            let cap_after = |cur: FramePacing, ms: u64| match cur {
                FramePacing::Immediate => FramePacing::Immediate,
                FramePacing::AfterMs(old) => FramePacing::AfterMs(old.min(ms)),
                FramePacing::Idle => FramePacing::AfterMs(ms),
            };
            let in_jam = self.hub.jam_room.is_some();
            let mut out = base;
            if in_jam && !high_hz {
                out = cap_after(out, 250);
            }
            if bg_slow_anim && !high_hz {
                // Smooth ~30 FPS (15 FPS Lite) for snow & calm paused ambient/lava without burning 144-240 Hz.
                // Use 29ms (instead of 33ms) so OS timer jitter on 60Hz displays lands cleanly on the
                // 33.3ms (2-VSync) slot instead of slipping to 50.0ms (3-VSync / 20 FPS).
                let target_ms = if is_lite { 62 } else { 29 };
                out = cap_after(out, target_ms);
            }
            if self.theme.studio.use_custom_colors
                && matches!(
                    self.theme.studio.wallpaper.kind,
                    rc_ui_core::theme::WallpaperKind::VideoMp4
                        | rc_ui_core::theme::WallpaperKind::ShaderPreset
                )
                && !win_minimized
                && !gm_active
                && !is_lite
                && (!self.theme.studio.wallpaper.pause_unfocused || win_focused)
                && !high_hz
            {
                let target_ms = if self.theme.studio.wallpaper.kind
                    == rc_ui_core::theme::WallpaperKind::VideoMp4
                {
                    40
                } else {
                    66
                };
                out = cap_after(out, target_ms);
            }
            if matches!(self.hub.auth, AuthPhase::SigningIn | AuthPhase::CheckingSaved)
                && win_focused
                && !win_minimized
                && !high_hz
            {
                // Gentle ~18 FPS spinner while WebView2 sign-in window is open so DWM/GPU stays smooth.
                out = cap_after(out, 55);
            }
            if self.active_field != ActiveTextField::None && win_focused && !high_hz {
                // Keep text cursor blinking crisply at 2 Hz instead of 240 Hz.
                out = cap_after(out, 500);
            }
            out
        };
        self.schedule_frame_ticker(pacing, high_hz, monitor_hz, window, cx);

        let zen_t = self
            .anims
            .value(AnimSlot::ZenOverlay, if self.karaoke_mode { 1.0 } else { 0.0 })
            .clamp(0.0, 1.0);
        self.karaoke_anim = zen_t;
        let show_karaoke_layer = self.karaoke_mode || zen_t > 0.004;
        let karaoke_fully_opaque = self.karaoke_mode && zen_t >= 0.996;

        let content: gpui::AnyElement = if !matches!(self.hub.auth, AuthPhase::Authenticated(_)) {
            div()
                .relative()
                .size_full()
                .children(season::render_season_backdrop(
                    active_season,
                    self.season_state.anim_time_s,
                    &pal,
                ))
                .child(div().size_full().child(auth::render_auth_screen(self, &pal, cx)))
                .child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .right_0()
                        .child(shell::render_window_controls_only(self, &pal, cx)),
                )
                .into_any_element()
        } else if karaoke_fully_opaque {
            overlays::render_karaoke_view(self, &snap, &pal, cx)
        } else {
            let side = self.hub.prefs.now_playing_side;
            let show_np = cur_sz[0] >= 1080.0
                && self.hub.page != NavPage::Stats
                && self.hub.page != NavPage::Reels
                && !self.queue_open
                && snap.current_track.is_some();
            let page_t = self.anims.value(AnimSlot::PageSwitch, 1.0).clamp(0.0, 1.0);
            let page_opacity = if anim_on { 0.35 + page_t * 0.65 } else { 1.0 };
            let page_slide = if anim_on { (1.0 - page_t) * 14.0 } else { 0.0 };

            let main_stage = div()
                .relative()
                .flex_1()
                .min_w_0()
                .h_full()
                .overflow_hidden()
                .child(
                    div()
                        .size_full()
                        .min_w_0()
                        .overflow_hidden()
                        .pt(px(page_slide))
                        .opacity(page_opacity)
                        .child(pages::render_active_page(self, &snap, &pal, cx)),
                );

            let mut middle = div()
                .size_full()
                .min_w_0()
                .overflow_hidden()
                .flex();
            if show_np && side == NowPlayingSide::Left {
                middle = middle.child(shell::render_now_playing_panel(self, &snap, &pal, cx));
            }
            middle = middle.child(main_stage);
            if show_np && side == NowPlayingSide::Right {
                middle = middle.child(shell::render_now_playing_panel(self, &snap, &pal, cx));
            }
            if self.queue_anim > 0.01 {
                middle = middle.child(overlays::render_queue_drawer(self, &snap, &pal, cx));
            }
            let hide_bottom_dock = matches!(self.hub.page, NavPage::Stats | NavPage::Reels);
            div()
                .relative()
                .size_full()
                .child(middle)
                .children(season::render_season_backdrop(
                    active_season,
                    self.season_state.anim_time_s,
                    &pal,
                ))
                .child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .right_0()
                        .child(top_gradient_scrim(&pal)),
                )
                .children((!hide_bottom_dock).then(|| {
                    div()
                        .absolute()
                        .bottom_0()
                        .left_0()
                        .right_0()
                        .child(bottom_gradient_scrim(&pal))
                }))
                .child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .right_0()
                        .child(shell::render_topbar(self, &pal, cx)),
                )
                .children((!hide_bottom_dock).then(|| {
                    div()
                        .absolute()
                        .bottom(px(20.0))
                        .left_0()
                        .right_0()
                        .child(shell::render_bottom_player(self, &snap, &pal, cx))
                }))
                .children(if show_karaoke_layer {
                    Some(
                        div()
                            .absolute()
                            .inset_0()
                            .child(overlays::render_karaoke_view(self, &snap, &pal, cx)),
                    )
                } else {
                    None
                })
                .into_any_element()
        };

        // Drain completed async theme publish/import jobs.
        while let Ok(msg) = self.theme_async_rx.try_recv() {
            match msg {
                ThemeAsyncResult::Published { code, asset_id } => {
                    if let Some(aid) = asset_id {
                        self.theme.studio.wallpaper.server_asset_id = Some(aid);
                    }
                    self.theme.studio.shared_key = Some(code.clone());
                    let snap_cfg = self.theme.studio.clone();
                    self.save_preset_to_my_themes(snap_cfg);
                    self.theme_last_exported_key = Some(code.clone());
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(code.clone()));
                    self.hub.push_toast_with_kind(
                        rc_ui_core::hub::ToastKind::Success,
                        format!("{} {code}", rc_ui_core::i18n::loc("Theme saved! Key copied:", "Тема сохранена! Ключ скопирован:")),
                    );
                }
                ThemeAsyncResult::Imported { code, mut config } => {
                    config.shared_key = Some(code.clone());
                    self.theme.mode = UiMode::CustomGlassStudio;
                    self.theme.studio = (*config).clone();
                    self.theme_last_exported_key = Some(code.clone());
                    self.save_preset_to_my_themes(*config);
                    self.theme_key_input.clear();
                    self.hub.push_toast_with_kind(
                        rc_ui_core::hub::ToastKind::Success,
                        format!("{} {code}", rc_ui_core::i18n::loc("Applied theme", "Применена тема")),
                    );
                }
                ThemeAsyncResult::Error(err) => {
                    self.hub.push_toast_with_kind(rc_ui_core::hub::ToastKind::Error, err);
                }
            }
        }

        // Sync custom wallpaper / live MP4 player and free retired GPU frames.
        let wp_paused = win_minimized
            || gm_active
            || is_lite
            || (self.theme.studio.wallpaper.pause_unfocused && !win_focused);
        let themes_dir = self.hub.api.storage().paths().themes_dir.clone();
        self.wallpaper_player
            .sync_config(&self.theme.studio.wallpaper, &themes_dir, wp_paused);
        for old_img in self.wallpaper_player.drain_dropped_images() {
            window.drop_image(old_img).ok();
        }
        let custom_wp_layer: Option<gpui::AnyElement> =
            if self.theme.studio.use_custom_colors && !self.safe_mode {
                let wp = &self.theme.studio.wallpaper;
                let scrim_rgb = if pal.is_light { [248, 248, 252] } else { [8, 8, 12] };
                let scrim_a = (wp.scrim_opacity.clamp(0.0, 0.88) * 255.0).round() as u8;
                match wp.kind {
                    rc_ui_core::theme::WallpaperKind::Default => None,
                    rc_ui_core::theme::WallpaperKind::ShaderPreset => {
                        let (top, bot, _glow) = crate::wallpaper::WallpaperPlayer::preset_gradient(
                            wp.shader_preset,
                            pal.is_light,
                            self.wallpaper_player.anim_phase(),
                        );
                        Some(
                            div()
                                .absolute()
                                .inset_0()
                                .bg(gpui::linear_gradient(
                                    135.0,
                                    gpui::linear_color_stop(rgba_u8(top[0], top[1], top[2], 255), 0.0),
                                    gpui::linear_color_stop(rgba_u8(bot[0], bot[1], bot[2], 255), 1.0),
                                ))
                                .into_any_element(),
                        )
                    }
                    rc_ui_core::theme::WallpaperKind::Image
                    | rc_ui_core::theme::WallpaperKind::VideoMp4 => {
                        let base_bg = rgba_u8(
                            self.theme.studio.bg_tint[0],
                            self.theme.studio.bg_tint[1],
                            self.theme.studio.bg_tint[2],
                            255,
                        );
                        let img_el = self.wallpaper_player.current_image().map(|img| {
                            gpui::img(std::sync::Arc::clone(img))
                                .size_full()
                                .object_fit(gpui::ObjectFit::Cover)
                        });
                        Some(
                            div()
                                .absolute()
                                .inset_0()
                                .bg(base_bg)
                                .children(img_el)
                                .child(
                                    div()
                                        .absolute()
                                        .inset_0()
                                        .bg(rgba_u8(scrim_rgb[0], scrim_rgb[1], scrim_rgb[2], scrim_a)),
                                )
                                .into_any_element(),
                        )
                    }
                }
            } else {
                None
            };

        let blurred_cover_layer: Option<gpui::AnyElement> =
            if custom_wp_layer.is_none()
                && !pal.is_legacy
                && !self.safe_mode
                && !gm_active
                && (self.cover_cur_blurred.is_some() || self.cover_prev_blurred.is_some())
            {
                let t = self.cover_blurred_fade_t.clamp(0.0, 1.0);
                let eased = t * t * (3.0 - 2.0 * t);
                let prev_el = (eased < 0.995)
                    .then(|| self.cover_prev_blurred.clone())
                    .flatten()
                    .map(|img| {
                        div()
                            .absolute()
                            .inset_0()
                            .opacity(1.0 - eased)
                            .child(
                                gpui::img(img)
                                    .size_full()
                                    .object_fit(gpui::ObjectFit::Cover),
                            )
                    });
                let cur_el = self.cover_cur_blurred.clone().map(|img| {
                    div()
                        .absolute()
                        .inset_0()
                        .opacity(eased)
                        .child(
                            gpui::img(img)
                                .size_full()
                                .object_fit(gpui::ObjectFit::Cover),
                        )
                });
                // Balanced frosted readability scrim: dark enough for crisp text & cards,
                // transparent enough that the real cover art shines unmistakably behind everything.
                let veil_bg = if pal.is_light {
                    rgba_u8(246, 246, 249, 102)
                } else {
                    rgba_u8(10, 10, 12, 126)
                };
                let vig_edge = if pal.is_light {
                    rgba_u8(238, 238, 244, 56)
                } else {
                    rgba_u8(6, 6, 8, 128)
                };
                Some(
                    div()
                        .absolute()
                        .inset_0()
                        .overflow_hidden()
                        .children(prev_el)
                        .children(cur_el)
                        .child(div().absolute().inset_0().bg(veil_bg))
                        .child(
                            div()
                                .absolute()
                                .inset_0()
                                .bg(gpui::linear_gradient(
                                    180.0,
                                    gpui::linear_color_stop(rgba_u8(0, 0, 0, 0), 0.0),
                                    gpui::linear_color_stop(vig_edge, 1.0),
                                )),
                        )
                        .into_any_element(),
                )
            } else {
                None
            };

        let overlay_els = overlays::render_overlays(self, &snap, &pal, cx);
        // Only Windows D3D11 renders a custom HLSL backdrop shader behind a transparent root;
        // on Linux/WGPU keep the root surface painted with `pal.bg` so compositors never show
        // a transparent blurred hole through the window.
        let root_bg = if cfg!(target_os = "windows")
            && !pal.is_legacy
            && !self.safe_mode
            && custom_wp_layer.is_none()
        {
            rgba_u8(0, 0, 0, 0)
        } else {
            pal.bg
        };

        div()
            .id("nimbus_gpui_root")
            .track_focus(&self.focus_handle)
            .relative()
            .size_full()
            .overflow_hidden()
            .font_family(self.active_font_family())
            .bg(root_bg)
            .text_color(pal.text_primary)
            .children(custom_wp_layer)
            .children(blurred_cover_layer)
            .on_mouse_up(gpui::MouseButton::Left, cx.listener(|this, _, _, cx| {
                this.scrub_dragging = false;
                this.vol_dragging = false;
                let mut should_save_dsp = false;
                if this.eq_drag_band.take().is_some() {
                    should_save_dsp = true;
                }
                if this.crossfade_dragging {
                    this.crossfade_dragging = false;
                    should_save_dsp = true;
                }
                if this.fx_drag_slider.take().is_some() {
                    should_save_dsp = true;
                }
                if should_save_dsp {
                    let cfg = this.audio.dsp_config();
                    this.save_dsp_config(cfg);
                }
                if let Some(from) = this.queue_drag_from.take() {
                    if let Some(to) = this.queue_drag_over.take()
                        && from != to
                    {
                        this.player_move_queue_item(from, to);
                    }
                    cx.notify();
                } else {
                    this.queue_drag_over = None;
                }
            }))
            .on_mouse_move(cx.listener(|this, ev: &gpui::MouseMoveEvent, _, cx| {
                // Guarantee drags never stick if mouse button was released outside window or over a child
                if ev.pressed_button != Some(gpui::MouseButton::Left) {
                    let mut changed = false;
                    let mut should_save_dsp = false;
                    if this.scrub_dragging || this.vol_dragging {
                        this.scrub_dragging = false;
                        this.vol_dragging = false;
                        changed = true;
                    }
                    if this.eq_drag_band.take().is_some() {
                        should_save_dsp = true;
                        changed = true;
                    }
                    if this.crossfade_dragging {
                        this.crossfade_dragging = false;
                        should_save_dsp = true;
                        changed = true;
                    }
                    if this.fx_drag_slider.take().is_some() {
                        should_save_dsp = true;
                        changed = true;
                    }
                    if should_save_dsp {
                        let cfg = this.audio.dsp_config();
                        this.save_dsp_config(cfg);
                    }
                    if changed {
                        cx.notify();
                    }
                }
                let nx = f32::from(ev.position.x);
                let ny = f32::from(ev.position.y);
                if (nx - this.mouse_pos[0]).abs() > 12.0 || (ny - this.mouse_pos[1]).abs() > 12.0 {
                    this.mouse_pos = [nx, ny];
                    if !this.theme.mode.eq(&UiMode::SoundCloudClassic)
                        && !this.game_mode_active
                        && !this.hub.prefs.performance_profile.is_lite()
                        && this.last_mouse_notify.elapsed() >= Duration::from_millis(33)
                    {
                        this.last_mouse_notify = Instant::now();
                        cx.notify();
                    }
                }
            }))
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                this.handle_key_down(ev, window, cx);
            }))
            .child(content)
            .children(overlay_els)
            .into_any_element()
    }
}
