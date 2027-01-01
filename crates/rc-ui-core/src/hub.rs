use crate::i18n::loc;
use crate::net_draft::NetConfigDraft;
use crate::prefs::{AppPrefs, FeedDurationFilter, LibraryTab, NavPage, TrackSortMode};
use crate::{UiWakeFn, UiWakeSlot, wake_ui};
use rc_audio::AudioEngine;
use rc_core::{
    AllowedTrack, AppReleaseInfo, ArtistPage, CURRENT_VERSION, CloudSyncClient, ContentBlocklist,
    FeedItem, FileOperationReport, FriendActivityItem, FriendPresence, HiddenChannel, HomeShelf,
    JamClient, JamConnectionStatus, JamEventKind, JamIncoming, JamRoomState, JamTrack,
    LeaderboardEntry, LeaderboardPeriod, LocalPlaylist, MutationError, MutationErrorKind,
    OfflineTrackEntry, Paged, PlaySyncResponse, Playlist, PlaylistImportReport, PresencePayload,
    PublicServerConfig, ResolvedEntity, SearchResults, ServerUpdateCheck, SocialKind,
    SocialOverview, SoundCloudApi, Track, TrackComment, TrackLyrics, UserProfile,
    api_base_url_from_ws_url, classify_mutation_error, is_newer_version, normalize_block_tag,
    open_release_url,
};
use rc_net::{DiagnosticReport, PersistedStrategyEntry, QuickSelftestResult};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};
use tokio::runtime::Handle;

#[derive(Debug, Clone)]
pub enum AuthPhase {
    CheckingSaved,
    Required { error: Option<String> },
    SigningIn,
    Authenticated(UserProfile),
}

#[derive(Debug, Clone)]
pub struct CoreNavSnapshot {
    pub page: NavPage,
    pub library_tab: LibraryTab,
    pub track_detail: Option<Arc<Track>>,
    pub artist: Option<Arc<ArtistPage>>,
    pub artist_id: Option<u64>,
    pub playlist: Option<Arc<Playlist>>,
    pub playlist_id: Option<u64>,
    pub playlist_urn: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ToastKind {
    #[default]
    Info,
    Success,
    Error,
    Save,
}

#[derive(Debug, Clone)]
pub enum ChallengeAction {
    LikeTrack {
        track: Track,
        like: bool,
    },
    CreatePlaylist {
        title: String,
        tracks: Vec<Track>,
        track_ids: Vec<u64>,
        public: bool,
    },
    AddTrackToPlaylist {
        playlist_id: u64,
        playlist_title: String,
        track: Option<Track>,
        track_id: u64,
    },
    DeletePlaylist {
        playlist_id: u64,
        playlist_title: String,
    },
}

#[derive(Debug, Clone)]
pub struct SecurityChallengePrompt {
    pub title: String,
    pub message: String,
    pub challenge_url: Option<String>,
    pub open_url: String,
    pub action: ChallengeAction,
    pub busy: bool,
}

impl SecurityChallengePrompt {
    pub fn can_save_locally(&self) -> bool {
        matches!(
            &self.action,
            ChallengeAction::LikeTrack { like: true, .. }
                | ChallengeAction::CreatePlaylist { .. }
                | ChallengeAction::AddTrackToPlaylist { track: Some(_), .. }
        )
    }
}

fn safe_soundcloud_url(raw: Option<&str>) -> String {
    if let Some(u) = raw.map(str::trim)
        && (u.starts_with("https://soundcloud.com/")
            || u == "https://soundcloud.com"
            || u.starts_with("https://secure.soundcloud.com/")
            || u == "https://secure.soundcloud.com")
    {
        return u.to_string();
    }
    "https://soundcloud.com/".to_string()
}

#[derive(Debug, Clone)]
pub struct CoreToast {
    pub seq: u64,
    pub text: String,
    pub is_error: bool,
    pub kind: ToastKind,
    pub created: Instant,
}

struct CoreTx<T> {
    tx: std::sync::mpsc::Sender<T>,
    wake: UiWakeSlot,
    pending: Arc<AtomicUsize>,
}

impl<T> Clone for CoreTx<T> {
    fn clone(&self) -> Self {
        Self {
            tx: self.tx.clone(),
            wake: self.wake.clone(),
            pending: self.pending.clone(),
        }
    }
}

impl<T> CoreTx<T> {
    fn send(&self, msg: T) {
        if self.tx.send(msg).is_ok() {
            self.pending.fetch_add(1, Ordering::Relaxed);
            wake_ui(&self.wake);
        }
    }
}

fn lru_touch(order: &mut VecDeque<u64>, id: u64) {
    if let Some(pos) = order.iter().position(|&k| k == id) {
        order.remove(pos);
    }
    order.push_back(id);
}

/// Collects wallpaper filenames currently referenced by the active studio theme or saved presets
/// so cache cleanup and quota enforcement never remove user wallpapers in use.
pub fn collect_referenced_wallpaper_files(storage: &rc_core::Storage) -> HashSet<String> {
    let mut keep = HashSet::new();
    let Some(state) = storage.get_json::<crate::theme::UiThemeState>("ui_theme_state_v2") else {
        return keep;
    };
    let mut record = |wp: &crate::theme::WallpaperConfig| {
        if let Some(name) = wp.cached_file_name() {
            keep.insert(name);
        }
        if let Some(ref p) = wp.local_path
            && let Some(file_name) = std::path::Path::new(p).file_name().and_then(|n| n.to_str())
        {
            keep.insert(file_name.to_string());
        }
    };
    record(&state.studio.wallpaper);
    for preset in &state.saved_presets {
        record(&preset.wallpaper);
    }
    keep
}

#[allow(clippy::large_enum_variant)]
enum CoreMsg {
    BrowserLoginStage(u64, rc_core::auth::BrowserLoginStage),
    SessionVerified(u64, Result<UserProfile, rc_core::SessionVerifyError>),
    LoginResult(u64, u64, Result<UserProfile, String>),
    BrowserLaunchFailed,
    HomeLoaded(Result<Vec<HomeShelf>, String>),
    HomePlaylistLoaded(String, u64, Option<Playlist>),
    StreamLoaded(bool, Result<Paged<FeedItem>, String>),
    LikesLoaded(bool, Result<Paged<Track>, String>),
    RepostArchive(u64, Result<Vec<Track>, String>),
    PlaylistsLoaded(Result<Vec<Playlist>, String>),
    HistoryLoaded(Result<Vec<Track>, String>),
    SearchLoaded(String, Result<SearchResults, String>),
    LiveSearchLoaded(u64, String, Result<SearchResults, String>),
    ResolvedUrlLoaded(Result<ResolvedEntity, String>),
    ArtistLoaded(u64, Result<ArtistPage, String>),
    PlaylistFullLoaded(u64, Result<Playlist, String>),
    SocialUpdated(u64, SocialKind, u64, bool, Option<(usize, Track)>, Result<(), MutationError>),
    LocalTracksLoaded(u64, Vec<Track>, bool),
    OfflineListLoaded(Vec<OfflineTrackEntry>),
    PlaylistMutated(Result<Playlist, MutationError>, String, Option<ChallengeAction>),
    PlaylistDeleted(u64, String, Result<(), MutationError>),
    PlaylistRecsLoaded(u64, u64, u64, Result<Vec<Track>, String>),
    ChallengeSolved(Result<(), String>),
    CommentPosted(u64, Result<TrackComment, String>),
    SocialLoaded(Result<SocialOverview, String>),
    FriendActivityLoaded(u64, Result<Vec<FriendActivityItem>, String>),
    ResolvedPlayTrack(Result<(Track, Option<f64>, bool), String>),
    ResolvedJamTrack(u64, Result<Track, String>),
    ReelsLoaded(bool, Result<Vec<Track>, String>),
    WaveformLoaded(u64, Option<Vec<f32>>),
    CommentsLoaded(u64, Option<Vec<TrackComment>>),
    RelatedLoaded(u64, u64, u64, Result<Vec<Track>, String>),
    LyricsLoaded(u64, u64, TrackLyrics),
    DiagnosticsDone(DiagnosticReport),
    SelftestDone(QuickSelftestResult),
    PlaylistImported(Result<PlaylistImportReport, String>),
    ImportProgress(usize, usize, usize),
    ImportCandidates(usize, Result<Vec<Track>, String>),
    NetConfigSaved {
        cfg: rc_net::NetConfig,
        result: Result<(), String>,
        success_toast: Option<String>,
        probe_after: bool,
    },
    NetDraftProbeDone(Result<String, String>),
    MediaCacheCleared(FileOperationReport),
    WallpapersCleaned(FileOperationReport),
    CloudPlaysSynced(Result<PlaySyncResponse, String>),
    PublicConfigLoaded(PublicServerConfig),
    ArtistNimbusStatusLoaded(u64, u64, Result<rc_core::UserNimbusStatus, String>),
    LeaderboardLoaded(LeaderboardPeriod, Result<Vec<LeaderboardEntry>, String>),
    PrivacySyncDone(Result<(), String>),
    UpdateCheckDone(bool, Result<ServerUpdateCheck, String>),
    AutoUpdateProgress(u64, u64),
    AutoUpdateDone(Result<String, String>),
    Toast(String),
}

/// UI-agnostic shared application controller for Nimbus (used by GPUI and testable headlessly).
/// Separates session-scoped messages (`inbox`) from app-global messages (`global_inbox`) so logging
/// out mid-config-save or mid-cache-clear never freezes UI flags.
pub struct CoreHub {
    pub rt: Handle,
    pub api: Arc<SoundCloudApi>,
    wake_slot: UiWakeSlot,
    island_wake_slot: UiWakeSlot,
    island_version: Arc<AtomicU64>,
    inbox: CoreTx<CoreMsg>,
    inbox_rx: std::sync::mpsc::Receiver<CoreMsg>,
    inbox_pending: Arc<AtomicUsize>,
    global_inbox: CoreTx<CoreMsg>,
    global_inbox_rx: std::sync::mpsc::Receiver<CoreMsg>,
    global_inbox_pending: Arc<AtomicUsize>,

    // Auth domain
    pub auth: AuthPhase,
    pub browser_signin_opened: bool,
    pub browser_login_stage: Option<rc_core::auth::BrowserLoginStage>,
    pub token_input: String,
    pub show_login_net_panel: bool,
    pub show_auth_diagnostics: bool,
    login_task: Option<tokio::task::AbortHandle>,
    login_attempt_id: u64,
    session_unauthorized_attempts: u8,
    pub pending_session_reverify_at: Option<Instant>,
    pub session_reverify_attempts: u32,

    // Navigation domain
    pub page: NavPage,
    pub library_tab: LibraryTab,
    pub nav_back: Vec<CoreNavSnapshot>,
    pub nav_forward: Vec<CoreNavSnapshot>,
    navigation_epoch: u64,
    pub current_track_detail: Option<Arc<Track>>,
    pub current_artist: Option<Arc<ArtistPage>>,
    pub current_artist_id: Option<u64>,
    pub current_playlist: Option<Arc<Playlist>>,
    current_playlist_target: Option<(u64, Option<String>)>,

    // Network & Diagnostics domain
    pub net_draft: NetConfigDraft,
    pub net_config_saving: bool,
    pub net_config_error: Option<String>,
    pub diag_report: Option<DiagnosticReport>,
    pub diag_running: bool,
    pub selftest_status: Option<String>,
    pub selftest_running: bool,

    // Library & Playlists domain
    pub home_shelves: Vec<HomeShelf>,
    pub home_error: Option<String>,
    home_playlist_epoch: u64,
    home_playlist_requests: HashSet<String>,
    home_playlist_pending: usize,
    pub stream_items: Vec<FeedItem>,
    pub stream_next_href: Option<String>,
    pub likes: Vec<Track>,
    likes_revision: u64,
    likes_filter_cache: Option<(u64, String, TrackSortMode, Arc<Vec<Track>>)>,
    pub likes_next_href: Option<String>,
    likes_sync_task: Option<tokio::task::AbortHandle>,
    pub liked_ids: HashSet<u64>,
    pub followed_ids: HashSet<u64>,
    pub reposted_ids: HashSet<u64>,
    pub archive_open: bool,
    pub archive_loading: bool,
    pub archive: Option<Vec<Track>>,
    social_pending: HashSet<(SocialKind, u64)>,
    pub last_failed_like: Option<(Track, bool)>,
    pub last_failed_like_at: Option<Instant>,
    pub security_challenge: Option<SecurityChallengePrompt>,
    pub playlists: Vec<Playlist>,
    pub playlist_create_pending: bool,
    pub add_to_playlist_track: Option<Track>,
    pub new_playlist_title: String,
    pub new_playlist_public: bool,
    pub local_playlists: Vec<LocalPlaylist>,
    pub local_playlists_corrupt_error: Option<String>,
    pub history: Vec<Track>,
    history_arc: Arc<Vec<Track>>,
    pub offline: Vec<OfflineTrackEntry>,
    offline_queue_arc: Arc<Vec<Track>>,
    pub local_tracks: Vec<Track>,
    local_tracks_arc: Arc<Vec<Track>>,
    local_scan: u64,

    // Filters & Search domain
    pub feed_hide_reposts: bool,
    pub feed_dur_filter: FeedDurationFilter,
    pub blocklist: ContentBlocklist,
    pub likes_filter_query: String,
    pub likes_sort: TrackSortMode,
    pub playlist_filter_query: String,
    pub search_query: String,
    pub search_results: SearchResults,
    pub live_search_results: SearchResults,
    pub live_search_loading: bool,
    live_search_seq: u64,
    pub recent_searches: Vec<String>,

    // Social, Reels, Waveforms, Comments, Lyrics domain
    pub social: SocialOverview,
    pub selected_friend: Option<UserProfile>,
    pub friend_activity: Vec<Track>,
    pub friend_activity_items: Vec<FriendActivityItem>,
    pub jam_client: JamClient,
    jam_rx: tokio::sync::mpsc::UnboundedReceiver<JamIncoming>,
    pub jam_status: JamConnectionStatus,
    pub jam_last_error: Option<String>,
    pub jam_error_seq: u64,
    pub jam_room_error: Option<String>,
    pub jam_ping_ms: Option<u64>,
    pub jam_server_offset_ms: i64,
    pub jam_room_received_at: Option<Instant>,
    pub jam_local_paused: bool,
    pub jam_needs_clock_refinement: bool,
    pub live_friends: HashMap<u64, FriendPresence>,
    pub jam_room: Option<JamRoomState>,
    pub jam_code_input: String,
    pub jam_server_url_draft: String,
    pub jam_pending_remote_sync: Option<JamRoomState>,
    pub jam_pending_hard_seek: bool,
    pub jam_pending_host_queue_sync: bool,
    pub jam_room_closed_notice: bool,
    pub jam_last_seen_revision: u64,
    pub jam_last_playback_epoch: u64,
    pub jam_last_room_code: Option<String>,
    pub pending_play_request: Option<(Track, Option<f64>, bool)>,
    pub pending_jam_track: Option<(u64, Result<Track, String>)>,
    jam_identified_user_id: Option<u64>,
    pub cloud_sync: CloudSyncClient,
    pub leaderboard: Vec<LeaderboardEntry>,
    pub leaderboard_period: LeaderboardPeriod,
    pub leaderboard_loading: bool,
    pub leaderboard_error: Option<String>,
    pub yearly_recap_enabled: bool,
    pub relay_enabled: bool,
    pub artist_nimbus_status: HashMap<u64, rc_core::UserNimbusStatus>,
    pub cloud_sync_in_flight: bool,
    pub cloud_last_synced_at: Option<Instant>,
    next_cloud_sync_at: Option<Instant>,
    pub available_update: Option<AppReleaseInfo>,
    pub current_release_notes: Option<AppReleaseInfo>,
    pub update_dismissed_version: Option<String>,
    pub last_seen_app_version: Option<String>,
    pending_launch_changelog: bool,
    pub whats_new_modal: Option<AppReleaseInfo>,
    pub whats_new_is_update_preview: bool,
    pub update_check_in_flight: bool,
    pub update_check_error: Option<String>,
    pub update_checked_once: bool,
    pub auto_update_in_flight: bool,
    pub auto_update_progress: Option<(u64, u64)>,
    pub should_quit_for_update: bool,
    next_update_check_at: Option<Instant>,
    update_notified_version: Option<String>,
    pub reels_tracks: Vec<Track>,
    pub reels_index: usize,
    pub waveforms: HashMap<u64, Vec<f32>>,
    waveforms_lru: VecDeque<u64>,
    waveforms_pending: HashSet<u64>,
    pub comments: HashMap<u64, Vec<TrackComment>>,
    comments_lru: VecDeque<u64>,
    comments_pending: HashSet<u64>,
    pub comment_draft: String,
    pub related_tracks: HashMap<u64, Vec<Track>>,
    related_pending: HashSet<u64>,
    related_req_ids: HashMap<u64, u64>,
    related_retry_after: HashMap<u64, Instant>,
    related_retry_lru: VecDeque<u64>,
    related_fetch_seq: u64,
    active_related_track_id: Option<u64>,
    pub loading_related_for: Option<u64>,
    pub playlist_recs: Vec<Track>,
    pub playlist_recs_for_id: Option<u64>,
    pub playlist_recs_loading: bool,
    pub playlist_recs_error: Option<String>,
    pub playlist_recs_adding: HashSet<(u64, u64)>,
    playlist_recs_excluded: HashMap<u64, HashSet<u64>>,
    playlist_recs_req_id: u64,
    pub cache_generation: u64,
    pub lyrics_track_id: u64,
    pub current_lyrics: Option<TrackLyrics>,
    pub lyrics_loading: bool,
    lyrics_loaded_at: Option<Instant>,
    lyrics_fetch_id: u64,
    lyrics_prefetched: HashSet<u64>,

    // Import domain
    pub import_playlist_url: String,
    pub import_running: bool,
    pub import_error: Option<String>,
    pub import_progress: Option<(usize, usize, usize)>,
    pub import_review: Option<PlaylistImportReport>,
    pub import_name: String,
    pub import_lookup: Option<usize>,
    import_retry_queue: Vec<(usize, String)>,
    import_cancel: Option<Arc<std::sync::atomic::AtomicBool>>,
    playlist_create_queue: VecDeque<(String, Vec<Track>, bool)>,

    // Loading flags & Prefs & Toasts
    pub loading_home: bool,
    pub loading_stream: bool,
    pub loading_likes: bool,
    pub loading_playlists: bool,
    pub loading_history: bool,
    pub loading_search: bool,
    pub loading_artist: bool,
    pub loading_playlist_detail: bool,
    pub loading_social: bool,
    pub loading_friend_activity: bool,
    pub loading_reels: bool,
    pub prefs: AppPrefs,
    pub toasts: Vec<CoreToast>,
    pub toast_seq: u64,
    last_audio_toast: Option<(String, Instant)>,
}

impl CoreHub {
    pub fn new(rt: Handle, api: Arc<SoundCloudApi>, wake_slot: UiWakeSlot) -> Self {
        let liked_ids = api.account_social_ids(SocialKind::Like);
        let followed_ids = api.account_social_ids(SocialKind::Follow);
        let reposted_ids = api.account_social_ids(SocialKind::Repost);
        let offline = api.storage().list_offline_tracks();
        let offline_queue_arc = Arc::new(offline.iter().map(|e| e.track.clone()).collect::<Vec<_>>());
        let (local_playlists, local_playlists_corrupt_error) =
            match api.storage().load_local_playlists_checked() {
                Ok(list) => (list, None),
                Err(err) => (Vec::new(), Some(err.to_string())),
            };
        let net_draft = NetConfigDraft::from_config(&api.net().config());
        let recent_searches = api.storage().get_search_history(8);
        let blocklist = api.storage().load_blocklist();
        let mut prefs: AppPrefs = api.storage().get_json("app_prefs_v1").unwrap_or_default();
        prefs.autostart_windows = crate::win_sys::is_windows_autostart_enabled();

        let quota_bytes = (prefs.cache_quota_mb.max(100) as u64).saturating_mul(1024 * 1024);
        let st_quota = api.storage();
        rt.spawn_blocking(move || {
            let keep_wp = collect_referenced_wallpaper_files(&st_quota);
            let _ = st_quota.enforce_cache_quota_with_keep(quota_bytes, &keep_wp);
        });

        if let Some(saved_routes) = api
            .storage()
            .get_json::<Vec<PersistedStrategyEntry>>("net_strategy_cache_v1")
        {
            api.net().import_strategy_cache(&saved_routes);
        }

        let (tx, inbox_rx) = std::sync::mpsc::channel();
        let inbox_pending = Arc::new(AtomicUsize::new(0));
        let inbox = CoreTx {
            tx,
            wake: wake_slot.clone(),
            pending: inbox_pending.clone(),
        };
        let (gtx, global_inbox_rx) = std::sync::mpsc::channel();
        let global_inbox_pending = Arc::new(AtomicUsize::new(0));
        let global_inbox = CoreTx {
            tx: gtx,
            wake: wake_slot.clone(),
            pending: global_inbox_pending.clone(),
        };

        let initial_auth = if let Some(prof) = api.current_profile() {
            AuthPhase::Authenticated(prof)
        } else if api.has_token() {
            AuthPhase::CheckingSaved
        } else {
            AuthPhase::Required { error: None }
        };

        let jam_url_init = prefs.effective_jam_server_url();
        let jam_wake_slot = wake_slot.clone();
        let jam_wake_fn: rc_core::JamWakeFn = Arc::new(move || {
            wake_ui(&jam_wake_slot);
        });
        let (jam_client, jam_rx) =
            JamClient::spawn_with_wake(&rt, jam_url_init.clone(), Some(jam_wake_fn));
        let cloud_sync = CloudSyncClient::new(api.net());
        let update_dismissed_version: Option<String> = api
            .storage()
            .get_json::<String>("update_dismissed_ver_v1")
            .filter(|s| !s.trim().is_empty());
        let pending_changelog_ver: Option<String> = api
            .storage()
            .get_json::<String>("pending_changelog_version_v1")
            .filter(|s| !s.trim().is_empty());
        let stored_seen_ver: Option<String> = api
            .storage()
            .get_json::<String>("last_seen_app_version_v1")
            .filter(|s| !s.trim().is_empty());
        let force_changelog_after_update = pending_changelog_ver
            .as_deref()
            .is_some_and(|v| v.trim_start_matches('v') == CURRENT_VERSION.trim_start_matches('v'));
        let (last_seen_app_version, pending_launch_changelog) = if force_changelog_after_update {
            (stored_seen_ver, true)
        } else {
            match stored_seen_ver {
                None => {
                    let _ = api
                        .storage()
                        .set_json("last_seen_app_version_v1", &CURRENT_VERSION.to_string());
                    (Some(CURRENT_VERSION.to_string()), false)
                }
                Some(ref seen) if is_newer_version(seen, CURRENT_VERSION) => {
                    (Some(seen.clone()), true)
                }
                Some(seen) => (Some(seen), false),
            }
        };
        let mut hub = Self {
            rt,
            api,
            wake_slot,
            island_wake_slot: crate::new_wake_slot(),
            island_version: Arc::new(AtomicU64::new(1)),
            inbox,
            inbox_rx,
            inbox_pending,
            global_inbox,
            global_inbox_rx,
            global_inbox_pending,
            auth: initial_auth,
            browser_signin_opened: false,
            browser_login_stage: None,
            token_input: String::new(),
            show_login_net_panel: false,
            show_auth_diagnostics: false,
            login_task: None,
            login_attempt_id: 0,
            session_unauthorized_attempts: 0,
            pending_session_reverify_at: None,
            session_reverify_attempts: 0,
            page: NavPage::Home,
            library_tab: LibraryTab::Likes,
            nav_back: Vec::new(),
            nav_forward: Vec::new(),
            navigation_epoch: 0,
            current_track_detail: None,
            current_artist: None,
            current_artist_id: None,
            current_playlist: None,
            current_playlist_target: None,
            net_draft,
            net_config_saving: false,
            net_config_error: None,
            diag_report: None,
            diag_running: false,
            selftest_status: None,
            selftest_running: false,
            home_shelves: Vec::new(),
            home_error: None,
            home_playlist_epoch: 0,
            home_playlist_requests: HashSet::new(),
            home_playlist_pending: 0,
            stream_items: Vec::new(),
            stream_next_href: None,
            likes: Vec::new(),
            likes_revision: 1,
            likes_filter_cache: None,
            likes_next_href: None,
            likes_sync_task: None,
            liked_ids,
            followed_ids,
            reposted_ids,
            archive_open: false,
            archive_loading: false,
            archive: None,
            social_pending: HashSet::new(),
            last_failed_like: None,
            last_failed_like_at: None,
            security_challenge: None,
            playlists: Vec::new(),
            playlist_create_pending: false,
            add_to_playlist_track: None,
            new_playlist_title: String::new(),
            new_playlist_public: false,
            local_playlists,
            local_playlists_corrupt_error,
            history: Vec::new(),
            history_arc: Arc::new(Vec::new()),
            offline,
            offline_queue_arc,
            local_tracks: Vec::new(),
            local_tracks_arc: Arc::new(Vec::new()),
            local_scan: 0,
            feed_hide_reposts: false,
            feed_dur_filter: FeedDurationFilter::All,
            blocklist,
            likes_filter_query: String::new(),
            likes_sort: TrackSortMode::Newest,
            playlist_filter_query: String::new(),
            search_query: String::new(),
            search_results: SearchResults::default(),
            live_search_results: SearchResults::default(),
            live_search_loading: false,
            live_search_seq: 0,
            recent_searches,
            social: SocialOverview::default(),
            selected_friend: None,
            friend_activity: Vec::new(),
            friend_activity_items: Vec::new(),
            jam_client,
            jam_rx,
            jam_status: JamConnectionStatus::Disconnected,
            jam_last_error: None,
            jam_error_seq: 0,
            jam_room_error: None,
            jam_ping_ms: None,
            jam_server_offset_ms: 0,
            jam_room_received_at: None,
            jam_local_paused: false,
            jam_needs_clock_refinement: false,
            live_friends: HashMap::new(),
            jam_room: None,
            jam_code_input: String::new(),
            jam_server_url_draft: jam_url_init,
            jam_pending_remote_sync: None,
            jam_pending_hard_seek: false,
            jam_pending_host_queue_sync: false,
            jam_room_closed_notice: false,
            jam_last_seen_revision: 0,
            jam_last_playback_epoch: 0,
            jam_last_room_code: None,
            pending_play_request: None,
            pending_jam_track: None,
            jam_identified_user_id: None,
            cloud_sync,
            leaderboard: Vec::new(),
            leaderboard_period: LeaderboardPeriod::Days7,
            leaderboard_loading: false,
            leaderboard_error: None,
            yearly_recap_enabled: false,
            relay_enabled: true,
            artist_nimbus_status: HashMap::new(),
            cloud_sync_in_flight: false,
            cloud_last_synced_at: None,
            next_cloud_sync_at: Some(Instant::now() + Duration::from_secs(5)),
            available_update: None,
            current_release_notes: None,
            update_dismissed_version,
            last_seen_app_version,
            pending_launch_changelog,
            whats_new_modal: None,
            whats_new_is_update_preview: false,
            update_check_in_flight: false,
            update_check_error: None,
            update_checked_once: false,
            auto_update_in_flight: false,
            auto_update_progress: None,
            should_quit_for_update: false,
            next_update_check_at: None,
            update_notified_version: None,
            reels_tracks: Vec::new(),
            reels_index: 0,
            waveforms: HashMap::new(),
            waveforms_lru: VecDeque::new(),
            waveforms_pending: HashSet::new(),
            comments: HashMap::new(),
            comments_lru: VecDeque::new(),
            comments_pending: HashSet::new(),
            comment_draft: String::new(),
            related_tracks: HashMap::new(),
            related_pending: HashSet::new(),
            related_req_ids: HashMap::new(),
            related_retry_after: HashMap::new(),
            related_retry_lru: VecDeque::new(),
            related_fetch_seq: 0,
            active_related_track_id: None,
            loading_related_for: None,
            playlist_recs: Vec::new(),
            playlist_recs_for_id: None,
            playlist_recs_loading: false,
            playlist_recs_error: None,
            playlist_recs_adding: HashSet::new(),
            playlist_recs_excluded: HashMap::new(),
            playlist_recs_req_id: 0,
            cache_generation: 0,
            lyrics_track_id: 0,
            current_lyrics: None,
            lyrics_loading: false,
            lyrics_loaded_at: None,
            lyrics_fetch_id: 0,
            lyrics_prefetched: HashSet::new(),
            import_playlist_url: String::new(),
            import_running: false,
            import_error: None,
            import_progress: None,
            import_review: None,
            import_name: loc("Music import", "Импорт музыки").to_string(),
            import_lookup: None,
            import_retry_queue: Vec::new(),
            import_cancel: None,
            playlist_create_queue: VecDeque::new(),
            loading_home: false,
            loading_stream: false,
            loading_likes: false,
            loading_playlists: false,
            loading_history: false,
            loading_search: false,
            loading_artist: false,
            loading_playlist_detail: false,
            loading_social: false,
            loading_friend_activity: false,
            loading_reels: false,
            prefs,
            toasts: Vec::new(),
            toast_seq: 0,
            last_audio_toast: None,
        };

        let net = hub.api.net();
        hub.rt.spawn(async move {
            let _ = net.probe_connectivity().await;
        });

        hub.rescan_local_tracks();
        if hub.api.has_token() {
            hub.verify_saved_session();
            hub.refresh_initial_library();
        }
        // Always check for updates on every app launch immediately (non-blocking async task;
        // does not rely on UI frame polling being active at t=2s).
        hub.check_for_server_updates(false);
        hub
    }

    pub fn pending_inbox_depth(&self) -> usize {
        self.inbox_pending.load(Ordering::Relaxed)
            + self.global_inbox_pending.load(Ordering::Relaxed)
    }

    pub fn hide_channel(&mut self, user_id: u64, username: &str) {
        if user_id == 0 {
            return;
        }
        let clean_name = if username.trim().is_empty() {
            format!("id {user_id}")
        } else {
            username.trim().to_string()
        };
        if let Err(err) = self.api.storage().hide_channel(user_id, &clean_name) {
            tracing::warn!("hide_channel failed: {err}");
        }
        self.blocklist.hidden_channels.retain(|c| c.user_id != user_id);
        self.blocklist.hidden_channels.insert(
            0,
            HiddenChannel {
                user_id,
                username: clean_name.clone(),
            },
        );
        self.prune_blocked_cached_items();
        self.push_toast(format!(
            "{} «{}»",
            loc("Hidden channel", "Канал скрыт"),
            clean_name
        ));
    }

    pub fn unhide_channel(&mut self, user_id: u64) {
        if let Err(err) = self.api.storage().unhide_channel(user_id) {
            tracing::warn!("unhide_channel failed: {err}");
        }
        self.blocklist.hidden_channels.retain(|c| c.user_id != user_id);
    }

    pub fn toggle_blocked_tag(&mut self, tag: &str) {
        let norm = normalize_block_tag(tag);
        if norm.is_empty() {
            return;
        }
        let currently = self.blocklist.blocked_tags.iter().any(|t| t == &norm);
        if let Err(err) = self.api.storage().set_blocked_tag(&norm, !currently) {
            tracing::warn!("set_blocked_tag failed: {err}");
        }
        if currently {
            self.blocklist.blocked_tags.retain(|t| t != &norm);
        } else {
            self.blocklist.blocked_tags.push(norm);
            self.prune_blocked_cached_items();
        }
    }

    pub fn add_blocked_tag(&mut self, tag: &str) {
        let norm = normalize_block_tag(tag);
        if norm.is_empty() {
            return;
        }
        if self.blocklist.blocked_tags.iter().any(|t| t == &norm) {
            return;
        }
        if let Err(err) = self.api.storage().set_blocked_tag(&norm, true) {
            tracing::warn!("add_blocked_tag failed: {err}");
        }
        self.blocklist.blocked_tags.push(norm);
        self.prune_blocked_cached_items();
    }

    pub fn remove_blocked_tag(&mut self, tag: &str) {
        let norm = normalize_block_tag(tag);
        if norm.is_empty() {
            return;
        }
        if let Err(err) = self.api.storage().set_blocked_tag(&norm, false) {
            tracing::warn!("remove_blocked_tag failed: {err}");
        }
        self.blocklist.blocked_tags.retain(|t| t != &norm);
    }

    pub fn set_blocklist_whole_word(&mut self, enabled: bool) {
        if self.blocklist.whole_word_only == enabled {
            return;
        }
        if let Err(err) = self.api.storage().set_blocklist_whole_word(enabled) {
            tracing::warn!("set_blocklist_whole_word failed: {err}");
        }
        self.blocklist.whole_word_only = enabled;
        if !enabled {
            self.prune_blocked_cached_items();
        }
    }

    pub fn toggle_blocklist_whole_word(&mut self) {
        self.set_blocklist_whole_word(!self.blocklist.whole_word_only);
    }

    pub fn toggle_allowed_track(&mut self, track: &Track) {
        if track.id == 0 {
            return;
        }
        if self.blocklist.is_track_allowed(track.id) {
            self.remove_allowed_track(track.id);
            self.push_toast(loc(
                "Removed from Anti-junk exceptions",
                "Убрано из исключений анти-мусора",
            ));
            return;
        }
        let artist = track.user.display_name().trim();
        let title = track.title.trim();
        let label = if !artist.is_empty() && !title.is_empty() {
            format!("{artist} - {title}")
        } else if !title.is_empty() {
            title.to_string()
        } else {
            format!("id {}", track.id)
        };
        if let Err(err) = self.api.storage().allow_track_in_filter(track.id, &label) {
            tracing::warn!("allow_track_in_filter failed: {err}");
        }
        self.blocklist
            .allowed_tracks
            .retain(|t| t.track_id != track.id);
        self.blocklist.allowed_tracks.insert(
            0,
            AllowedTrack {
                track_id: track.id,
                label: label.clone(),
            },
        );
        self.push_toast(format!(
            "{}: «{}»",
            loc("Added to exceptions", "В исключениях анти-мусора"),
            label
        ));
    }

    pub fn remove_allowed_track(&mut self, track_id: u64) {
        if let Err(err) = self.api.storage().remove_allowed_track(track_id) {
            tracing::warn!("remove_allowed_track failed: {err}");
        }
        let removed = self
            .blocklist
            .allowed_tracks
            .iter()
            .any(|t| t.track_id == track_id);
        self.blocklist
            .allowed_tracks
            .retain(|t| t.track_id != track_id);
        if removed {
            self.prune_blocked_cached_items();
        }
    }

    fn prune_blocked_cached_items(&mut self) {
        let bl = &self.blocklist;
        self.stream_items.retain(|i| !bl.is_track_blocked(&i.track));
        for list in self.related_tracks.values_mut() {
            list.retain(|t| !bl.is_track_blocked(t));
        }
    }

    /// Registers a dedicated wake callback for the background Dynamic Island sync loop.
    /// Fires whenever track lyrics, liked state, failed-like retry state, or relevant prefs change,
    /// even when the main window is hidden or minimized.
    pub fn set_island_wake(&mut self, cb: UiWakeFn) {
        *self.island_wake_slot.lock() = Some(cb);
    }

    /// Clears the registered Dynamic Island wake callback.
    pub fn clear_island_wake(&mut self) {
        *self.island_wake_slot.lock() = None;
    }

    /// Returns a shareable handle to the Dynamic Island wake slot.
    pub fn wake_slot(&self) -> UiWakeSlot {
        self.wake_slot.clone()
    }

    pub fn island_wake_slot(&self) -> UiWakeSlot {
        self.island_wake_slot.clone()
    }

    /// Monotonic counter bumped whenever Dynamic Island-relevant state changes in `CoreHub`.
    pub fn island_version(&self) -> u64 {
        self.island_version.load(Ordering::Acquire)
    }

    /// Returns a lock-free handle to the Dynamic Island state version counter.
    pub fn island_version_counter(&self) -> Arc<AtomicU64> {
        Arc::clone(&self.island_version)
    }

    fn notify_island(&self) {
        self.island_version.fetch_add(1, Ordering::Release);
        wake_ui(&self.island_wake_slot);
    }

    /// Read-only helper returning the active synced lyric line for `track_id` at `pos_secs`.
    /// Returns `None` during intros, instrumental breaks, or when lyrics are unavailable/mismatched.
    pub fn current_lyric_line(&self, track_id: u64, pos_secs: f32) -> Option<String> {
        if track_id == 0 || !pos_secs.is_finite() || self.lyrics_track_id != track_id {
            return None;
        }
        let lyr = self.current_lyrics.as_ref()?;
        if lyr.track_id != track_id || !lyr.found || lyr.instrumental || lyr.synced.is_empty() {
            return None;
        }
        let est_duration = lyr.synced.last().map(|l| l.time_secs + 6.0).unwrap_or(0.0);
        let pos = (pos_secs as f64).max(0.0);
        match lyr.playback_cursor(pos, est_duration)? {
            rc_core::LyricCursor::ActiveLine { idx, .. } => lyr
                .synced
                .get(idx)
                .map(|l| l.text.trim().to_string())
                .filter(|s| !s.is_empty()),
            _ => None,
        }
    }

    pub fn push_toast(&mut self, msg: impl Into<String>) {
        let text = msg.into();
        let lower = text.to_lowercase();
        let is_error = lower.contains("ошибка")
            || lower.contains("не удалось")
            || lower.contains("таймаут")
            || lower.contains("failed")
            || lower.contains("timeout")
            || lower.contains("timed out")
            || lower.contains("audio:")
            || lower.contains("error");
        let kind = if is_error {
            ToastKind::Error
        } else {
            ToastKind::Info
        };
        self.push_toast_with_kind(kind, text);
    }

    pub fn push_toast_with_kind(&mut self, kind: ToastKind, msg: impl Into<String>) {
        let text = msg.into();
        let is_error = kind == ToastKind::Error;
        self.toast_seq = self.toast_seq.wrapping_add(1);
        self.toasts.push(CoreToast {
            seq: self.toast_seq,
            text,
            is_error,
            kind,
            created: Instant::now(),
        });
        if self.toasts.len() > 5 {
            self.toasts.remove(0);
        }
        wake_ui(&self.wake_slot);
    }

    pub fn push_error_toast(&mut self, msg: impl Into<String>) {
        self.push_toast_with_kind(ToastKind::Error, msg);
    }

    pub fn push_dedup_audio_toast(&mut self, msg: impl Into<String>) {
        let msg = msg.into();
        let now = Instant::now();
        if let Some((ref prev, at)) = self.last_audio_toast
            && *prev == msg
            && now.duration_since(at) < Duration::from_secs(10)
        {
            return;
        }
        self.last_audio_toast = Some((msg.clone(), now));
        self.push_toast(msg);
    }

    pub fn save_prefs(&self) {
        let storage = self.api.storage();
        let prefs = self.prefs.clone();
        self.rt.spawn_blocking(move || {
            let _ = storage.set_json("app_prefs_v1", &prefs);
        });
        self.notify_island();
    }

    /// Drains pending messages within a strict 2ms / 64-message UI frame budget.
    /// Returns `true` if more messages remain queued for the next frame.
    pub fn poll(&mut self) -> bool {
        let start = Instant::now();
        let mut processed = 0usize;
        const MAX_MSGS: usize = 64;
        const BUDGET: Duration = Duration::from_millis(2);

        self.toasts.retain(|t| t.created.elapsed() < Duration::from_secs(4));
        if let Some(at) = self.last_failed_like_at
            && at.elapsed() >= Duration::from_secs(6)
        {
            self.last_failed_like = None;
            self.last_failed_like_at = None;
            self.notify_island();
        }

        if let Some(due) = self.pending_session_reverify_at
            && Instant::now() >= due
            && !matches!(self.auth, AuthPhase::SigningIn)
        {
            self.pending_session_reverify_at = None;
            if self.api.has_token() {
                self.verify_saved_session();
            }
        }

        if let Some(due) = self.next_cloud_sync_at
            && Instant::now() >= due
            && matches!(self.auth, AuthPhase::Authenticated(_))
            && !self.cloud_sync_in_flight
        {
            self.trigger_cloud_play_sync();
        }

        if let Some(due) = self.next_update_check_at
            && Instant::now() >= due
            && !self.update_check_in_flight
        {
            self.next_update_check_at = None;
            self.check_for_server_updates(false);
        }

        let mut more = false;
        while processed < MAX_MSGS && start.elapsed() < BUDGET {
            if let Ok(msg) = self.global_inbox_rx.try_recv() {
                let _ = self
                    .global_inbox_pending
                    .try_update(Ordering::Relaxed, Ordering::Relaxed, |v| {
                        Some(v.saturating_sub(1))
                    });
                self.handle_msg(msg);
                processed += 1;
                continue;
            }
            if let Ok(msg) = self.inbox_rx.try_recv() {
                let _ = self
                    .inbox_pending
                    .try_update(Ordering::Relaxed, Ordering::Relaxed, |v| {
                        Some(v.saturating_sub(1))
                    });
                self.handle_msg(msg);
                processed += 1;
                continue;
            }
            break;
        }
        if processed >= MAX_MSGS || start.elapsed() >= BUDGET {
            more = self.pending_inbox_depth() > 0;
        }
        if self.poll_jam() {
            more = true;
        }
        more
    }

    fn handle_msg(&mut self, msg: CoreMsg) {
        match msg {
            CoreMsg::SessionVerified(gen_id, _)
                if gen_id != self.api.session_generation()
                    || matches!(self.auth, AuthPhase::SigningIn) => {}
            CoreMsg::SessionVerified(_, Ok(prof)) => {
                self.pending_session_reverify_at = Some(
                    Instant::now()
                        + Duration::from_secs(if self.api.has_refresh_session() { 60 } else { 600 }),
                );
                self.session_reverify_attempts = 0;
                self.session_unauthorized_attempts = 0;
                let need_load = self.home_shelves.is_empty();
                self.auth = AuthPhase::Authenticated(prof);
                self.refresh_account_ids();
                self.sync_jam_identity();
                self.trigger_cloud_play_sync();
                if need_load {
                    self.refresh_initial_library();
                }
            }
            CoreMsg::SessionVerified(_, Err(rc_core::SessionVerifyError::MissingToken)) => {
                self.pending_session_reverify_at = None;
                self.auth = AuthPhase::Required { error: None };
            }
            CoreMsg::SessionVerified(_, Err(rc_core::SessionVerifyError::Unauthorized(e))) => {
                self.session_unauthorized_attempts =
                    self.session_unauthorized_attempts.saturating_add(1);
                if self.session_unauthorized_attempts < 2 && self.api.has_token() {
                    self.pending_session_reverify_at = Some(Instant::now() + Duration::from_secs(15));
                } else {
                    self.auth = AuthPhase::Required {
                        error: Some(format!("{} ({e}).", loc("SoundCloud rejected the session", "SoundCloud отклонил сессию"))),
                    };
                }
            }
            CoreMsg::SessionVerified(_, Err(rc_core::SessionVerifyError::Transient(_))) => {
                self.session_unauthorized_attempts = 0;
                if self.api.has_token() {
                    let delay = match self.session_reverify_attempts {
                        0 => 5,
                        1 => 15,
                        2 => 30,
                        _ => 60,
                    };
                    self.session_reverify_attempts = self.session_reverify_attempts.saturating_add(1);
                    self.pending_session_reverify_at = Some(Instant::now() + Duration::from_secs(delay));
                }
            }
            CoreMsg::BrowserLaunchFailed => {
                self.browser_signin_opened = false;
                self.browser_login_stage = None;
                if matches!(self.auth, AuthPhase::Required { .. }) {
                    self.auth = AuthPhase::Required {
                        error: Some(loc("Could not open browser.", "Не удалось открыть браузер.").into()),
                    };
                }
            }
            CoreMsg::BrowserLoginStage(attempt, stage) => {
                if attempt == self.login_attempt_id && matches!(self.auth, AuthPhase::SigningIn) {
                    self.browser_login_stage = Some(stage);
                }
            }
            CoreMsg::LoginResult(attempt, gen_id, _)
                if attempt != self.login_attempt_id
                    || gen_id != self.api.session_generation()
                    || !matches!(self.auth, AuthPhase::SigningIn) => {}
            CoreMsg::LoginResult(_, _, Ok(prof)) => {
                self.login_task = None;
                self.browser_login_stage = None;
                self.browser_signin_opened = false;
                self.token_input.clear();
                self.show_login_net_panel = false;
                self.push_toast(format!("{}: {}", loc("Signed in", "Вход выполнен"), prof.display_name()));
                self.auth = AuthPhase::Authenticated(prof);
                self.refresh_account_ids();
                self.sync_jam_identity();
                self.trigger_cloud_play_sync();
                self.refresh_initial_library();
                // Always check for updates on every account sign-in too.
                self.check_for_server_updates(false);
            }
            CoreMsg::LoginResult(_, _, Err(e)) => {
                self.login_task = None;
                self.browser_login_stage = None;
                self.browser_signin_opened = false;
                self.auth = AuthPhase::Required { error: Some(e) };
            }
            CoreMsg::HomeLoaded(res) => {
                self.loading_home = false;
                match res {
                    Ok(shelves) => {
                        self.home_error = None;
                        self.home_shelves = shelves;
                        self.home_playlist_epoch = self.home_playlist_epoch.wrapping_add(1);
                        self.home_playlist_requests.clear();
                        self.home_playlist_pending = 0;
                    }
                    Err(e) => {
                        self.home_error = Some(e.clone());
                        self.push_toast(format!("{}: {e}", loc("Failed to load Home", "Ошибка загрузки Home")));
                    }
                }
            }
            CoreMsg::HomePlaylistLoaded(key, epoch, result) => {
                self.home_playlist_pending = self.home_playlist_pending.saturating_sub(1);
                if epoch == self.home_playlist_epoch
                    && let Some(details) = result
                {
                    let resolved_art = details.best_artwork_url();
                    let resolved_count = details.track_count.max(details.tracks.len() as u64);
                    for playlist in self.home_shelves.iter_mut().flat_map(|s| &mut s.playlists) {
                        if Self::home_playlist_key(playlist) == key {
                            if playlist.artwork_url.as_deref().is_none_or(str::is_empty)
                                && let Some(ref art) = resolved_art
                            {
                                playlist.artwork_url = Some(art.clone());
                            }
                            if playlist.track_count == 0 && resolved_count > 0 {
                                playlist.track_count = resolved_count;
                            }
                            if playlist.tracks.is_empty() && !details.tracks.is_empty() {
                                playlist.tracks = details.tracks.clone();
                            }
                        }
                    }
                }
            }
            CoreMsg::StreamLoaded(append, res) => {
                self.loading_stream = false;
                if let Ok(paged) = res {
                    self.stream_next_href = paged.next_href;
                    let filtered: Vec<FeedItem> = paged
                        .items
                        .into_iter()
                        .filter(|i| !self.blocklist.is_track_blocked(&i.track))
                        .collect();
                    if append {
                        let existing: HashSet<u64> =
                            self.stream_items.iter().map(|i| i.track.id).collect();
                        for item in filtered {
                            if !existing.contains(&item.track.id) {
                                self.stream_items.push(item);
                            }
                        }
                    } else {
                        self.stream_items = filtered;
                    }
                }
            }
            CoreMsg::LikesLoaded(append, res) => {
                self.loading_likes = false;
                match res {
                    Ok(paged) => {
                        // A partial page cannot disprove a like. Only reconcile a complete result.
                        self.likes_next_href = paged.next_href;
                        if !append && self.likes_next_href.is_none() {
                            let fresh: HashSet<u64> = paged.items.iter().map(|t| t.id).collect();
                            for old in &self.likes {
                                if !fresh.contains(&old.id) {
                                    self.liked_ids.remove(&old.id);
                                }
                            }
                        }
                        for t in &paged.items {
                            self.liked_ids.insert(t.id);
                        }
                        if append {
                            let mut existing: HashSet<u64> = self.likes.iter().map(|t| t.id).collect();
                            for t in paged.items {
                                if existing.insert(t.id) {
                                    self.likes.push(t);
                                }
                            }
                        } else {
                            self.likes = paged.items;
                        }
                        self.likes_revision = self.likes_revision.wrapping_add(1);
                        self.notify_island();
                    }
                    Err(err) => self.push_toast(format!("{}: {err}", loc("Failed to load likes", "Не удалось загрузить лайки"))),
                }
            }
            CoreMsg::RepostArchive(account_id, res) => {
                if self.api.current_profile().map(|p| p.id) != Some(account_id) {
                    return;
                }
                self.archive_loading = false;
                match res {
                    Ok(list) => self.archive = Some(list),
                    Err(err) => self.push_toast(err),
                }
            }
            CoreMsg::PlaylistsLoaded(res) => {
                self.loading_playlists = false;
                match res {
                    Ok(pls) => self.playlists = pls,
                    Err(err) => self.push_toast(format!("{}: {err}", loc("Failed to load playlists", "Не удалось загрузить плейлисты"))),
                }
            }
            CoreMsg::HistoryLoaded(res) => {
                self.loading_history = false;
                if let Ok(h) = res {
                    self.history = h.clone();
                    self.history_arc = Arc::new(h);
                }
            }
            CoreMsg::SearchLoaded(q, res) => {
                if self.search_query.trim() == q {
                    self.loading_search = false;
                    match res {
                        Ok(sr) => self.search_results = sr,
                        Err(e) => self.push_toast(format!("{}: {e}", loc("Search error", "Ошибка поиска"))),
                    }
                }
            }
            CoreMsg::LiveSearchLoaded(seq, q, res) => {
                if seq == self.live_search_seq && self.search_query.trim() == q {
                    self.live_search_loading = false;
                    if let Ok(sr) = res {
                        self.live_search_results = sr;
                    }
                }
            }
            CoreMsg::ResolvedUrlLoaded(res) => {
                self.loading_search = false;
                match res {
                    Ok(ResolvedEntity::Track(t)) => self.open_track_hero(t),
                    Ok(ResolvedEntity::Playlist(pl)) => {
                        self.push_nav_snapshot();
                        self.current_playlist_target = Some((pl.id, pl.urn.clone()));
                        self.current_playlist = Some(Arc::new(pl));
                        self.page = NavPage::PlaylistDetail;
                    }
                    Ok(ResolvedEntity::User(u)) => self.open_artist(u.id),
                    Err(e) => self.push_toast(format!("{}: {e}", loc("Failed to open link", "Не удалось открыть ссылку"))),
                }
            }
            CoreMsg::ArtistNimbusStatusLoaded(epoch, user_id, Ok(status)) => {
                if epoch == self.navigation_epoch || self.current_artist_id == Some(user_id) {
                    if self.artist_nimbus_status.len() >= 512
                        && !self.artist_nimbus_status.contains_key(&user_id)
                        && let Some(&evict) = self.artist_nimbus_status.keys().next()
                    {
                        self.artist_nimbus_status.remove(&evict);
                    }
                    self.artist_nimbus_status.insert(user_id, status);
                }
            }
            CoreMsg::ArtistNimbusStatusLoaded(_, _, Err(_)) => {}
            CoreMsg::ArtistLoaded(epoch, res) => {
                if self.page == NavPage::Artist && epoch == self.navigation_epoch {
                    self.loading_artist = false;
                    match res {
                        Ok(ap) => {
                            self.current_artist_id = Some(ap.profile.id);
                            self.current_artist = Some(Arc::new(ap));
                        }
                        Err(e) => self.push_toast(format!("{}: {e}", loc("Failed to open artist", "Не удалось открыть артиста"))),
                    }
                }
            }
            CoreMsg::PlaylistFullLoaded(epoch, res) => {
                if self.page == NavPage::PlaylistDetail && epoch == self.navigation_epoch {
                    self.loading_playlist_detail = false;
                    match res {
                        Ok(pl) => {
                            let pl_id = pl.id;
                            let is_mine = self
                                .api
                                .current_profile()
                                .is_some_and(|u| u.id == pl.user.id);
                            let is_album = pl.is_album_or_release();
                            let pl_track_ids: HashSet<u64> =
                                pl.tracks.iter().map(|t| t.id).collect();
                            self.current_playlist_target = Some((pl.id, pl.urn.clone()));
                            self.current_playlist = Some(Arc::new(pl));
                            if self.playlist_recs_for_id == Some(pl_id) {
                                self.playlist_recs
                                    .retain(|t| !pl_track_ids.contains(&t.id));
                            } else if !is_album && is_mine {
                                self.request_playlist_recommendations(false);
                            }
                        }
                        Err(e) => self.push_toast(format!("{}: {e}", loc("Failed to load playlist", "Ошибка загрузки плейлиста"))),
                    }
                }
            }
            CoreMsg::SocialUpdated(account_id, kind, id, desired, removed, result) => {
                if self.api.current_profile().map(|p| p.id) != Some(account_id) {
                    return;
                }
                self.social_pending.remove(&(kind, id));
                match result {
                    Ok(()) => {
                        if kind == SocialKind::Like
                            && self.last_failed_like.as_ref().is_some_and(|(t, _)| t.id == id)
                        {
                            self.last_failed_like = None;
                            self.last_failed_like_at = None;
                        }
                    }
                    Err(error) => {
                        self.set_social_ui(kind, id, !desired);
                        let mut failed_like_track: Option<Track> = None;
                        if kind == SocialKind::Like {
                            let retry_t = if let Some((idx, track)) = removed {
                                let c = track.clone();
                                if !self.likes.iter().any(|t| t.id == id) {
                                    self.likes.insert(idx.min(self.likes.len()), track);
                                }
                                Some(c)
                            } else {
                                let found = self.likes.iter().find(|t| t.id == id).cloned();
                                if desired {
                                    self.likes.retain(|t| t.id != id);
                                }
                                found
                            };
                            if let Some(tr) = retry_t {
                                failed_like_track = Some(tr.clone());
                                self.last_failed_like = Some((tr, desired));
                                self.last_failed_like_at = Some(Instant::now());
                            }
                            self.likes_revision = self.likes_revision.wrapping_add(1);
                        }
                        let kind_label = match kind {
                            SocialKind::Like => "like",
                            SocialKind::Follow => "follow",
                            SocialKind::Repost => "repost",
                        };
                        tracing::warn!(
                            kind = kind_label,
                            id,
                            error_kind = ?error.kind,
                            status = ?error.status,
                            message = %error.message,
                            "social mutation failed"
                        );
                        if kind == SocialKind::Like {
                            let short_title: String = failed_like_track
                                .as_ref()
                                .map(|t| t.title.chars().take(32).collect())
                                .unwrap_or_else(|| loc("track", "трек").to_string());
                            let op_label = if desired {
                                format!("{} «{short_title}»", loc("like", "лайк"))
                            } else {
                                format!("{} «{short_title}»", loc("unlike", "снятие лайка"))
                            };
                            let msg = error.display(&op_label);
                            self.push_error_toast(msg);
                            if error.kind == MutationErrorKind::Captcha
                                && let Some(tr) = failed_like_track
                            {
                                let open_url =
                                    safe_soundcloud_url(tr.permalink_url.as_deref());
                                self.security_challenge = Some(SecurityChallengePrompt {
                                    title: loc(
                                        "SoundCloud verification required",
                                        "Требуется проверка SoundCloud",
                                    )
                                    .to_string(),
                                    message: if crate::i18n::is_russian() {
                                        format!(
                                            "SoundCloud запросил проверку безопасности при операции «{op_label}». Можно пройти проверку в видимом окне, открыть трек в браузере или сохранить его в локальный плейлист."
                                        )
                                    } else {
                                        format!(
                                            "SoundCloud requested a security check for \"{op_label}\". You can complete it in the visible window, open the track in your browser, or save it to a local playlist."
                                        )
                                    },
                                    challenge_url: error.challenge_url.clone(),
                                    open_url,
                                    action: ChallengeAction::LikeTrack {
                                        track: tr,
                                        like: desired,
                                    },
                                    busy: false,
                                });
                            }
                        } else {
                            let action = match kind {
                                SocialKind::Follow => {
                                    if desired {
                                        loc("follow", "подписка")
                                    } else {
                                        loc("unfollow", "отписка")
                                    }
                                }
                                SocialKind::Repost => {
                                    if desired {
                                        loc("repost", "репост")
                                    } else {
                                        loc("unrepost", "снятие репоста")
                                    }
                                }
                                SocialKind::Like => loc("like", "лайк"),
                            };
                            self.push_error_toast(error.display(action));
                        }
                    }
                }
                if kind == SocialKind::Like {
                    self.notify_island();
                }
            }
            CoreMsg::LocalTracksLoaded(id, tracks, notify) => {
                if id == self.local_scan {
                    let count = tracks.len();
                    self.local_tracks = tracks.clone();
                    self.local_tracks_arc = Arc::new(tracks);
                    if notify {
                        self.push_toast(format!("{}: {count}", loc("Local tracks found", "Найдено локальных треков")));
                    }
                }
            }
            CoreMsg::OfflineListLoaded(entries) => {
                self.offline_queue_arc = Arc::new(entries.iter().map(|e| e.track.clone()).collect());
                self.offline = entries;
            }
            CoreMsg::PlaylistMutated(res, ok_msg, pending_action) => {
                let is_create = matches!(
                    &pending_action,
                    Some(ChallengeAction::CreatePlaylist { .. })
                );
                if is_create {
                    self.playlist_create_pending = false;
                }
                let added_info = match &pending_action {
                    Some(ChallengeAction::AddTrackToPlaylist {
                        playlist_id,
                        track_id,
                        track,
                        ..
                    }) => Some((*playlist_id, *track_id, track.clone())),
                    _ => None,
                };
                if let Some((pid, tid, _)) = &added_info {
                    self.playlist_recs_adding.remove(&(*pid, *tid));
                }
                match res {
                    Ok(pl) => {
                        self.push_toast(ok_msg);
                        self.add_to_playlist_track = None;
                        self.new_playlist_title.clear();
                        if self.current_playlist.as_ref().is_some_and(|p| p.id == pl.id) {
                            let pl_id = pl.id;
                            let pl_urn = pl.urn.clone();
                            let added_tid = added_info.as_ref().map(|(_, tid, _)| *tid);
                            let full_ready = (pl.tracks.len() as u64) >= pl.track_count
                                && pl.tracks.iter().all(|t| !t.title.trim().is_empty());
                            if full_ready {
                                let ids: HashSet<u64> = pl.tracks.iter().map(|t| t.id).collect();
                                if self.playlist_recs_for_id == Some(pl_id) {
                                    self.playlist_recs.retain(|t| !ids.contains(&t.id));
                                }
                                self.current_playlist_target = Some((pl_id, pl_urn));
                                self.current_playlist = Some(Arc::new(pl));
                            } else {
                                if let Some((_, tid, Some(added_tr))) = added_info.clone()
                                    && let Some(cur) = self.current_playlist.clone()
                                {
                                    let mut updated = (*cur).clone();
                                    if !updated.tracks.iter().any(|t| t.id == tid) {
                                        updated.tracks.push(added_tr);
                                        updated.track_count =
                                            updated.track_count.max(updated.tracks.len() as u64);
                                    }
                                    self.current_playlist = Some(Arc::new(updated));
                                }
                                if self.playlist_recs_for_id == Some(pl_id)
                                    && let Some(tid) = added_tid
                                {
                                    self.playlist_recs.retain(|t| t.id != tid);
                                }
                                // Silently refresh metadata without pushing nav history or blanking the page.
                                self.fetch_playlist_epoch(pl_id, pl_urn);
                            }
                        }
                        self.load_playlists();
                        if is_create
                            && let Some((next_title, next_tracks, next_public)) =
                                self.playlist_create_queue.pop_front()
                        {
                            self.spawn_playlist_create(next_title, next_tracks, next_public);
                        }
                    }
                    Err(error) => {
                        if is_create && error.kind != MutationErrorKind::Captcha {
                            self.playlist_create_queue.clear();
                        }
                        let op_label = match &pending_action {
                            Some(ChallengeAction::CreatePlaylist { title, .. }) => {
                                format!("{} «{title}»", loc("create playlist", "создание плейлиста"))
                            }
                            Some(ChallengeAction::AddTrackToPlaylist {
                                playlist_title, ..
                            }) => format!("{} «{playlist_title}»", loc("add to playlist", "добавление в плейлист")),
                            _ => loc("edit playlist", "изменение плейлиста").to_string(),
                        };
                        tracing::warn!(
                            error_kind = ?error.kind,
                            status = ?error.status,
                            message = %error.message,
                            "playlist mutation failed"
                        );
                        self.push_error_toast(error.display(&op_label));
                        if error.kind == MutationErrorKind::Captcha
                            && let Some(action) = pending_action
                        {
                            let raw_url = match &action {
                                ChallengeAction::AddTrackToPlaylist {
                                    playlist_id,
                                    track,
                                    ..
                                } => self
                                    .playlists
                                    .iter()
                                    .find(|p| p.id == *playlist_id)
                                    .and_then(|p| p.permalink_url.as_deref())
                                    .or_else(|| {
                                        track.as_ref().and_then(|t| t.permalink_url.as_deref())
                                    }),
                                _ => None,
                            };
                            let open_url = safe_soundcloud_url(raw_url);
                            self.add_to_playlist_track = None;
                            self.security_challenge = Some(SecurityChallengePrompt {
                                title: loc(
                                    "SoundCloud verification required",
                                    "Требуется проверка SoundCloud",
                                )
                                .to_string(),
                                message: if crate::i18n::is_russian() {
                                    format!(
                                        "SoundCloud запросил проверку безопасности при операции «{op_label}». Можно пройти проверку в видимом окне, открыть страницу в браузере или сохранить локально."
                                    )
                                } else {
                                    format!(
                                        "SoundCloud requested a security check for \"{op_label}\". You can complete it in the visible window, open the page in your browser, or save locally."
                                    )
                                },
                                challenge_url: error.challenge_url.clone(),
                                open_url,
                                action,
                                busy: false,
                            });
                        }
                    }
                }
            }
            CoreMsg::PlaylistDeleted(pid, pl_title, res) => match res {
                Ok(()) => {
                    self.playlists.retain(|p| p.id != pid);
                    self.playlist_recs_excluded.remove(&pid);
                    if self.playlist_recs_for_id == Some(pid) {
                        self.playlist_recs.clear();
                        self.playlist_recs_for_id = None;
                        self.playlist_recs_loading = false;
                        self.playlist_recs_error = None;
                        self.playlist_recs_req_id = self.playlist_recs_req_id.wrapping_add(1);
                    }
                    if self.current_playlist.as_ref().is_some_and(|p| p.id == pid) {
                        self.current_playlist = None;
                        self.page = NavPage::Library;
                    }
                    self.push_toast(loc("Playlist deleted", "Плейлист удалён"));
                }
                Err(error) => {
                    let op_label = format!("{} «{pl_title}»", loc("delete playlist", "удаление плейлиста"));
                    tracing::warn!(
                        error_kind = ?error.kind,
                        status = ?error.status,
                        message = %error.message,
                        "playlist delete failed"
                    );
                    self.push_error_toast(error.display(&op_label));
                    if error.kind == MutationErrorKind::Captcha {
                        let open_url = safe_soundcloud_url(
                            self.playlists
                                .iter()
                                .find(|p| p.id == pid)
                                .and_then(|p| p.permalink_url.as_deref()),
                        );
                        self.security_challenge = Some(SecurityChallengePrompt {
                            title: loc(
                                "SoundCloud verification required",
                                "Требуется проверка SoundCloud",
                            )
                            .to_string(),
                            message: if crate::i18n::is_russian() {
                                format!(
                                    "SoundCloud запросил проверку безопасности при операции «{op_label}». Можно пройти проверку в видимом окне или открыть плейлист в браузере."
                                )
                            } else {
                                format!(
                                    "SoundCloud requested a security check for \"{op_label}\". You can complete it in the visible window or open the playlist in your browser."
                                )
                            },
                            challenge_url: error.challenge_url.clone(),
                            open_url,
                            action: ChallengeAction::DeletePlaylist {
                                playlist_id: pid,
                                playlist_title: pl_title,
                            },
                            busy: false,
                        });
                    }
                }
            },
            CoreMsg::ChallengeSolved(res) => match res {
                Ok(()) => {
                    self.push_toast_with_kind(
                        ToastKind::Success,
                        loc(
                            "Verification completed - retrying…",
                            "Проверка пройдена - повторяем действие…",
                        ),
                    );
                    self.retry_security_challenge_action();
                }
                Err(err) => {
                    if let Some(prompt) = self.security_challenge.as_mut() {
                        prompt.busy = false;
                    }
                    self.push_error_toast(err);
                }
            },
            CoreMsg::CommentPosted(tid, res) => match res {
                Ok(c) => {
                    let list = self.comments.entry(tid).or_default();
                    list.push(c);
                    list.sort_by_key(|x| x.timestamp_ms);
                    self.push_toast(loc("Comment posted!", "Комментарий опубликован!"));
                }
                Err(e) => self.push_toast(format!("{}: {e}", loc("Comment error", "Ошибка комментария"))),
            },
            CoreMsg::SocialLoaded(res) => {
                self.loading_social = false;
                if let Ok(soc) = res {
                    for u in &soc.followings {
                        self.followed_ids.insert(u.id);
                    }
                    self.social = soc;
                    self.jam_update_friends();
                }
            }
            CoreMsg::FriendActivityLoaded(uid, res) => {
                if self.selected_friend.as_ref().is_some_and(|u| u.id == uid) {
                    self.loading_friend_activity = false;
                    if let Ok(items) = res {
                        self.friend_activity = items.iter().map(|it| it.track.clone()).collect();
                        self.friend_activity_items = items;
                    }
                }
            }
            CoreMsg::ResolvedPlayTrack(res) => match res {
                Ok(req) => {
                    if !self.jam_is_guest() {
                        self.pending_play_request = Some(req);
                    }
                }
                Err(err) => {
                    if !self.jam_is_guest() {
                        self.push_error_toast(format!("{}: {err}", loc("Failed to open track", "Не удалось открыть трек")));
                    }
                }
            },
            CoreMsg::ResolvedJamTrack(track_id, res) => {
                self.pending_jam_track = Some((track_id, res));
            }
            CoreMsg::ReelsLoaded(append, res) => {
                self.loading_reels = false;
                if let Ok(tracks) = res {
                    if append {
                        let existing: HashSet<u64> = self.reels_tracks.iter().map(|t| t.id).collect();
                        for t in tracks {
                            if !existing.contains(&t.id) {
                                self.reels_tracks.push(t);
                            }
                        }
                    } else {
                        self.reels_tracks = tracks;
                        self.reels_index = 0;
                    }
                }
            }
            CoreMsg::WaveformLoaded(id, peaks) => {
                self.waveforms_pending.remove(&id);
                lru_touch(&mut self.waveforms_lru, id);
                while self.waveforms.len() >= 256 && !self.waveforms.contains_key(&id) {
                    if let Some(evict_id) = self.waveforms_lru.pop_front() {
                        if evict_id != id {
                            self.waveforms.remove(&evict_id);
                        }
                    } else {
                        break;
                    }
                }
                // Cache empty vec on failure too so Feed never re-fetches broken waveforms every frame
                self.waveforms.insert(id, peaks.unwrap_or_default());
            }
            CoreMsg::CommentsLoaded(id, list) => {
                self.comments_pending.remove(&id);
                lru_touch(&mut self.comments_lru, id);
                while self.comments.len() >= 64 && !self.comments.contains_key(&id) {
                    if let Some(evict_id) = self.comments_lru.pop_front() {
                        if evict_id != id {
                            self.comments.remove(&evict_id);
                        }
                    } else {
                        break;
                    }
                }
                self.comments.insert(id, list.unwrap_or_default());
            }
            CoreMsg::PlaylistRecsLoaded(pl_id, req_id, session_gen, res) => {
                if session_gen != self.api.session_generation() {
                    return;
                }
                if self.playlist_recs_for_id != Some(pl_id)
                    || self.playlist_recs_req_id != req_id
                {
                    return;
                }
                self.playlist_recs_loading = false;
                match res {
                    Ok(list) => {
                        let pl_ids: HashSet<u64> = self
                            .current_playlist
                            .as_ref()
                            .filter(|p| p.id == pl_id)
                            .map(|p| p.tracks.iter().map(|t| t.id).collect())
                            .unwrap_or_default();
                        let clean: Vec<Track> = list
                            .into_iter()
                            .filter(|t| {
                                !pl_ids.contains(&t.id) && !self.blocklist.is_track_blocked(t)
                            })
                            .collect();
                        if clean.is_empty()
                            && self
                                .playlist_recs_excluded
                                .get(&pl_id)
                                .is_some_and(|s| !s.is_empty())
                        {
                            // Pool exhausted after multiple refreshes: reset skipped list and retry once.
                            self.playlist_recs_excluded.remove(&pl_id);
                            self.request_playlist_recommendations(false);
                            return;
                        }
                        self.playlist_recs_error = None;
                        self.playlist_recs = clean;
                    }
                    Err(err) => {
                        self.playlist_recs_error = Some(err);
                    }
                }
            }
            CoreMsg::RelatedLoaded(id, req_id, session_gen, res) => {
                if session_gen != self.api.session_generation() {
                    return;
                }
                if self.related_req_ids.get(&id) != Some(&req_id) {
                    return;
                }
                self.related_req_ids.remove(&id);
                self.related_pending.remove(&id);
                if self.loading_related_for == Some(id) {
                    self.loading_related_for = None;
                }
                match res {
                    Ok(tracks) if !tracks.is_empty() => {
                        let tracks: Vec<Track> = tracks
                            .into_iter()
                            .filter(|t| !self.blocklist.is_track_blocked(t))
                            .collect();
                        self.related_retry_after.remove(&id);
                        self.related_retry_lru.retain(|&k| k != id);
                        if self.related_tracks.len() >= 64 && !self.related_tracks.contains_key(&id) {
                            let evict_id = self
                                .related_tracks
                                .keys()
                                .copied()
                                .find(|&k| k != id && Some(k) != self.active_related_track_id)
                                .or_else(|| self.related_tracks.keys().copied().find(|&k| k != id));
                            if let Some(evict_id) = evict_id {
                                self.related_tracks.remove(&evict_id);
                            }
                        }
                        self.related_tracks.insert(id, tracks);
                    }
                    other => {
                        let is_err = other.is_err();
                        let now = Instant::now();
                        if self.related_retry_after.len() >= 128 {
                            self.related_retry_after.retain(|_, &mut until| until > now);
                            self.related_retry_lru
                                .retain(|k| self.related_retry_after.contains_key(k));
                            while self.related_retry_after.len() >= 128 {
                                if let Some(evict_id) = self.related_retry_lru.pop_front() {
                                    self.related_retry_after.remove(&evict_id);
                                } else {
                                    break;
                                }
                            }
                        }
                        // Never permanently poison `related_tracks` with an empty list on error/empty;
                        // apply a cooldown so render loops don't hammer the API while still allowing retry.
                        let delay = Duration::from_secs(if is_err { 15 } else { 60 });
                        self.related_retry_after.insert(id, now + delay);
                        lru_touch(&mut self.related_retry_lru, id);
                    }
                }
            }
            CoreMsg::LyricsLoaded(tid, req, lyrics) => {
                if tid == self.lyrics_track_id && req == self.lyrics_fetch_id {
                    self.lyrics_loading = false;
                    self.lyrics_loaded_at = Some(Instant::now());
                    self.current_lyrics = Some(lyrics);
                    self.notify_island();
                }
            }
            CoreMsg::DiagnosticsDone(rep) => {
                self.diag_running = false;
                let cache = self.api.net().export_strategy_cache();
                let st = self.api.storage();
                self.rt.spawn_blocking(move || {
                    let _ = st.set_json("net_strategy_cache_v1", &cache);
                });
                self.diag_report = Some(rep);
            }
            CoreMsg::SelftestDone(res) => {
                self.selftest_running = false;
                self.selftest_status = Some(res.message.clone());
                self.push_toast(format!("{}: {}", loc("Anti-block", "Анти-блок"), res.message));
            }
            CoreMsg::ImportProgress(done, total, matched) => {
                if self.import_running {
                    self.import_progress = Some((done, total, matched));
                }
            }
            CoreMsg::PlaylistImported(res) => {
                self.import_running = false;
                self.import_progress = None;
                self.import_cancel = None;
                match res {
                    Ok(report) => {
                        self.import_error = None;
                        self.import_name = report
                            .playlist_title
                            .clone()
                            .filter(|s| !s.trim().is_empty())
                            .unwrap_or_else(|| format!("{} · {}", loc("Import", "Импорт"), report.platform.title()));
                        self.import_review = Some(report);
                    }
                    Err(e) => {
                        self.import_error = Some(e.clone());
                        self.push_toast(format!("{}: {e}", loc("Import failed", "Импорт не удался")));
                    }
                }
            }
            CoreMsg::ImportCandidates(idx, res) => {
                self.import_lookup = None;
                match res {
                    Ok(cands) => {
                        if let Some(row) = self
                            .import_review
                            .as_mut()
                            .and_then(|r| r.rows.get_mut(idx))
                        {
                            row.selected = if cands.len() == 1 { Some(cands[0].id) } else { None };
                            row.candidates = cands;
                            row.lookup_failed = false;
                        }
                    }
                    Err(e) => {
                        if let Some(row) = self
                            .import_review
                            .as_mut()
                            .and_then(|r| r.rows.get_mut(idx))
                        {
                            row.lookup_failed = true;
                        }
                        self.push_toast(e);
                    }
                }
                if let Some((next_idx, next_q)) = self.import_retry_queue.pop() {
                    self.lookup_import_row(next_idx, next_q);
                }
            }
            CoreMsg::NetConfigSaved {
                cfg,
                result,
                success_toast,
                probe_after,
            } => {
                self.net_config_saving = false;
                match result {
                    Ok(()) => {
                        self.net_config_error = None;
                        self.net_draft.on_save_result(Ok(&cfg));
                        if let Some(msg) = success_toast {
                            self.push_toast(msg);
                        }
                        if probe_after {
                            let net = self.api.net();
                            self.rt.spawn(async move {
                                let _ = net.probe_connectivity().await;
                            });
                        }
                    }
                    Err(err) => {
                        let msg = format!("{}: {err}", loc("Failed to save network settings", "Не удалось сохранить настройки сети"));
                        self.net_config_error = Some(msg.clone());
                        self.net_draft.on_save_result(Err(&msg));
                        self.push_toast(msg);
                    }
                }
            }
            CoreMsg::NetDraftProbeDone(res) => {
                self.net_draft.probe_testing = false;
                self.net_draft.probe_result = Some(res);
            }
            CoreMsg::MediaCacheCleared(report) => {
                self.cache_generation = self.cache_generation.wrapping_add(1);
                let mb = report.freed_bytes as f64 / (1024.0 * 1024.0);
                if report.is_complete() {
                    self.push_toast(if crate::i18n::is_russian() {
                        format!(
                            "Кэш очищен: удалено {} файлов ({mb:.1} MB)",
                            report.deleted_files
                        )
                    } else {
                        format!(
                            "Cache cleared: removed {} files ({mb:.1} MB)",
                            report.deleted_files
                        )
                    });
                } else {
                    self.push_toast(if crate::i18n::is_russian() {
                        format!(
                            "Кэш очищен частично: удалено {} ({mb:.1} MB), пропущено {}",
                            report.deleted_files, report.skipped_files
                        )
                    } else {
                        format!(
                            "Cache partially cleared: removed {} ({mb:.1} MB), skipped {}",
                            report.deleted_files, report.skipped_files
                        )
                    });
                }
            }
            CoreMsg::WallpapersCleaned(report) => {
                self.cache_generation = self.cache_generation.wrapping_add(1);
                let mb = report.freed_bytes as f64 / (1024.0 * 1024.0);
                if report.deleted_files == 0 && report.is_complete() {
                    self.push_toast(loc(
                        "No unused wallpapers to remove",
                        "Неиспользуемых обоев нет",
                    ));
                } else if report.is_complete() {
                    self.push_toast(if crate::i18n::is_russian() {
                        format!(
                            "Удалено {} старых файлов обоев ({mb:.1} MB)",
                            report.deleted_files
                        )
                    } else {
                        format!(
                            "Removed {} unused wallpaper files ({mb:.1} MB)",
                            report.deleted_files
                        )
                    });
                } else {
                    self.push_toast(if crate::i18n::is_russian() {
                        format!(
                            "Обои очищены частично: удалено {} ({mb:.1} MB), пропущено {}",
                            report.deleted_files, report.skipped_files
                        )
                    } else {
                        format!(
                            "Wallpapers partially cleaned: removed {} ({mb:.1} MB), skipped {}",
                            report.deleted_files, report.skipped_files
                        )
                    });
                }
            }
            CoreMsg::CloudPlaysSynced(res) => {
                self.cloud_sync_in_flight = false;
                let mut next_delay_secs = 60u64;
                match res {
                    Ok(resp) => {
                        if resp.accepted > 0 || resp.duplicates > 0 {
                            self.cloud_last_synced_at = Some(Instant::now());
                            tracing::info!(
                                accepted = resp.accepted,
                                duplicates = resp.duplicates,
                                skipped = resp.skipped,
                                "cloud play sync completed"
                            );
                        }
                        if resp.accepted + resp.duplicates >= rc_core::SYNC_BATCH_SIZE {
                            next_delay_secs = 2;
                        }
                    }
                    Err(err) => {
                        tracing::warn!("cloud play sync skipped/failed: {err}");
                    }
                }
                self.next_cloud_sync_at = Some(Instant::now() + Duration::from_secs(next_delay_secs));
            }
            CoreMsg::PublicConfigLoaded(cfg) => {
                self.yearly_recap_enabled = cfg.yearly_recap_enabled;
                self.relay_enabled = cfg.relay_enabled;
                if !cfg.yearly_recap_enabled && self.page == NavPage::Stats {
                    self.page = NavPage::Home;
                }
                if !cfg.relay_enabled && self.net_draft.force_chunked_relay {
                    self.net_draft.force_chunked_relay = false;
                    self.net_draft.mark_dirty();
                    self.apply_net_draft(None, false);
                }
            }
            CoreMsg::LeaderboardLoaded(period, res) => {
                if period != self.leaderboard_period {
                    return;
                }
                self.leaderboard_loading = false;
                match res {
                    Ok(rows) => {
                        self.leaderboard_error = None;
                        self.leaderboard = rows;
                    }
                    Err(err) => {
                        self.leaderboard_error = Some(err);
                    }
                }
            }
            CoreMsg::UpdateCheckDone(manual, res) => {
                self.update_check_in_flight = false;
                self.update_checked_once = true;
                match res {
                    Ok(resp) => {
                        self.next_update_check_at =
                            Some(Instant::now() + Duration::from_secs(6 * 3600));
                        self.update_check_error = None;
                        self.current_release_notes = resp.current_release.clone();
                        let next_update = resp
                            .latest
                            .filter(|r| is_newer_version(CURRENT_VERSION, &r.version));
                        let newly_found = next_update
                            .as_ref()
                            .is_some_and(|r| {
                                self.update_notified_version.as_deref() != Some(r.version.as_str())
                                    && self.update_dismissed_version.as_deref()
                                        != Some(r.version.as_str())
                            });
                        if newly_found && let Some(ref rel) = next_update {
                            self.update_notified_version = Some(rel.version.clone());
                            self.push_toast_with_kind(
                                ToastKind::Info,
                                format!(
                                    "{} v{}",
                                    loc("Nimbus update available:", "Доступно обновление Nimbus:"),
                                    rel.version
                                ),
                            );
                        }
                        self.available_update = next_update;

                        if self.pending_launch_changelog {
                            self.pending_launch_changelog = false;
                            if let Some(rel) = resp.current_release {
                                self.whats_new_modal = Some(rel);
                                self.whats_new_is_update_preview = false;
                            } else {
                                self.mark_current_version_seen();
                            }
                        } else if manual {
                            if let Some(ref rel) = self.available_update {
                                self.whats_new_modal = Some(rel.clone());
                                self.whats_new_is_update_preview = true;
                            } else {
                                self.push_toast_with_kind(
                                    ToastKind::Success,
                                    loc(
                                        "You have the latest version of Nimbus",
                                        "У вас установлена последняя версия Nimbus",
                                    ),
                                );
                            }
                        }
                    }
                    Err(err) => {
                        tracing::debug!("update check failed: {err}");
                        self.update_check_error = Some(err);
                        // Retry after 45s on transient startup/network errors instead of waiting 6 hours,
                        // waking the UI loop once due so idle pacing never skips the retry.
                        self.next_update_check_at = Some(Instant::now() + Duration::from_secs(45));
                        let wake = self.wake_slot.clone();
                        self.rt.spawn(async move {
                            tokio::time::sleep(Duration::from_secs(45)).await;
                            crate::wake_ui(&wake);
                        });
                        if self.pending_launch_changelog {
                            // Keep pending_launch_changelog=false for this launch so offline users
                            // aren't spammed later mid-session; next restart will retry.
                            self.pending_launch_changelog = false;
                        }
                        if manual {
                            self.push_error_toast(loc(
                                "Could not check for updates",
                                "Не удалось проверить обновления",
                            ));
                        }
                    }
                }
            }
            CoreMsg::PrivacySyncDone(res) => {
                if let Err(err) = res {
                    tracing::debug!("privacy sync failed: {err}");
                }
            }
            CoreMsg::AutoUpdateProgress(done, total) => {
                self.auto_update_progress = Some((done, total));
            }
            CoreMsg::AutoUpdateDone(res) => {
                self.auto_update_in_flight = false;
                self.auto_update_progress = None;
                match res {
                    Ok(target_ver) => {
                        let _ = self
                            .api
                            .storage()
                            .set_json("pending_changelog_version_v1", &target_ver);
                        self.whats_new_modal = None;
                        self.should_quit_for_update = true;
                    }
                    Err(err) => {
                        self.push_error_toast(err);
                    }
                }
            }
            CoreMsg::Toast(t) => self.push_toast(t),
        }
    }

    // ---- Auth Domain ----
    pub fn verify_saved_session(&mut self) {
        let api = self.api.clone();
        let inbox = self.inbox.clone();
        self.rt.spawn(async move {
            let gen_id = api.session_generation();
            let res = match tokio::time::timeout(
                Duration::from_secs(45),
                api.verify_saved_session_status(),
            )
            .await
            {
                Ok(r) => r,
                Err(_) => Err(rc_core::SessionVerifyError::Transient(
                    loc("Session check timed out", "Таймаут проверки сессии").into(),
                )),
            };
            if api.session_generation() == gen_id {
                inbox.send(CoreMsg::SessionVerified(gen_id, res));
            }
        });
    }

    pub fn retry_session_check_now(&mut self) {
        if !self.api.has_token() {
            self.push_toast(loc("No saved session key.", "Нет сохранённого ключа сессии."));
            return;
        }
        self.pending_session_reverify_at = None;
        self.session_unauthorized_attempts = 0;
        self.auth = AuthPhase::CheckingSaved;
        self.verify_saved_session();
    }

    pub fn start_browser_auto_login(&mut self) {
        if matches!(self.auth, AuthPhase::SigningIn | AuthPhase::CheckingSaved) {
            return;
        }
        self.login_attempt_id = self.login_attempt_id.wrapping_add(1);
        let attempt = self.login_attempt_id;
        self.browser_signin_opened = true;
        self.browser_login_stage = Some(rc_core::auth::BrowserLoginStage::LaunchingBrowser);
        self.auth = AuthPhase::SigningIn;
        let api = self.api.clone();
        let inbox = self.inbox.clone();
        let st_inbox = self.inbox.clone();
        let gen_id = api.session_generation();
        let task = self.rt.spawn(async move {
            let result = api
                .login_via_browser_with_stage(move |stage| {
                    st_inbox.send(CoreMsg::BrowserLoginStage(attempt, stage));
                })
                .await
                .map_err(|e| format!("{e:#}"));
            let expected = if result.is_ok() { gen_id.wrapping_add(1) } else { gen_id };
            if api.session_generation() == expected {
                inbox.send(CoreMsg::LoginResult(attempt, expected, result));
            }
        });
        self.login_task = Some(task.abort_handle());
    }

    pub fn open_signin_page(&mut self) {
        if matches!(self.auth, AuthPhase::SigningIn | AuthPhase::CheckingSaved) {
            return;
        }
        self.browser_signin_opened = true;
        self.auth = AuthPhase::Required { error: None };
        let inbox = self.inbox.clone();
        self.rt.spawn_blocking(move || {
            if !rc_core::auth::open_in_default_browser(rc_core::auth::SOUNDCLOUD_SIGNIN_URL) {
                inbox.send(CoreMsg::BrowserLaunchFailed);
            }
        });
    }

    pub fn submit_manual_token(&mut self) {
        if matches!(self.auth, AuthPhase::SigningIn | AuthPhase::CheckingSaved) {
            return;
        }
        let raw = self.token_input.trim().to_string();
        if rc_core::parse_oauth_token_input(&raw).is_none() {
            self.auth = AuthPhase::Required {
                error: Some(loc("Enter a valid SoundCloud oauth_token", "Вставь корректный oauth_token SoundCloud").into()),
            };
            return;
        }
        self.login_attempt_id = self.login_attempt_id.wrapping_add(1);
        let attempt = self.login_attempt_id;
        self.token_input.clear();
        self.auth = AuthPhase::SigningIn;
        let api = self.api.clone();
        let inbox = self.inbox.clone();
        let gen_id = api.session_generation();
        let task = self.rt.spawn(async move {
            let res = match tokio::time::timeout(Duration::from_secs(120), api.login_with_token(&raw)).await {
                Ok(r) => r.map_err(|e| format!("{e:#}")),
                Err(_) => Err(loc("Sign-in timed out (120s)", "Таймаут авторизации (120с)").into()),
            };
            let expected = if res.is_ok() { gen_id.wrapping_add(1) } else { gen_id };
            if api.session_generation() == expected {
                inbox.send(CoreMsg::LoginResult(attempt, expected, res));
            }
        });
        self.login_task = Some(task.abort_handle());
    }

    pub fn cancel_signin(&mut self) {
        self.login_attempt_id = self.login_attempt_id.wrapping_add(1);
        self.api.cancel_login();
        if let Some(t) = self.login_task.take() {
            t.abort();
        }
        self.browser_signin_opened = false;
        self.browser_login_stage = None;
        self.token_input.clear();
        self.auth = AuthPhase::Required { error: None };
    }

    pub fn logout(&mut self) {
        self.login_attempt_id = self.login_attempt_id.wrapping_add(1);
        if let Some(t) = self.login_task.take() {
            t.abort();
        }
        self.pending_session_reverify_at = None;
        self.session_reverify_attempts = 0;
        self.session_unauthorized_attempts = 0;
        self.token_input.clear();
        let error = self
            .api
            .logout()
            .err()
            .map(|_| loc("Failed to remove session from database", "Не удалось удалить сессию из базы").to_string());
        let (tx, rx) = std::sync::mpsc::channel();
        self.inbox_pending = Arc::new(AtomicUsize::new(0));
        self.inbox = CoreTx {
            tx,
            wake: self.wake_slot.clone(),
            pending: self.inbox_pending.clone(),
        };
        self.inbox_rx = rx;
        self.home_shelves.clear();
        self.home_error = None;
        self.home_playlist_epoch = self.home_playlist_epoch.wrapping_add(1);
        self.home_playlist_requests.clear();
        self.home_playlist_pending = 0;
        self.stream_items.clear();
        self.stream_next_href = None;
        self.likes.clear();
        self.likes_next_href = None;
        if let Some(t) = self.likes_sync_task.take() {
            t.abort();
        }
        self.likes_revision = self.likes_revision.wrapping_add(1);
        self.likes_filter_cache = None;
        self.archive = None;
        self.archive_loading = false;
        self.archive_open = false;
        self.playlists.clear();
        self.playlist_create_pending = false;
        self.add_to_playlist_track = None;
        self.history.clear();
        self.history_arc = Arc::new(Vec::new());
        self.liked_ids.clear();
        self.followed_ids.clear();
        self.reposted_ids.clear();
        self.social_pending.clear();
        self.artist_nimbus_status.clear();
        self.last_failed_like = None;
        self.last_failed_like_at = None;
        self.security_challenge = None;
        self.social = SocialOverview::default();
        self.selected_friend = None;
        self.friend_activity.clear();
        self.friend_activity_items.clear();
        self.live_friends.clear();
        self.clear_jam_local_state();
        self.jam_identified_user_id = None;
        self.cloud_sync.clear_session();
        self.leaderboard.clear();
        self.leaderboard_error = None;
        self.next_cloud_sync_at = None;
        self.cloud_sync_in_flight = false;
        self.jam_client.leave_room();
        self.jam_client.clear_presence();
        self.reels_tracks.clear();
        self.reels_index = 0;
        self.waveforms.clear();
        self.waveforms_lru.clear();
        self.waveforms_pending.clear();
        self.comments.clear();
        self.comments_lru.clear();
        self.comments_pending.clear();
        self.comment_draft.clear();
        self.related_tracks.clear();
        self.related_pending.clear();
        self.related_req_ids.clear();
        self.related_retry_after.clear();
        self.related_retry_lru.clear();
        self.related_fetch_seq = self.related_fetch_seq.wrapping_add(1);
        self.active_related_track_id = None;
        self.loading_related_for = None;
        self.lyrics_track_id = 0;
        self.current_lyrics = None;
        self.lyrics_loading = false;
        self.lyrics_loaded_at = None;
        self.lyrics_prefetched.clear();
        self.search_results = SearchResults::default();
        self.live_search_results = SearchResults::default();
        self.recent_searches.clear();
        if let Some(cancel) = self.import_cancel.take() {
            cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        self.import_running = false;
        self.import_error = None;
        self.import_progress = None;
        self.import_review = None;
        self.import_lookup = None;
        self.import_retry_queue.clear();
        self.playlist_create_queue.clear();
        self.toasts.clear();
        self.loading_home = false;
        self.loading_stream = false;
        self.loading_likes = false;
        self.loading_playlists = false;
        self.loading_history = false;
        self.loading_search = false;
        self.loading_artist = false;
        self.loading_playlist_detail = false;
        self.loading_social = false;
        self.loading_friend_activity = false;
        self.loading_reels = false;
        self.nav_back.clear();
        self.nav_forward.clear();
        self.current_track_detail = None;
        self.current_artist = None;
        self.current_artist_id = None;
        self.current_playlist = None;
        self.current_playlist_target = None;
        self.playlist_recs.clear();
        self.playlist_recs_for_id = None;
        self.playlist_recs_loading = false;
        self.playlist_recs_error = None;
        self.playlist_recs_adding.clear();
        self.playlist_recs_excluded.clear();
        self.playlist_recs_req_id = self.playlist_recs_req_id.wrapping_add(1);
        self.live_search_loading = false;
        self.live_search_seq = self.live_search_seq.wrapping_add(1);
        self.page = NavPage::Home;
        self.auth = AuthPhase::Required { error };
        self.notify_island();
    }

    pub fn home_playlist_key(playlist: &Playlist) -> String {
        playlist
            .urn
            .clone()
            .unwrap_or_else(|| format!("playlist:{}", playlist.id))
    }

    pub fn request_home_playlist_details(&mut self, playlist: &Playlist) {
        let local_art = playlist.best_artwork_url().is_some();
        if self.loading_home
            || self.home_playlist_pending >= 6
            || (local_art && playlist.track_count > 0)
        {
            return;
        }
        let key = Self::home_playlist_key(playlist);
        if !self.home_playlist_requests.insert(key.clone()) {
            return;
        }
        self.home_playlist_pending += 1;
        let epoch = self.home_playlist_epoch;
        let api = self.api.clone();
        let inbox = self.inbox.clone();
        let id = playlist.id;
        let urn = playlist.urn.clone();
        self.rt.spawn(async move {
            let result = api.get_playlist_full_ref(id, urn.as_deref()).await.ok();
            inbox.send(CoreMsg::HomePlaylistLoaded(key, epoch, result));
        });
    }

    // ---- Network Domain ----
    pub fn apply_net_draft(&mut self, toast: Option<&str>, probe_after: bool) -> bool {
        let base = self.api.net().config();
        match self.net_draft.build_validated_config(&base) {
            Ok(cfg) => self.save_net_config(cfg, toast, probe_after),
            Err(err) => {
                self.net_config_error = Some(err.clone());
                self.push_toast(err);
                false
            }
        }
    }

    pub fn save_net_config(
        &mut self,
        cfg: rc_net::NetConfig,
        toast: Option<&str>,
        probe_after: bool,
    ) -> bool {
        if self.net_config_saving {
            return false;
        }
        self.net_config_error = None;
        self.net_config_saving = true;
        let storage = self.api.storage();
        let net = self.api.net();
        let prev_cfg = net.config();
        // Apply immediately in-memory so clicking "Auto bypass" then "Sign in" right away
        // never races ahead of the SQLite write and launches WebView2 with stale Direct config.
        net.update_config(cfg.clone());
        let inbox = self.global_inbox.clone();
        let toast_owned = toast.map(str::to_owned);
        self.rt.spawn(async move {
            let cfg_db = cfg.clone();
            let res = tokio::task::spawn_blocking(move || {
                if let Err(err) = storage.set_protected_json("net_config", &cfg_db) {
                    net.update_config(prev_cfg);
                    return Err(err);
                }
                Ok::<(), anyhow::Error>(())
            })
            .await
            .map_err(|e| format!("{}: {e}", loc("Task aborted", "Задача прервана")))
            .and_then(|r| r.map_err(|e| format!("{e:#}")));
            inbox.send(CoreMsg::NetConfigSaved {
                cfg,
                result: res,
                success_toast: toast_owned,
                probe_after,
            });
        });
        true
    }

    pub fn test_net_draft_connectivity(&mut self) {
        if self.net_draft.probe_testing {
            return;
        }
        let base = self.api.net().config();
        let cfg = match self.net_draft.build_validated_config(&base) {
            Ok(c) => c,
            Err(e) => {
                self.net_config_error = Some(e);
                return;
            }
        };
        self.net_draft.probe_testing = true;
        self.net_draft.probe_result = None;
        let inbox = self.global_inbox.clone();
        self.rt.spawn(async move {
            let client = rc_net::NetClient::new(cfg);
            let res = match tokio::time::timeout(Duration::from_secs(12), client.probe_connectivity()).await {
                Ok(Ok(ms)) => Ok(format!("{} ({ms} ms)", loc("Connection works", "Соединение работает"))),
                Ok(Err(e)) => Err(format!("{}: {e}", loc("Check failed", "Проверка не пройдена"))),
                Err(_) => Err(loc("Connection check timed out (12s)", "Таймаут проверки соединения (12с)").into()),
            };
            inbox.send(CoreMsg::NetDraftProbeDone(res));
        });
    }

    pub fn run_diagnostics(&mut self) {
        if self.diag_running {
            return;
        }
        self.diag_running = true;
        let net = self.api.net();
        let inbox = self.global_inbox.clone();
        self.rt.spawn(async move {
            let rep = net.run_connection_diagnostics().await;
            inbox.send(CoreMsg::DiagnosticsDone(rep));
        });
    }

    pub fn run_quick_selftest(&mut self) {
        if self.selftest_running {
            return;
        }
        self.selftest_running = true;
        let net = self.api.net();
        let inbox = self.global_inbox.clone();
        self.rt.spawn(async move {
            let res = rc_net::run_quick_selftest(&net, true).await;
            inbox.send(CoreMsg::SelftestDone(res));
        });
    }

    pub fn clear_media_cache_bg(&mut self) {
        let storage = self.api.storage();
        let inbox = self.global_inbox.clone();
        self.rt.spawn_blocking(move || {
            let rep = storage.clear_media_cache_report();
            inbox.send(CoreMsg::MediaCacheCleared(rep));
        });
    }

    pub fn clear_unused_wallpapers_bg(&mut self) {
        let storage = self.api.storage();
        let inbox = self.global_inbox.clone();
        self.rt.spawn_blocking(move || {
            let keep = collect_referenced_wallpaper_files(&storage);
            let rep = storage.clear_unused_wallpapers_report(&keep);
            inbox.send(CoreMsg::WallpapersCleaned(rep));
        });
    }

    // ---- Navigation Domain ----
    pub fn can_go_back(&self) -> bool {
        !self.nav_back.is_empty()
    }
    pub fn can_go_forward(&self) -> bool {
        !self.nav_forward.is_empty()
    }

    fn capture_nav(&self) -> CoreNavSnapshot {
        CoreNavSnapshot {
            page: self.page,
            library_tab: self.library_tab,
            track_detail: self.current_track_detail.clone(),
            artist: self.current_artist.clone(),
            artist_id: self.current_artist_id,
            playlist: self.current_playlist.clone(),
            playlist_id: self.current_playlist_target.as_ref().map(|(id, _)| *id),
            playlist_urn: self.current_playlist_target.as_ref().and_then(|(_, u)| u.clone()),
        }
    }

    pub fn push_nav_snapshot(&mut self) {
        self.navigation_epoch = self.navigation_epoch.wrapping_add(1);
        let snap = self.capture_nav();
        self.nav_back.push(snap);
        if self.nav_back.len() > 12 {
            self.nav_back.remove(0);
        }
        self.nav_forward.clear();
    }

    fn restore_nav(&mut self, snap: CoreNavSnapshot) {
        self.navigation_epoch = self.navigation_epoch.wrapping_add(1);
        self.page = snap.page;
        self.library_tab = snap.library_tab;
        self.current_track_detail = snap.track_detail;
        self.current_artist = snap.artist;
        self.current_artist_id = snap.artist_id;
        self.current_playlist = snap.playlist;
        self.current_playlist_target = snap.playlist_id.map(|id| (id, snap.playlist_urn));
        if self.page == NavPage::Artist && self.current_artist.is_none()
            && let Some(uid) = self.current_artist_id
        {
            self.fetch_artist_epoch(uid);
        }
        if self.page == NavPage::PlaylistDetail && self.current_playlist.is_none()
            && let Some((pid, ref urn)) = self.current_playlist_target.clone()
        {
            self.fetch_playlist_epoch(pid, urn.clone());
        }
    }

    pub fn go_back(&mut self) {
        if let Some(prev) = self.nav_back.pop() {
            let cur = self.capture_nav();
            self.nav_forward.push(cur);
            self.restore_nav(prev);
        }
    }

    pub fn go_forward(&mut self) {
        if let Some(next) = self.nav_forward.pop() {
            let cur = self.capture_nav();
            self.nav_back.push(cur);
            self.restore_nav(next);
        }
    }

    /// Steps back in navigation history, or returns directly to Home from another page.
    /// Returns `true` when navigation changed, or `false` if already at Home with no back history.
    pub fn navigate_back_or_home(&mut self) -> bool {
        if self.can_go_back() {
            self.go_back();
            true
        } else if self.page != NavPage::Home {
            self.navigation_epoch = self.navigation_epoch.wrapping_add(1);
            self.page = NavPage::Home;
            self.nav_forward.clear();
            if self.api.has_token() && self.home_shelves.is_empty() {
                self.load_home();
            }
            true
        } else {
            false
        }
    }

    pub fn navigate_to(&mut self, page: NavPage) {
        let was_different = self.page != page;
        if was_different {
            self.push_nav_snapshot();
            self.page = page;
        }
        match page {
            NavPage::Home if self.home_shelves.is_empty() => self.load_home(),
            NavPage::Feed if self.stream_items.is_empty() => self.load_stream(),
            NavPage::Library => {
                if self.likes.is_empty() {
                    self.load_likes();
                }
                if self.playlists.is_empty() {
                    self.load_playlists();
                }
                if self.history.is_empty() {
                    self.load_history();
                }
            }
            NavPage::Friends if self.social.followings.is_empty() => self.load_social(),
            NavPage::Reels if was_different || self.reels_tracks.is_empty() => {
                self.load_reels(false);
            }
            _ => {}
        }
    }

    pub fn open_track_hero(&mut self, track: Track) {
        let tid = track.id;
        self.request_waveform(&track);
        self.request_comments(tid);
        self.ensure_related_for_track(&track);
        self.push_nav_snapshot();
        self.current_track_detail = Some(Arc::new(track));
        self.page = NavPage::TrackDetail;
    }

    fn fetch_artist_epoch(&mut self, user_id: u64) {
        self.loading_artist = true;
        let epoch = self.navigation_epoch;
        let api = self.api.clone();
        let inbox = self.inbox.clone();
        self.rt.spawn(async move {
            let res = api.get_artist_page(user_id).await.map_err(|e| e.to_string());
            inbox.send(CoreMsg::ArtistLoaded(epoch, res));
        });
        if let Some(base_url) = self.cloud_api_base_url() {
            let client = self.cloud_sync.clone();
            let g_inbox = self.global_inbox.clone();
            self.rt.spawn(async move {
                let res = client
                    .fetch_user_nimbus_status(&base_url, user_id)
                    .await
                    .map_err(|e| e.to_string());
                g_inbox.send(CoreMsg::ArtistNimbusStatusLoaded(epoch, user_id, res));
            });
        }
    }

    pub fn open_artist(&mut self, user_id: u64) {
        if user_id == 0 {
            return;
        }
        self.push_nav_snapshot();
        self.page = NavPage::Artist;
        self.current_artist = None;
        self.current_artist_id = Some(user_id);
        self.fetch_artist_epoch(user_id);
    }

    fn fetch_playlist_epoch(&mut self, playlist_id: u64, urn: Option<String>) {
        self.loading_playlist_detail = true;
        let epoch = self.navigation_epoch;
        let api = self.api.clone();
        let inbox = self.inbox.clone();
        self.rt.spawn(async move {
            let res = api
                .get_playlist_full_ref(playlist_id, urn.as_deref())
                .await
                .map_err(|e| e.to_string());
            inbox.send(CoreMsg::PlaylistFullLoaded(epoch, res));
        });
    }

    pub fn open_playlist_ref(&mut self, pl: &Playlist) {
        if pl.id == 0 && pl.urn.as_deref().is_none_or(str::is_empty) {
            return;
        }
        self.push_nav_snapshot();
        self.page = NavPage::PlaylistDetail;
        self.current_playlist = None;
        self.current_playlist_target = Some((pl.id, pl.urn.clone()));
        if self.playlist_recs_for_id != Some(pl.id) {
            self.playlist_recs.clear();
            self.playlist_recs_for_id = None;
            self.playlist_recs_loading = false;
            self.playlist_recs_error = None;
            self.playlist_recs_req_id = self.playlist_recs_req_id.wrapping_add(1);
        }
        self.fetch_playlist_epoch(pl.id, pl.urn.clone());
    }

    // ---- Library, Social, Search, Reels, Lyrics, Local & Offline ----
    fn refresh_account_ids(&mut self) {
        self.liked_ids = self.api.account_social_ids(SocialKind::Like);
        self.followed_ids = self.api.account_social_ids(SocialKind::Follow);
        self.reposted_ids = self.api.account_social_ids(SocialKind::Repost);
        self.notify_island();
    }

    pub fn refresh_initial_library(&mut self) {
        self.load_home();
        self.load_stream();
        self.load_likes();
        self.load_playlists();
    }

    pub fn load_home(&mut self) {
        if self.loading_home {
            return;
        }
        self.loading_home = true;
        let api = self.api.clone();
        let inbox = self.inbox.clone();
        self.rt.spawn(async move {
            let res = api.get_home_shelves().await.map_err(|e| format!("{e:#}"));
            inbox.send(CoreMsg::HomeLoaded(res));
        });
    }

    pub fn load_archive(&mut self) {
        if self.archive_loading {
            return;
        }
        let Some(profile) = self.api.current_profile() else {
            return;
        };
        let api = self.api.clone();
        let inbox = self.inbox.clone();
        self.archive_loading = true;
        self.rt.spawn(async move {
            let result = api
                .personal_reposts(profile.id)
                .await
                .map(|(tracks, _)| tracks)
                .map_err(|_| {
    loc(
        "SoundCloud did not return the reposts archive. Check your connection and sign-in.",
        "SoundCloud не вернул архив репостов. Проверь подключение и вход.",
    )
    .to_owned()
});
            inbox.send(CoreMsg::RepostArchive(profile.id, result));
        });
    }

    pub fn load_stream(&mut self) {
        if self.loading_stream {
            return;
        }
        self.loading_stream = true;
        let api = self.api.clone();
        let inbox = self.inbox.clone();
        self.rt.spawn(async move {
            let res = api
                .get_stream_feed_page(40, None)
                .await
                .map_err(|e| e.to_string());
            inbox.send(CoreMsg::StreamLoaded(false, res));
        });
    }

    pub fn load_more_stream(&mut self) {
        if self.loading_stream {
            return;
        }
        let Some(next) = self.stream_next_href.clone() else {
            return;
        };
        self.loading_stream = true;
        let api = self.api.clone();
        let inbox = self.inbox.clone();
        self.rt.spawn(async move {
            let res = api
                .get_stream_feed_page(40, Some(&next))
                .await
                .map_err(|e| e.to_string());
            inbox.send(CoreMsg::StreamLoaded(true, res));
        });
    }

    pub fn load_likes(&mut self) {
        let Some(prof) = self.api.current_profile() else {
            return;
        };
        if self.loading_likes || prof.id == 0 {
            return;
        }
        if let Some(prev) = self.likes_sync_task.take() {
            prev.abort();
        }
        self.loading_likes = true;
        let api = self.api.clone();
        let inbox = self.inbox.clone();
        let gen_id = api.session_generation();
        let task = self.rt.spawn(async move {
            const MAX_PAGES: usize = 80; // up to ~8,000 likes safely without runaway loops
            let mut next_href: Option<String> = None;
            let mut seen_hrefs: HashSet<String> = HashSet::new();

            for page_idx in 0..MAX_PAGES {
                if api.session_generation() != gen_id {
                    break;
                }
                let is_append = page_idx > 0;
                let mut page_res: Result<Paged<Track>, String> = Err("timeout".into());
                for attempt in 0..3u32 {
                    if api.session_generation() != gen_id {
                        return;
                    }
                    let req = tokio::time::timeout(
                        Duration::from_secs(15),
                        api.get_user_likes_page(prof.id, 100, next_href.as_deref()),
                    )
                    .await;
                    match req {
                        Ok(Ok(paged)) => {
                            page_res = Ok(paged);
                            break;
                        }
                        Ok(Err(e)) => {
                            let msg = e.to_string();
                            page_res = Err(msg.clone());
                            // Gentle backoff on transient network / 429 rate-limit errors
                            let backoff_ms = 1000u64 << attempt;
                            if attempt < 2 && !msg.contains("401") && !msg.contains("Аккаунт изменился") {
                                tokio::time::sleep(Duration::from_millis(backoff_ms)).await;
                                continue;
                            }
                            break;
                        }
                        Err(_) => {
                            page_res = Err(loc("Likes loading timed out", "Таймаут загрузки лайков").into());
                            if attempt < 2 {
                                tokio::time::sleep(Duration::from_millis(1200u64 << attempt)).await;
                                continue;
                            }
                            break;
                        }
                    }
                }

                match page_res {
                    Ok(paged) => {
                        let next = paged.next_href.clone();
                        inbox.send(CoreMsg::LikesLoaded(is_append, Ok(paged)));
                        let Some(nh) = next else {
                            break;
                        };
                        if !seen_hrefs.insert(nh.clone()) {
                            break;
                        }
                        next_href = Some(nh);
                        // Gentle inter-page pacing keeps CPU/network calm and avoids SoundCloud 429s
                        tokio::time::sleep(Duration::from_millis(260)).await;
                    }
                    Err(e) => {
                        // On page 0 report error; on later pages stop quietly and keep already-loaded likes!
                        if !is_append {
                            inbox.send(CoreMsg::LikesLoaded(false, Err(e)));
                        }
                        break;
                    }
                }
            }
        });
        self.likes_sync_task = Some(task.abort_handle());
    }

    pub fn load_more_likes(&mut self) {
        let Some(prof) = self.api.current_profile() else {
            return;
        };
        if self.loading_likes || prof.id == 0 {
            return;
        }
        let Some(next) = self.likes_next_href.clone() else {
            return;
        };
        self.loading_likes = true;
        let api = self.api.clone();
        let inbox = self.inbox.clone();
        self.rt.spawn(async move {
            let res = api
                .get_user_likes_page(prof.id, 60, Some(&next))
                .await
                .map_err(|e| e.to_string());
            inbox.send(CoreMsg::LikesLoaded(true, res));
        });
    }

    pub fn load_playlists(&mut self) {
        if self.loading_playlists {
            return;
        }
        self.loading_playlists = true;
        let api = self.api.clone();
        let inbox = self.inbox.clone();
        self.rt.spawn(async move {
            let res = api.get_my_playlists(50).await.map_err(|e| e.to_string());
            inbox.send(CoreMsg::PlaylistsLoaded(res));
        });
    }

    pub fn load_history(&mut self) {
        if self.loading_history {
            return;
        }
        self.loading_history = true;
        let api = self.api.clone();
        let inbox = self.inbox.clone();
        self.rt.spawn(async move {
            let res = api.get_play_history(50).await.map_err(|e| e.to_string());
            inbox.send(CoreMsg::HistoryLoaded(res));
        });
    }

    pub fn load_social(&mut self) {
        let Some(prof) = self.api.current_profile() else {
            return;
        };
        if self.loading_social {
            return;
        }
        self.loading_social = true;
        let api = self.api.clone();
        let inbox = self.inbox.clone();
        self.rt.spawn(async move {
            let res = api
                .get_social_overview(prof.id)
                .await
                .map_err(|e| e.to_string());
            inbox.send(CoreMsg::SocialLoaded(res));
        });
    }

    pub fn load_friend_activity(&mut self, friend: UserProfile) {
        let uid = friend.id;
        self.selected_friend = Some(friend);
        self.loading_friend_activity = true;
        let api = self.api.clone();
        let inbox = self.inbox.clone();
        self.rt.spawn(async move {
            let res = api
                .get_friend_activity_feed(uid)
                .await
                .map_err(|e| e.to_string());
            inbox.send(CoreMsg::FriendActivityLoaded(uid, res));
        });
    }

    pub fn current_user_id(&self) -> Option<u64> {
        match &self.auth {
            AuthPhase::Authenticated(prof) => Some(prof.id),
            _ => None,
        }
    }

    /// Returns a known SoundCloud profile `permalink_url` for `user_id` without issuing network I/O.
    pub fn user_permalink_url(&self, user_id: u64) -> Option<String> {
        if user_id == 0 {
            return None;
        }
        if let AuthPhase::Authenticated(ref prof) = self.auth
            && prof.id == user_id
            && let Some(ref url) = prof.permalink_url
            && !url.trim().is_empty()
        {
            return Some(url.clone());
        }
        self.social
            .mutual_friends
            .iter()
            .chain(self.social.followings.iter())
            .chain(self.social.followers.iter())
            .find(|u| u.id == user_id)
            .and_then(|u| u.permalink_url.as_deref())
            .filter(|s| !s.trim().is_empty())
            .map(str::to_string)
    }

    fn collect_friend_ids(&self) -> Vec<u64> {
        let mut set: HashSet<u64> = self.followed_ids.iter().copied().collect();
        for u in &self.social.mutual_friends {
            set.insert(u.id);
        }
        for u in &self.social.followings {
            set.insert(u.id);
        }
        for u in &self.social.followers {
            set.insert(u.id);
        }
        if let Some(me) = self.current_user_id() {
            set.remove(&me);
        }
        set.into_iter().collect()
    }

    pub fn sync_jam_identity(&mut self) {
        let AuthPhase::Authenticated(ref prof) = self.auth else {
            return;
        };
        let friend_ids = self.collect_friend_ids();
        self.jam_identified_user_id = Some(prof.id);
        self.jam_client.identify(
            prof.id,
            prof.display_name().to_string(),
            prof.avatar_hq(),
            friend_ids,
            self.prefs.share_listening_with_friends,
        );
    }

    pub fn jam_update_friends(&self) {
        if self.jam_identified_user_id.is_some() {
            self.jam_client.update_friends(self.collect_friend_ids());
        }
    }

    pub fn jam_apply_server_url(&mut self) {
        let trimmed = self.jam_server_url_draft.trim();
        let next = if trimmed.is_empty() {
            self.prefs.jam_server_url_custom = false;
            let def = rc_core::default_jam_ws_url();
            self.jam_server_url_draft = def.clone();
            def
        } else {
            self.prefs.jam_server_url_custom = true;
            trimmed.to_string()
        };
        self.prefs.jam_server_url = next.clone();
        self.save_prefs();
        self.jam_client.set_server_url(next);
        self.sync_jam_identity();
        self.check_for_server_updates(false);
        self.push_toast(loc(
            "Nimbus Server URL updated",
            "Адрес Nimbus Server обновлён",
        ));
    }

    pub fn jam_set_share_listening(&mut self, share: bool) {
        self.prefs.share_listening_with_friends = share;
        self.save_prefs();
        self.jam_client.set_share_presence(share);
        if !share {
            self.jam_client.clear_presence();
        }
        self.push_privacy_to_cloud(Some(share), None);
    }

    pub fn set_show_in_leaderboard(&mut self, show: bool) {
        self.prefs.show_in_leaderboard = show;
        self.save_prefs();
        self.push_privacy_to_cloud(None, Some(show));
        let period = self.leaderboard_period;
        self.refresh_leaderboard(period);
    }

    fn cloud_api_base_url(&self) -> Option<String> {
        api_base_url_from_ws_url(&self.prefs.jam_server_url)
    }

    fn push_privacy_to_cloud(
        &self,
        share_presence: Option<bool>,
        show_in_leaderboard: Option<bool>,
    ) {
        let Some(base_url) = self.cloud_api_base_url() else {
            return;
        };
        let (Some(uid), Some(token)) = (self.current_user_id(), self.api.oauth_token_cloned())
        else {
            return;
        };
        let client = self.cloud_sync.clone();
        let inbox = self.global_inbox.clone();
        self.rt.spawn(async move {
            let res = client
                .update_privacy(&base_url, &token, uid, share_presence, show_in_leaderboard)
                .await
                .map_err(|e| e.to_string());
            inbox.send(CoreMsg::PrivacySyncDone(res));
        });
    }

    /// Uploads unsynced local `play_history` rows to the Nimbus Server DB (offline-first).
    pub fn trigger_cloud_play_sync(&mut self) {
        if self.cloud_sync_in_flight {
            return;
        }
        let AuthPhase::Authenticated(ref prof) = self.auth else {
            return;
        };
        let Some(base_url) = self.cloud_api_base_url() else {
            self.next_cloud_sync_at = Some(Instant::now() + Duration::from_secs(60));
            return;
        };
        let Some(token) = self.api.oauth_token_cloned() else {
            self.next_cloud_sync_at = Some(Instant::now() + Duration::from_secs(60));
            return;
        };
        self.cloud_sync_in_flight = true;
        let client = self.cloud_sync.clone();
        let storage = self.api.storage();
        let uid = prof.id;
        let username = prof.display_name().to_string();
        let avatar_url = prof.avatar_hq();
        let inbox = self.global_inbox.clone();
        let cfg_client = client.clone();
        let cfg_base = base_url.clone();
        let cfg_inbox = inbox.clone();
        self.rt.spawn(async move {
            if let Ok(cfg) = cfg_client.fetch_public_config(&cfg_base).await {
                cfg_inbox.send(CoreMsg::PublicConfigLoaded(cfg));
            }
        });
        self.rt.spawn(async move {
            let res = client
                .flush_unsynced_plays(
                    &base_url,
                    &token,
                    uid,
                    &username,
                    avatar_url.as_deref(),
                    &storage,
                )
                .await
                .map_err(|e| e.to_string());
            inbox.send(CoreMsg::CloudPlaysSynced(res));
        });
    }

    /// Fetches the top listeners leaderboard from Nimbus Server.
    pub fn refresh_leaderboard(&mut self, period: LeaderboardPeriod) {
        self.leaderboard_period = period;
        let Some(base_url) = self.cloud_api_base_url() else {
            self.leaderboard_loading = false;
            self.leaderboard_error = Some(
                loc("Server URL is not configured", "Адрес сервера не настроен").to_string(),
            );
            return;
        };
        self.leaderboard_loading = true;
        self.leaderboard_error = None;
        let client = self.cloud_sync.clone();
        let inbox = self.global_inbox.clone();
        self.rt.spawn(async move {
            let res = client
                .fetch_leaderboard(&base_url, period, 25)
                .await
                .map_err(|e| e.to_string());
            inbox.send(CoreMsg::LeaderboardLoaded(period, res));
        });
    }

    /// Best-effort upload of content blocklist to Nimbus Server.
    pub fn sync_blocklist_to_cloud(&self) {
        let Some(base_url) = self.cloud_api_base_url() else {
            return;
        };
        let Some(token) = self.api.oauth_token_cloned() else {
            return;
        };
        let client = self.cloud_sync.clone();
        let bl = self.blocklist.clone();
        self.rt.spawn(async move {
            let _ = client.push_blocklist(&base_url, &token, &bl).await;
        });
    }

    pub fn has_unseen_update(&self) -> bool {
        self.available_update.as_ref().is_some_and(|r| {
            self.update_dismissed_version.as_deref() != Some(r.version.as_str())
        })
    }

    pub fn check_for_server_updates(&mut self, manual: bool) {
        if self.update_check_in_flight {
            return;
        }
        let Some(base_url) = self.cloud_api_base_url() else {
            if manual {
                self.push_error_toast(loc(
                    "Nimbus Server URL is not configured",
                    "Адрес Nimbus Server не настроен",
                ));
            }
            return;
        };
        self.update_check_in_flight = true;
        if manual {
            self.update_check_error = None;
        }
        let client = self.cloud_sync.clone();
        let inbox = self.global_inbox.clone();
        self.rt.spawn(async move {
            let res = client
                .check_server_update(&base_url, CURRENT_VERSION)
                .await
                .map_err(|e| e.to_string());
            inbox.send(CoreMsg::UpdateCheckDone(manual, res));
        });
    }

    pub fn open_update_modal(&mut self) {
        if let Some(ref rel) = self.available_update {
            self.whats_new_modal = Some(rel.clone());
            self.whats_new_is_update_preview = true;
        }
    }

    pub fn open_current_changelog_modal(&mut self) {
        if let Some(ref rel) = self.current_release_notes {
            self.whats_new_modal = Some(rel.clone());
            self.whats_new_is_update_preview = false;
        } else if let Some(ref rel) = self.available_update {
            self.whats_new_modal = Some(rel.clone());
            self.whats_new_is_update_preview = true;
        } else {
            self.check_for_server_updates(true);
        }
    }

    pub fn dismiss_update_banner(&mut self) {
        if let Some(ref rel) = self.available_update {
            let ver = rel.version.clone();
            self.update_dismissed_version = Some(ver.clone());
            let _ = self.api.storage().set_json("update_dismissed_ver_v1", &ver);
        }
        if self.whats_new_is_update_preview {
            self.whats_new_modal = None;
        }
    }

    pub fn close_whats_new_modal(&mut self) {
        let was_preview = self.whats_new_is_update_preview;
        self.whats_new_modal = None;
        if !was_preview {
            self.mark_current_version_seen();
        }
    }

    fn mark_current_version_seen(&mut self) {
        let cur = CURRENT_VERSION.to_string();
        self.last_seen_app_version = Some(cur.clone());
        let _ = self.api.storage().set_json("last_seen_app_version_v1", &cur);
        let _ = self
            .api
            .storage()
            .set_json("pending_changelog_version_v1", &String::new());
    }

    pub fn open_release_download(&mut self, url: &str) {
        if !open_release_url(url) {
            self.push_error_toast(loc(
                "Could not open the release link",
                "Не удалось открыть ссылку на релиз",
            ));
        }
    }

    pub fn install_signed_update(&mut self) {
        if self.auto_update_in_flight {
            return;
        }
        if !rc_core::updater::updates_configured() {
            let url = self
                .available_update
                .as_ref()
                .map(|r| r.download_url.clone())
                .unwrap_or_else(|| rc_core::DEFAULT_RELEASES_URL.to_string());
            self.open_release_download(&url);
            return;
        }
        self.auto_update_in_flight = true;
        self.auto_update_progress = Some((0, 0));
        let net = self.api.net();
        let inbox = self.global_inbox.clone();
        self.rt.spawn(async move {
            let res: Result<String, String> = async {
                let manifest = rc_core::updater::check_for_update(&net)
                    .await
                    .map_err(|e| e.to_string())?
                    .ok_or_else(|| {
                        loc(
                            "Signed update manifest is not newer than this version",
                            "Подписанное обновление на GitHub ещё не новее текущей версии",
                        )
                        .to_string()
                    })?;
                let target_ver = manifest.version().to_string();
                let progress_tx = inbox.clone();
                let mut last_emit = Instant::now() - Duration::from_secs(1);
                rc_core::updater::download_and_launch_update(&net, manifest, move |done, total| {
                    let now = Instant::now();
                    if now.duration_since(last_emit) >= Duration::from_millis(120)
                        || (total > 0 && done >= total)
                    {
                        last_emit = now;
                        progress_tx.send(CoreMsg::AutoUpdateProgress(done, total));
                    }
                })
                .await
                .map_err(|e| e.to_string())?;
                Ok(target_ver)
            }
            .await;
            inbox.send(CoreMsg::AutoUpdateDone(res));
        });
    }

    pub fn jam_is_host(&self) -> bool {
        self.jam_room
            .as_ref()
            .is_some_and(|r| self.current_user_id() == Some(r.host_user_id))
    }

    pub fn jam_is_guest(&self) -> bool {
        self.jam_room.is_some() && !self.jam_is_host()
    }

    pub fn jam_can_add_to_queue(&self) -> bool {
        match self.jam_room {
            Some(ref r) => self.jam_is_host() || r.guests_can_add_to_queue,
            None => true,
        }
    }

    pub fn jam_host_name(&self) -> String {
        self.jam_room
            .as_ref()
            .and_then(|r| r.host_name().map(str::to_string))
            .unwrap_or_else(|| loc("Host", "Хост").to_string())
    }

    pub fn jam_compute_target_pos_ms(&self, room: &JamRoomState) -> u64 {
        let elapsed_ms = self
            .jam_room_received_at
            .map(|at| at.elapsed().as_millis() as u64)
            .unwrap_or(0);
        rc_core::compute_jam_sync_position_from_instant_ms(
            room,
            elapsed_ms,
            rc_core::now_unix_ms(),
            self.jam_ping_ms.unwrap_or(0),
            self.jam_server_offset_ms,
        )
    }

    fn clear_jam_local_state(&mut self) {
        self.jam_room = None;
        self.jam_room_received_at = None;
        self.jam_local_paused = false;
        self.jam_needs_clock_refinement = false;
        self.jam_pending_remote_sync = None;
        self.jam_pending_hard_seek = false;
        self.jam_pending_host_queue_sync = false;
        self.jam_last_seen_revision = 0;
        self.jam_last_playback_epoch = 0;
        self.jam_last_room_code = None;
        self.jam_room_error = None;
        self.pending_jam_track = None;
    }

    pub fn jam_create_room(
        &mut self,
        track: Option<JamTrack>,
        is_playing: bool,
        position_ms: u64,
        queue: Vec<JamTrack>,
    ) {
        if self.jam_status != JamConnectionStatus::Connected {
            self.push_error_toast(loc(
                "No connection to Jam server - reconnecting...",
                "Нет связи с сервером Jam - переподключаюсь...",
            ));
            self.jam_client.reconnect();
            return;
        }
        if self.jam_identified_user_id.is_none() {
            self.sync_jam_identity();
        }
        self.jam_local_paused = false;
        self.jam_room_error = None;
        self.jam_client
            .create_room(track, is_playing, position_ms, queue, true);
        self.push_toast_with_kind(
            ToastKind::Info,
            loc("Creating Jam room...", "Создаю комнату Jam..."),
        );
    }

    pub fn jam_join_room(&mut self, raw_code: &str) {
        let code = raw_code.trim().to_ascii_uppercase();
        if code.is_empty() {
            self.push_error_toast(loc("Enter a room code", "Введи код комнаты"));
            return;
        }
        if self.jam_identified_user_id.is_none() {
            self.sync_jam_identity();
        }
        self.jam_local_paused = false;
        self.jam_room_error = None;
        if self.jam_status != JamConnectionStatus::Connected {
            self.push_toast_with_kind(
                ToastKind::Info,
                loc(
                    "Connecting to Jam server...",
                    "Подключаюсь к серверу Jam...",
                ),
            );
            self.jam_client.join_room(code);
            return;
        }
        self.jam_client.join_room(code);
    }

    pub fn jam_leave_room(&mut self) {
        self.jam_client.leave_room();
        self.clear_jam_local_state();
        self.jam_room_closed_notice = true;
    }

    pub fn jam_end_room(&mut self) {
        self.jam_client.end_room();
        self.clear_jam_local_state();
        self.jam_room_closed_notice = true;
        self.push_toast(loc("You ended the Jam", "Вы завершили Jam"));
    }

    pub fn jam_toggle_guest_queue(&mut self) {
        if let Some(ref room) = self.jam_room
            && self.jam_is_host()
        {
            self.jam_client
                .set_permissions(!room.guests_can_add_to_queue);
        }
    }

    pub fn jam_add_track_to_queue(&mut self, track: &Track) {
        if self.jam_room.is_some() {
            self.jam_client.add_to_queue(JamTrack::from_track(track));
        }
    }

    pub fn jam_play_next_track(&mut self, track: &Track) {
        if self.jam_room.is_some() {
            self.jam_client.play_next(JamTrack::from_track(track));
        }
    }

    pub fn jam_send_presence(&self, payload: PresencePayload) {
        if self.prefs.share_listening_with_friends {
            self.jam_client.send_presence(payload);
        }
    }

    pub fn resolve_jam_track(&self, track_id: u64, permalink_url: Option<String>) {
        let api = self.api.clone();
        let inbox = self.inbox.clone();
        self.rt.spawn(async move {
            let mut found: Option<Track> = None;
            if track_id != 0
                && let Ok(Some(t)) = api.get_track_by_id(track_id).await
            {
                found = Some(t);
            }
            if found.is_none()
                && let Some(ref url) = permalink_url
                && let Ok(ResolvedEntity::Track(t)) = api.resolve_url(url).await
            {
                found = Some(t);
            }
            let res = found.ok_or_else(|| loc("Track is unavailable on SoundCloud", "Трек недоступен в SoundCloud").to_string());
            inbox.send(CoreMsg::ResolvedJamTrack(track_id, res));
        });
    }

    pub fn resolve_and_play_track(
        &mut self,
        track_id: Option<u64>,
        permalink_url: Option<String>,
        seek_secs: Option<f64>,
        should_play: bool,
    ) {
        if self.jam_is_guest() {
            self.push_toast(loc(
                "Playback is controlled by the host - leave Jam to play your own track",
                "Воспроизведением управляет хост - выйдите из Jam, чтобы включить свой трек",
            ));
            return;
        }
        let api = self.api.clone();
        let inbox = self.inbox.clone();
        self.rt.spawn(async move {
            let mut found: Option<Track> = None;
            if let Some(id) = track_id
                && id != 0
                && let Ok(Some(t)) = api.get_track_by_id(id).await
            {
                found = Some(t);
            }
            if found.is_none()
                && let Some(ref url) = permalink_url
                && let Ok(ResolvedEntity::Track(t)) = api.resolve_url(url).await
            {
                found = Some(t);
            }
            let res = found
                .map(|t| (t, seek_secs, should_play))
                .ok_or_else(|| loc("Track is unavailable on SoundCloud", "Трек недоступен в SoundCloud").to_string());
            inbox.send(CoreMsg::ResolvedPlayTrack(res));
        });
    }

    fn poll_jam(&mut self) -> bool {
        let mut any = false;
        while let Ok(evt) = self.jam_rx.try_recv() {
            any = true;
            match evt {
                JamIncoming::StatusChanged { status, error } => {
                    let prev = self.jam_status;
                    self.jam_status = status;
                    self.jam_last_error = error;
                    if status == JamConnectionStatus::Disconnected {
                        self.live_friends.clear();
                        self.jam_ping_ms = None;
                    } else if status == JamConnectionStatus::Connected
                        && prev != JamConnectionStatus::Connected
                        && self.jam_room.is_some()
                    {
                        // Immediately request fresh authoritative snapshot after reconnect.
                        self.jam_client.request_snapshot();
                        self.jam_pending_hard_seek = true;
                    }
                }
                JamIncoming::FriendsSnapshot(list) => {
                    self.live_friends.clear();
                    for p in list {
                        self.live_friends.insert(p.sc_user_id, p);
                    }
                }
                JamIncoming::FriendPresenceChanged(p) => {
                    self.live_friends.insert(p.sc_user_id, p);
                }
                JamIncoming::FriendPresenceRemoved(uid) => {
                    self.live_friends.remove(&uid);
                }
                JamIncoming::RoomState(room) => {
                    let same_room = self.jam_last_room_code.as_deref() == Some(room.code.as_str());
                    // Ignore stale out-of-order snapshots for the same room.
                    if same_room
                        && room.revision > 0
                        && self.jam_last_seen_revision > 0
                        && room.revision < self.jam_last_seen_revision
                    {
                        continue;
                    }
                    let prev_tid = self
                        .jam_room
                        .as_ref()
                        .and_then(|r| r.current_track.as_ref().map(|t| t.id));
                    let next_tid = room.current_track.as_ref().map(|t| t.id);
                    let prev_playing = self.jam_room.as_ref().map(|r| r.is_playing);
                    let prev_queue = self.jam_room.as_ref().map(|r| &r.queue);
                    let queue_changed = prev_queue != Some(&room.queue);

                    let major_playback_change = !same_room
                        || room.playback_epoch != self.jam_last_playback_epoch
                        || prev_tid != next_tid
                        || prev_playing != Some(room.is_playing);

                    self.jam_last_room_code = Some(room.code.clone());
                    self.jam_last_seen_revision = room.revision;
                    self.jam_last_playback_epoch = room.playback_epoch;
                    self.jam_room_received_at = Some(Instant::now());

                    let is_host = self.current_user_id() == Some(room.host_user_id);
                    if !is_host {
                        if major_playback_change {
                            self.jam_pending_hard_seek = true;
                        }
                        if !self.jam_local_paused {
                            self.jam_pending_remote_sync = Some(room.clone());
                        }
                    } else {
                        self.jam_local_paused = false;
                        if queue_changed || !same_room {
                            self.jam_pending_host_queue_sync = true;
                        }
                    }
                    self.jam_room = Some(room);
                }
                JamIncoming::RoomEvent {
                    kind,
                    username,
                    detail,
                    ..
                } => {
                    let msg = match kind {
                        JamEventKind::MemberJoined => {
                            format!("Jam: {username} {}", loc("joined the room", "зашёл в комнату"))
                        }
                        JamEventKind::MemberLeft => {
                            format!("Jam: {username} {}", loc("left the room", "вышел из комнаты"))
                        }
                        JamEventKind::TrackAdded => {
                            let tr = detail.as_deref().unwrap_or_else(|| loc("track", "трек"));
                            format!("Jam: {username} {} «{tr}»", loc("added", "добавил"))
                        }
                        JamEventKind::TrackPlayNext => {
                            let tr = detail.as_deref().unwrap_or_else(|| loc("track", "трек"));
                            format!("Jam: {username} {} «{tr}»", loc("queued next", "поставил следующим"))
                        }
                        JamEventKind::QueueUpdated => {
                            loc("Jam: queue updated", "Jam: очередь обновлена").to_string()
                        }
                        JamEventKind::HostChanged => {
                            format!("Jam: {username} {}", loc("is now the host", "теперь хост"))
                        }
                        JamEventKind::PermissionsChanged => {
                            loc("Jam: queue permissions updated", "Jam: права очереди обновлены")
                                .to_string()
                        }
                    };
                    self.push_toast(msg);
                }
                JamIncoming::RoomLeft { reason } => {
                    self.clear_jam_local_state();
                    self.jam_room_closed_notice = true;
                    if let Some(r) = reason {
                        let text = if r == "host_ended" {
                            loc("You ended the Jam", "Вы завершили Jam").to_string()
                        } else {
                            format!("Jam: {r}")
                        };
                        self.push_toast(text);
                    }
                }
                JamIncoming::RoomClosed { reason, .. } => {
                    self.clear_jam_local_state();
                    self.jam_room_closed_notice = true;
                    let text = match reason.as_str() {
                        "host_ended" => loc("Host ended the Jam", "Хост завершил Jam").to_string(),
                        "host_disconnected" => {
                            loc("Host disconnected - Jam ended", "Хост отключился - Jam завершён")
                                .to_string()
                        }
                        other => format!("{}: {other}", loc("Jam ended", "Jam завершён")),
                    };
                    self.push_toast(text);
                }
                JamIncoming::PingUpdated {
                    ping_ms,
                    server_offset_ms,
                } => {
                    let prev_offset = self.jam_server_offset_ms;
                    let had_ping = self.jam_ping_ms.is_some();
                    self.jam_ping_ms = Some(ping_ms);
                    self.jam_server_offset_ms = server_offset_ms;
                    if self.jam_is_guest()
                        && !self.jam_local_paused
                        && (!had_ping || server_offset_ms.abs_diff(prev_offset) > 150)
                    {
                        self.jam_needs_clock_refinement = true;
                    }
                }
                JamIncoming::ServerError(msg) => {
                    // Race during WS reconnect / room close: client already clears local room state.
                    if msg.to_ascii_lowercase().contains("not in a jam room") {
                        tracing::debug!("suppressed benign Jam error: {msg}");
                    } else {
                        self.jam_error_seq = self.jam_error_seq.wrapping_add(1);
                        self.jam_room_error = Some(msg.clone());
                        self.push_error_toast(format!("Jam: {msg}"));
                    }
                }
            }
        }
        any
    }

    pub fn load_reels(&mut self, append: bool) {
        if self.loading_reels {
            return;
        }
        self.loading_reels = true;
        // Sample seeds across the user's likes & recent history so fresh visits discover varied music.
        let mut seed_pool: Vec<u64> = self.likes.iter().take(40).map(|t| t.id).collect();
        if seed_pool.len() < 10 {
            for t in self.history.iter().take(20) {
                if !seed_pool.contains(&t.id) {
                    seed_pool.push(t.id);
                }
            }
        }
        let mut exclude: HashSet<u64> = self.reels_tracks.iter().map(|t| t.id).collect();
        for &id in &self.liked_ids {
            exclude.insert(id);
        }
        let api = self.api.clone();
        let inbox = self.inbox.clone();
        self.rt.spawn(async move {
            if seed_pool.is_empty() {
                seed_pool = api
                    .storage()
                    .list_play_history_recent(25)
                    .into_iter()
                    .map(|r| r.track_id)
                    .collect();
            }
            let res = api
                .get_discovery_reels(&seed_pool, &exclude, 20)
                .await
                .map_err(|e| e.to_string());
            inbox.send(CoreMsg::ReelsLoaded(append, res));
        });
    }

    /// Returns a cached `Arc<Vec<Track>>` of all unfiltered likes (O(1) clone per frame).
    /// Reuses `likes_filter_cache` when already unfiltered to avoid keeping a duplicate copy.
    pub fn likes_arc(&mut self) -> Arc<Vec<Track>> {
        if let Some((rev, ref cached_q, cached_sort, ref arc)) = self.likes_filter_cache
            && rev == self.likes_revision
            && cached_q.is_empty()
            && cached_sort == TrackSortMode::Newest
        {
            return Arc::clone(arc);
        }
        let arc = Arc::new(self.likes.clone());
        if self.likes_filter_query.trim().is_empty() && self.likes_sort == TrackSortMode::Newest {
            self.likes_filter_cache = Some((
                self.likes_revision,
                String::new(),
                TrackSortMode::Newest,
                Arc::clone(&arc),
            ));
        }
        arc
    }

    pub fn filtered_likes_arc(&mut self) -> Arc<Vec<Track>> {
        let q_norm = self.likes_filter_query.trim().to_lowercase();
        if let Some((rev, ref cached_q, cached_sort, ref arc)) = self.likes_filter_cache
            && rev == self.likes_revision
            && *cached_q == q_norm
            && cached_sort == self.likes_sort
        {
            return Arc::clone(arc);
        }
        let mut out: Vec<Track> = if q_norm.is_empty() {
            self.likes.clone()
        } else {
            self.likes
                .iter()
                .filter(|t| {
                    t.title.to_lowercase().contains(&q_norm)
                        || t.user.display_name().to_lowercase().contains(&q_norm)
                })
                .cloned()
                .collect()
        };
        match self.likes_sort {
            TrackSortMode::Newest => {}
            TrackSortMode::Oldest => out.reverse(),
            TrackSortMode::Title => out.sort_by_key(|t| t.title.to_lowercase()),
            TrackSortMode::Artist => {
                out.sort_by_key(|t| t.user.display_name().to_lowercase())
            }
            TrackSortMode::Duration => out.sort_by_key(|t| std::cmp::Reverse(t.duration_ms())),
        }
        let arc = Arc::new(out);
        self.likes_filter_cache = Some((self.likes_revision, q_norm, self.likes_sort, Arc::clone(&arc)));
        arc
    }

    pub fn history_arc(&self) -> Arc<Vec<Track>> {
        Arc::clone(&self.history_arc)
    }

    pub fn offline_queue_arc(&self) -> Arc<Vec<Track>> {
        Arc::clone(&self.offline_queue_arc)
    }

    pub fn local_tracks_arc(&self) -> Arc<Vec<Track>> {
        Arc::clone(&self.local_tracks_arc)
    }

    pub fn submit_search(&mut self) {
        let q = self.search_query.trim().to_string();
        if q.is_empty() {
            return;
        }
        let low = q.to_ascii_lowercase();
        if rc_core::ipc::is_soundcloud_url(&q)
            || low.starts_with("soundcloud.com/")
            || low.starts_with("www.soundcloud.com/")
            || low.starts_with("m.soundcloud.com/")
            || low.starts_with("on.soundcloud.com/")
        {
            self.loading_search = true;
            let api = self.api.clone();
            let inbox = self.inbox.clone();
            self.rt.spawn(async move {
                let res = api.resolve_url(&q).await.map_err(|e| e.to_string());
                inbox.send(CoreMsg::ResolvedUrlLoaded(res));
            });
            return;
        }
        self.loading_search = true;
        self.page = NavPage::Search;
        let st = self.api.storage();
        let q_hist = q.clone();
        self.rt.spawn_blocking(move || {
            let _ = st.push_search_history(&q_hist);
        });
        if !self.recent_searches.contains(&q) {
            self.recent_searches.insert(0, q.clone());
            self.recent_searches.truncate(8);
        }
        let api = self.api.clone();
        let inbox = self.inbox.clone();
        self.rt.spawn(async move {
            let res = api.search(&q, 30).await.map_err(|e| e.to_string());
            inbox.send(CoreMsg::SearchLoaded(q, res));
        });
    }

    pub fn trigger_live_search(&mut self) {
        let q = self.search_query.trim().to_string();
        if q.chars().count() < 2 {
            self.live_search_loading = false;
            return;
        }
        self.live_search_seq = self.live_search_seq.wrapping_add(1);
        let seq = self.live_search_seq;
        self.live_search_loading = true;
        let api = self.api.clone();
        let inbox = self.inbox.clone();
        self.rt.spawn(async move {
            let res = api.search(&q, 10).await.map_err(|e| e.to_string());
            inbox.send(CoreMsg::LiveSearchLoaded(seq, q, res));
        });
    }

    fn set_social_ui(&mut self, kind: SocialKind, id: u64, active: bool) {
        let set = match kind {
            SocialKind::Like => &mut self.liked_ids,
            SocialKind::Follow => &mut self.followed_ids,
            SocialKind::Repost => &mut self.reposted_ids,
        };
        if active {
            set.insert(id);
        } else {
            set.remove(&id);
        }
    }

    pub fn is_like_pending(&self, track_id: u64) -> bool {
        self.social_pending.contains(&(SocialKind::Like, track_id))
    }

    pub fn retry_last_failed_like(&mut self) {
        self.last_failed_like_at = None;
        if let Some((tr, _)) = self.last_failed_like.take() {
            self.toggle_like(&tr);
        }
    }

    pub fn toggle_like(&mut self, track: &Track) {
        if track.is_local() {
            return;
        }
        let Some(prof) = self.api.current_profile() else {
            return;
        };
        let kind = SocialKind::Like;
        if !self.social_pending.insert((kind, track.id)) {
            return;
        }
        let now_liked = !self.liked_ids.contains(&track.id);
        self.set_social_ui(kind, track.id, now_liked);
        let removed = if now_liked {
            if !self.likes.iter().any(|t| t.id == track.id) {
                self.likes.insert(0, track.clone());
            }
            self.likes_revision = self.likes_revision.wrapping_add(1);
            None
        } else {
            let r = self
                .likes
                .iter()
                .position(|t| t.id == track.id)
                .map(|p| (p, self.likes.remove(p)));
            self.likes_revision = self.likes_revision.wrapping_add(1);
            r
        };
        let api = self.api.clone();
        let tid = track.id;
        let inbox = self.inbox.clone();
        self.notify_island();
        self.rt.spawn(async move {
            let result = api
                .set_track_like(prof.id, tid, now_liked)
                .await
                .map_err(|e| classify_mutation_error(&e));
            inbox.send(CoreMsg::SocialUpdated(
                prof.id, kind, tid, now_liked, removed, result,
            ));
        });
    }

    pub fn toggle_follow(&mut self, user_id: u64, username: &str) {
        let Some(account) = self.api.current_profile() else {
            return;
        };
        if user_id == 0 {
            return;
        }
        let kind = SocialKind::Follow;
        if !self.social_pending.insert((kind, user_id)) {
            return;
        }
        let now_follow = !self.followed_ids.contains(&user_id);
        self.set_social_ui(kind, user_id, now_follow);
        let msg = if now_follow {
            format!("{}: {}", loc("Subscribed to", "Подписка на"), username)
        } else {
            format!("{}: {}", loc("Unsubscribed from", "Отписка от"), username)
        };
        let api = self.api.clone();
        let inbox = self.inbox.clone();
        self.rt.spawn(async move {
            let result = api
                .set_follow_user(account.id, user_id, now_follow)
                .await
                .map_err(|e| classify_mutation_error(&e));
            if result.is_ok() {
                inbox.send(CoreMsg::Toast(msg));
            }
            inbox.send(CoreMsg::SocialUpdated(
                account.id, kind, user_id, now_follow, None, result,
            ));
        });
    }

    pub fn toggle_repost(&mut self, track: &Track) {
        let Some(account) = self.api.current_profile() else {
            return;
        };
        if track.id == 0 || track.is_local() {
            return;
        }
        let kind = SocialKind::Repost;
        if !self.social_pending.insert((kind, track.id)) {
            return;
        }
        let now_rep = !self.reposted_ids.contains(&track.id);
        self.set_social_ui(kind, track.id, now_rep);
        let message = if now_rep {
            loc("Reposted to your profile", "Репост опубликован")
        } else {
            loc("Repost removed", "Репост снят")
        };
        let api = self.api.clone();
        let tid = track.id;
        let inbox = self.inbox.clone();
        self.rt.spawn(async move {
            let result = api
                .set_track_repost(account.id, tid, now_rep)
                .await
                .map_err(|e| classify_mutation_error(&e));
            if result.is_ok() {
                inbox.send(CoreMsg::Toast(message.to_string()));
            }
            inbox.send(CoreMsg::SocialUpdated(
                account.id, kind, tid, now_rep, None, result,
            ));
        });
    }

    /// Inserts up to 5 similar tracks right after the current track without wiping the queue.
    pub fn queue_similar_vibe(&mut self, track: Track, audio: Arc<AudioEngine>) {
        if self.jam_room.is_some() && !self.jam_can_add_to_queue() {
            self.push_toast(loc(
                "Host disabled guest queue additions",
                "Хост отключил добавление в очередь",
            ));
            return;
        }
        let jam_client_opt = self.jam_room.is_some().then(|| self.jam_client.clone());
        self.push_toast(loc("Finding similar vibe…", "Ищем похожий вайб…"));
        let api = self.api.clone();
        let inbox = self.inbox.clone();
        let tid = track.id;
        let session = api.session_generation();
        self.rt.spawn(async move {
            match api.get_smart_similar_tracks(&track, 5).await {
                Ok(rel) if !rel.is_empty() => {
                    if api.session_generation() == session
                        && (jam_client_opt.is_some()
                            || (!audio.is_jam_guest_locked()
                                && audio.current_track().is_some_and(|t| t.id == tid)))
                    {
                        let picked: Vec<Track> = rel
                            .into_iter()
                            .filter(|t| t.id != tid)
                            .take(5)
                            .collect();
                        let count = picked.len();
                        if let Some(ref jc) = jam_client_opt {
                            for t in picked.into_iter().rev() {
                                jc.play_next(JamTrack::from_track(&t));
                            }
                        } else {
                            for t in picked.into_iter().rev() {
                                audio.enqueue_next(t);
                            }
                        }
                        if count > 0 {
                            inbox.send(CoreMsg::Toast(format!(
                                "{count} {}",
                                loc("similar tracks queued next", "похожих трека добавлены далее")
                            )));
                        }
                    }
                }
                Ok(_) => {
                    inbox.send(CoreMsg::Toast(
                        loc("No similar tracks found", "Похожие треки не найдены").to_string(),
                    ));
                }
                Err(e) => {
                    inbox.send(CoreMsg::Toast(format!("{}: {e}", loc("Error", "Ошибка"))));
                }
            }
        });
    }

    fn find_cached_track(&self, track_id: u64) -> Option<Track> {
        if track_id == 0 {
            return None;
        }
        if let Some(ref tr) = self.add_to_playlist_track
            && tr.id == track_id
        {
            return Some(tr.clone());
        }
        if let Some(ref tr) = self.current_track_detail
            && tr.id == track_id
        {
            return Some(tr.as_ref().clone());
        }
        self.likes
            .iter()
            .chain(self.history.iter())
            .chain(self.reels_tracks.iter())
            .chain(self.search_results.tracks.iter())
            .chain(self.playlist_recs.iter())
            .find(|t| t.id == track_id)
            .cloned()
    }

    pub const SOUNDCLOUD_PLAYLIST_CHUNK_SIZE: usize = 500;

    fn spawn_playlist_create(&mut self, title: String, tracks: Vec<Track>, public: bool) {
        let clean = title.trim().to_string();
        if clean.is_empty() || self.playlist_create_pending {
            return;
        }
        let track_ids: Vec<u64> = tracks.iter().map(|t| t.id).collect();
        let pending = ChallengeAction::CreatePlaylist {
            title: clean.clone(),
            tracks,
            track_ids: track_ids.clone(),
            public,
        };
        self.playlist_create_pending = true;
        let api = self.api.clone();
        let inbox = self.inbox.clone();
        let msg = format!("{}: {clean}", loc("Playlist created", "Плейлист создан"));
        self.rt.spawn(async move {
            let res = api
                .create_playlist(&clean, &track_ids, public)
                .await
                .map_err(|e| classify_mutation_error(&e));
            inbox.send(CoreMsg::PlaylistMutated(res, msg, Some(pending)));
        });
    }

    /// Creates one or more SoundCloud playlists preserving full `Track` objects for local fallback
    /// if a security challenge is triggered. Splits lists larger than 500 tracks automatically.
    pub fn create_playlist_with_full_tracks(
        &mut self,
        title: String,
        tracks: Vec<Track>,
        public: bool,
    ) {
        let clean = title.trim().to_string();
        if clean.is_empty() || tracks.is_empty() {
            return;
        }
        if tracks.len() <= Self::SOUNDCLOUD_PLAYLIST_CHUNK_SIZE {
            self.spawn_playlist_create(clean, tracks, public);
            return;
        }
        let chunks: Vec<Vec<Track>> = tracks
            .chunks(Self::SOUNDCLOUD_PLAYLIST_CHUNK_SIZE)
            .map(|c| c.to_vec())
            .collect();
        let parts = chunks.len();
        self.push_toast_with_kind(
            ToastKind::Info,
            if crate::i18n::is_russian() {
                format!(
                    "В SoundCloud лимит 500 треков на плейлист — создаю {parts} части для «{clean}»"
                )
            } else {
                format!(
                    "SoundCloud limits playlists to 500 tracks — creating {parts} parts for \"{clean}\""
                )
            },
        );
        for (i, chunk) in chunks.into_iter().enumerate() {
            self.playlist_create_queue.push_back((
                format!("{clean} ({}/{parts})", i + 1),
                chunk,
                public,
            ));
        }
        if !self.playlist_create_pending
            && let Some((first_title, first_tracks, first_pub)) =
                self.playlist_create_queue.pop_front()
        {
            self.spawn_playlist_create(first_title, first_tracks, first_pub);
        }
    }

    pub fn create_playlist_with_tracks(&mut self, title: String, track_ids: Vec<u64>, public: bool) {
        let clean = title.trim().to_string();
        if clean.is_empty() || self.playlist_create_pending {
            return;
        }
        let tracks: Vec<Track> = track_ids
            .iter()
            .filter_map(|&id| self.find_cached_track(id))
            .collect();
        let pending = ChallengeAction::CreatePlaylist {
            title: clean.clone(),
            tracks,
            track_ids: track_ids.clone(),
            public,
        };
        self.playlist_create_pending = true;
        let api = self.api.clone();
        let inbox = self.inbox.clone();
        let msg = format!("{}: {clean}", loc("Playlist created", "Плейлист создан"));
        self.rt.spawn(async move {
            let res = api
                .create_playlist(&clean, &track_ids, public)
                .await
                .map_err(|e| classify_mutation_error(&e));
            inbox.send(CoreMsg::PlaylistMutated(res, msg, Some(pending)));
        });
    }

    pub fn add_track_to_playlist(&mut self, playlist_id: u64, track_id: u64) {
        if playlist_id == 0 || track_id == 0 {
            return;
        }
        let playlist_title = self
            .playlists
            .iter()
            .find(|p| p.id == playlist_id)
            .map(|p| p.title.clone())
            .unwrap_or_else(|| format!("#{playlist_id}"));
        let track = self.find_cached_track(track_id);
        let pending = ChallengeAction::AddTrackToPlaylist {
            playlist_id,
            playlist_title,
            track,
            track_id,
        };
        let api = self.api.clone();
        let inbox = self.inbox.clone();
        self.rt.spawn(async move {
            let res = api
                .edit_playlist_track(playlist_id, track_id, true)
                .await
                .map_err(|e| classify_mutation_error(&e));
            inbox.send(CoreMsg::PlaylistMutated(
                res,
                loc("Track added to playlist", "Трек добавлен в плейлист").into(),
                Some(pending),
            ));
        });
    }

    /// Loads or refreshes vibe/mood/taste-matched track suggestions for the currently open playlist.
    pub fn request_playlist_recommendations(&mut self, force_refresh: bool) {
        let Some(pl) = self.current_playlist.clone() else {
            return;
        };
        let is_mine = self
            .api
            .current_profile()
            .is_some_and(|u| u.id == pl.user.id);
        if pl.is_album_or_release() || !is_mine {
            return;
        }
        let pl_id = pl.id;
        if !force_refresh
            && self.playlist_recs_for_id == Some(pl_id)
            && (self.playlist_recs_loading || !self.playlist_recs.is_empty())
        {
            return;
        }
        if force_refresh && self.playlist_recs_for_id == Some(pl_id) && !self.playlist_recs.is_empty()
        {
            let ex = self.playlist_recs_excluded.entry(pl_id).or_default();
            for t in &self.playlist_recs {
                ex.insert(t.id);
            }
        }
        self.playlist_recs_for_id = Some(pl_id);
        self.playlist_recs_loading = true;
        self.playlist_recs_error = None;
        self.playlist_recs_req_id = self.playlist_recs_req_id.wrapping_add(1);
        let req_id = self.playlist_recs_req_id;
        let session_gen = self.api.session_generation();
        let pl_tracks = pl.tracks.clone();
        let excluded = self
            .playlist_recs_excluded
            .get(&pl_id)
            .cloned()
            .unwrap_or_default();
        let api = self.api.clone();
        let inbox = self.inbox.clone();
        self.rt.spawn(async move {
            let res = api
                .get_playlist_recommendations(&pl_tracks, &excluded, 10)
                .await
                .map_err(|e| e.to_string());
            if api.session_generation() == session_gen {
                inbox.send(CoreMsg::PlaylistRecsLoaded(pl_id, req_id, session_gen, res));
            }
        });
    }

    /// Hides a single recommended track from the open playlist and remembers it for future refreshes.
    pub fn dismiss_playlist_recommendation(&mut self, playlist_id: u64, track_id: u64) {
        if playlist_id == 0 || track_id == 0 {
            return;
        }
        self.playlist_recs_excluded
            .entry(playlist_id)
            .or_default()
            .insert(track_id);
        if self.playlist_recs_for_id == Some(playlist_id) {
            self.playlist_recs.retain(|t| t.id != track_id);
        }
    }

    /// Adds a recommended track directly into the playlist with duplicate-click protection.
    pub fn add_recommended_track_to_playlist(&mut self, playlist_id: u64, track: Track) {
        if playlist_id == 0 || track.id == 0 {
            return;
        }
        if !self.playlist_recs_adding.insert((playlist_id, track.id)) {
            return;
        }
        let playlist_title = self
            .current_playlist
            .as_ref()
            .filter(|p| p.id == playlist_id)
            .map(|p| p.title.clone())
            .or_else(|| {
                self.playlists
                    .iter()
                    .find(|p| p.id == playlist_id)
                    .map(|p| p.title.clone())
            })
            .unwrap_or_else(|| format!("#{playlist_id}"));
        let track_id = track.id;
        let pending = ChallengeAction::AddTrackToPlaylist {
            playlist_id,
            playlist_title,
            track: Some(track),
            track_id,
        };
        let api = self.api.clone();
        let inbox = self.inbox.clone();
        self.rt.spawn(async move {
            let res = api
                .edit_playlist_track(playlist_id, track_id, true)
                .await
                .map_err(|e| classify_mutation_error(&e));
            inbox.send(CoreMsg::PlaylistMutated(
                res,
                loc("Track added to playlist", "Трек добавлен в плейлист").into(),
                Some(pending),
            ));
        });
    }

    pub fn delete_playlist_by_id(&mut self, playlist_id: u64) {
        if playlist_id == 0 {
            return;
        }
        let playlist_title = self
            .playlists
            .iter()
            .find(|p| p.id == playlist_id)
            .map(|p| p.title.clone())
            .unwrap_or_else(|| format!("#{playlist_id}"));
        let api = self.api.clone();
        let inbox = self.inbox.clone();
        self.rt.spawn(async move {
            let res = api
                .delete_playlist(playlist_id)
                .await
                .map_err(|e| classify_mutation_error(&e));
            inbox.send(CoreMsg::PlaylistDeleted(playlist_id, playlist_title, res));
        });
    }

    pub fn add_track_to_local_playlist(&mut self, title: String, track: Track) {
        if let Some(ref err) = self.local_playlists_corrupt_error {
            self.push_toast(format!("{} ({err}).", loc("Local playlists are corrupted", "Локальные плейлисты повреждены")));
            return;
        }
        let clean = title.trim().to_string();
        if clean.is_empty() {
            return;
        }
        if let Some(pos) = self
            .local_playlists
            .iter()
            .position(|p| p.title.eq_ignore_ascii_case(&clean))
        {
            let prev = self.local_playlists[pos].clone();
            if self.local_playlists[pos].tracks.iter().any(|t| t.id == track.id) {
                self.push_toast(format!("{}: {clean}", loc("Already in local playlist", "Уже в локальном плейлисте")));
                return;
            }
            self.local_playlists[pos].tracks.push(track);
            self.local_playlists[pos].touch();
            if let Err(err) = self.api.storage().save_local_playlists(&self.local_playlists) {
                self.local_playlists[pos] = prev;
                self.push_error_toast(format!("{}: {err:#}", loc("Failed to save local playlist", "Ошибка сохранения локального плейлиста")));
                return;
            }
            self.push_toast_with_kind(
                ToastKind::Save,
                format!("{}: {clean}", loc("Saved to local playlist", "Сохранено в локальный плейлист")),
            );
        } else {
            self.create_local_playlist(clean, vec![track]);
        }
    }

    pub fn dismiss_security_challenge(&mut self) {
        let was_create = self.security_challenge.as_ref().is_some_and(|p| {
            matches!(p.action, ChallengeAction::CreatePlaylist { .. })
        });
        self.security_challenge = None;
        if was_create {
            self.playlist_create_queue.clear();
        }
    }

    pub fn start_security_challenge_window(&mut self) {
        let Some(prompt) = self.security_challenge.as_mut() else {
            return;
        };
        if prompt.busy {
            return;
        }
        if !cfg!(target_os = "windows") {
            let url = prompt.open_url.clone();
            let inbox = self.inbox.clone();
            self.rt.spawn_blocking(move || {
                let ok = rc_core::auth::open_in_default_browser(&url);
                let msg = if ok {
                    loc(
                        "Opened SoundCloud in your browser - complete verification there and retry",
                        "Открыли SoundCloud в браузере - пройди проверку там и нажми «Повторить»",
                    )
                } else {
                    loc(
                        "Could not open SoundCloud in browser",
                        "Не удалось открыть SoundCloud в браузере",
                    )
                };
                inbox.send(CoreMsg::Toast(msg.to_string()));
            });
            return;
        }
        prompt.busy = true;
        let challenge_url = prompt.challenge_url.clone();
        let api = self.api.clone();
        let inbox = self.inbox.clone();
        self.rt.spawn(async move {
            let res = api
                .solve_security_challenge(challenge_url.as_deref())
                .await
                .map_err(|e| e.to_string());
            inbox.send(CoreMsg::ChallengeSolved(res));
        });
    }

    pub fn open_security_challenge_in_browser(&mut self) {
        let Some(url) = self.security_challenge.as_ref().map(|p| p.open_url.clone()) else {
            return;
        };
        // Never invoke ShellExecuteW synchronously inside a GPUI click handler: nested Win32
        // message pumping can re-enter GPUI while AppCell is borrowed and abort across FFI.
        let inbox = self.inbox.clone();
        self.rt.spawn_blocking(move || {
            let ok = rc_core::auth::open_in_default_browser(&url);
            let msg = if ok {
                loc(
                    "Opened SoundCloud in your browser",
                    "Открыли SoundCloud в браузере",
                )
            } else {
                loc(
                    "Could not open SoundCloud in browser",
                    "Не удалось открыть SoundCloud в браузере",
                )
            };
            inbox.send(CoreMsg::Toast(msg.to_string()));
        });
    }

    pub fn save_challenge_action_locally(&mut self) {
        let Some(prompt) = self.security_challenge.take() else {
            return;
        };
        match prompt.action {
            ChallengeAction::LikeTrack { track, like: true } => {
                self.add_track_to_local_playlist(
                    loc("Favorites (local)", "Избранное (локально)").to_string(),
                    track,
                );
            }
            ChallengeAction::CreatePlaylist { title, mut tracks, .. } => {
                while let Some((_, queued_tracks, _)) = self.playlist_create_queue.pop_front() {
                    tracks.extend(queued_tracks);
                }
                self.create_local_playlist(title, tracks);
            }
            ChallengeAction::AddTrackToPlaylist {
                playlist_title,
                track: Some(tr),
                ..
            } => {
                self.add_track_to_local_playlist(playlist_title, tr);
            }
            _ => {
                self.push_toast(loc(
                    "Local fallback is not available for this action",
                    "Для этого действия локальное сохранение недоступно",
                ));
            }
        }
    }

    pub fn retry_security_challenge_action(&mut self) {
        let Some(prompt) = self.security_challenge.take() else {
            return;
        };
        match prompt.action {
            ChallengeAction::LikeTrack { track, like } => {
                if self.liked_ids.contains(&track.id) != like {
                    self.toggle_like(&track);
                } else {
                    self.push_toast(loc(
                        "Track already in desired state",
                        "Состояние лайка уже обновлено",
                    ));
                }
            }
            ChallengeAction::CreatePlaylist {
                title,
                tracks,
                track_ids,
                public,
            } => {
                if !tracks.is_empty() && tracks.len() == track_ids.len() {
                    self.spawn_playlist_create(title, tracks, public);
                } else {
                    self.create_playlist_with_tracks(title, track_ids, public);
                }
            }
            ChallengeAction::AddTrackToPlaylist {
                playlist_id,
                track_id,
                ..
            } => {
                self.add_track_to_playlist(playlist_id, track_id);
            }
            ChallengeAction::DeletePlaylist { playlist_id, .. } => {
                self.delete_playlist_by_id(playlist_id);
            }
        }
    }

    pub fn reset_corrupt_local_playlists(&mut self) {
        self.local_playlists.clear();
        match self.api.storage().save_local_playlists(&self.local_playlists) {
            Ok(()) => {
                self.local_playlists_corrupt_error = None;
                self.push_toast(loc("Local playlists reset.", "Локальные плейлисты сброшены."));
            }
            Err(e) => self.push_toast(format!("{}: {e:#}", loc("Reset error", "Ошибка сброса"))),
        }
    }

    pub fn create_local_playlist(&mut self, title: String, tracks: Vec<Track>) {
        if let Some(ref err) = self.local_playlists_corrupt_error {
            self.push_toast(format!("{} ({err}).", loc("Local playlists are corrupted", "Локальные плейлисты повреждены")));
            return;
        }
        let clean = title.trim().to_string();
        if clean.is_empty() {
            return;
        }
        let next_id = self
            .local_playlists
            .iter()
            .map(|p| p.id)
            .max()
            .unwrap_or(0)
            .saturating_add(1);
        let lp = LocalPlaylist::new(next_id, clean.clone(), tracks);
        self.local_playlists.insert(0, lp);
        if let Err(err) = self.api.storage().save_local_playlists(&self.local_playlists) {
            self.local_playlists.retain(|p| p.id != next_id);
            self.push_toast(format!("{}: {err:#}", loc("Failed to save local playlist", "Ошибка сохранения локального плейлиста")));
            return;
        }
        self.add_to_playlist_track = None;
        self.new_playlist_title.clear();
        self.push_toast(format!("{}: {clean}", loc("Local playlist created", "Создан локальный плейлист")));
    }

    pub fn delete_local_playlist(&mut self, playlist_id: u64) {
        if self.local_playlists_corrupt_error.is_some() {
            return;
        }
        let prev = self.local_playlists.clone();
        self.local_playlists.retain(|p| p.id != playlist_id);
        if let Err(err) = self.api.storage().save_local_playlists(&self.local_playlists) {
            self.local_playlists = prev;
            self.push_toast(format!("{}: {err:#}", loc("Delete error", "Ошибка удаления")));
        }
    }

    pub fn download_track_offline(&mut self, track: Track, audio: Arc<AudioEngine>) {
        if track.is_local() {
            return;
        }
        let short_title: String = track.title.chars().take(28).collect();
        self.push_toast(format!(
            "{}: {short_title}",
            loc("Downloading offline", "Скачиваем оффлайн")
        ));
        let storage = self.api.storage();
        let inbox = self.global_inbox.clone();
        audio.download_offline(track, None, move |res| match res {
            Ok(_) => {
                let entries = storage.list_offline_tracks();
                inbox.send(CoreMsg::OfflineListLoaded(entries));
                inbox.send(CoreMsg::Toast(format!(
                    "{}: {short_title}",
                    loc("Saved offline", "Сохранено оффлайн")
                )));
            }
            Err(e) => {
                inbox.send(CoreMsg::Toast(format!(
                    "{}: {e}",
                    loc("Offline download failed", "Ошибка скачивания")
                )));
            }
        });
    }

    pub fn reload_offline_list(&self) {
        let storage = self.api.storage();
        let inbox = self.global_inbox.clone();
        self.rt.spawn_blocking(move || {
            let entries = storage.list_offline_tracks();
            inbox.send(CoreMsg::OfflineListLoaded(entries));
        });
    }

    pub fn remove_offline_track(&mut self, track_id: u64) {
        let Some(entry) = self.offline.iter().find(|e| e.track.id == track_id).cloned() else {
            return;
        };
        let path = PathBuf::from(&entry.file_path);
        let freed_bytes = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(entry.file_size_bytes);
        if path.exists()
            && let Err(err) = std::fs::remove_file(&path)
        {
            self.push_toast(format!("{}: {err}", loc("Failed to delete file", "Не удалось удалить файл")));
            return;
        }
        if let Err(err) = self.api.storage().remove_offline_track(track_id) {
            self.push_toast(format!("{}: {err}", loc("SQLite error", "Ошибка SQLite")));
            return;
        }
        self.offline.retain(|e| e.track.id != track_id);
        self.offline_queue_arc = Arc::new(self.offline.iter().map(|e| e.track.clone()).collect());
        self.push_toast(if crate::i18n::is_russian() {
            format!(
                "Удалено из оффлайна (освобождено {:.1} MB)",
                freed_bytes as f64 / (1024.0 * 1024.0)
            )
        } else {
            format!(
                "Removed from offline (freed {:.1} MB)",
                freed_bytes as f64 / (1024.0 * 1024.0)
            )
        });
    }

    pub fn rescan_local_tracks(&mut self) {
        self.local_scan = self.local_scan.wrapping_add(1);
        let id = self.local_scan;
        let folders = self.prefs.local_music_folders.clone();
        let storage = self.api.storage();
        let inbox = self.global_inbox.clone();
        self.rt.spawn_blocking(move || {
            let tracks = storage.scan_local_music_folders(&folders);
            inbox.send(CoreMsg::LocalTracksLoaded(id, tracks, false));
        });
    }

    pub fn start_track_radio(&mut self, track: Track, audio: Arc<AudioEngine>) {
        if self.jam_is_guest() {
            self.push_toast(loc(
                "Playback is controlled by the host - leave Jam to start radio",
                "Воспроизведением управляет хост - выйдите из Jam, чтобы включить радио",
            ));
            return;
        }
        let jam_host_client = self.jam_is_host().then(|| self.jam_client.clone());
        audio.play_single(track.clone());
        let radio_gen = audio.radio_generation();
        if let Some(ref jc) = jam_host_client {
            jc.play_track(JamTrack::from_track(&track), 0, true);
            jc.set_queue(Vec::new());
        }
        self.push_toast(format!("{}: {}", loc("Starting radio", "Запускаем радио"), track.title));
        let api = self.api.clone();
        let inbox = self.inbox.clone();
        let tid = track.id;
        let session = api.session_generation();
        self.rt.spawn(async move {
            match api.get_related_tracks(tid, 15).await {
                Ok(rel) if !rel.is_empty() => {
                    if api.session_generation() == session
                        && !audio.is_jam_guest_locked()
                        && audio.current_track().is_some_and(|t| t.id == tid)
                    {
                        let filtered: Vec<Track> =
                            rel.into_iter().filter(|t| t.id != tid).collect();
                        if !filtered.is_empty() {
                            let enqueued = audio.enqueue_radio_batch(radio_gen, filtered.clone());
                            if enqueued && let Some(ref jc) = jam_host_client {
                                let upcoming: Vec<JamTrack> = filtered
                                    .iter()
                                    .take(80)
                                    .map(JamTrack::from_track)
                                    .collect();
                                jc.set_queue(upcoming);
                            }
                        }
                    }
                }
                Ok(_) => {
                    if !audio.is_jam_guest_locked() {
                        inbox.send(CoreMsg::Toast(loc("No similar tracks found for radio", "Похожие треки для радио не найдены").into()));
                    }
                }
                Err(e) => {
                    if !audio.is_jam_guest_locked() {
                        inbox.send(CoreMsg::Toast(format!("{}: {e}", loc("Radio error", "Ошибка радио"))));
                    }
                }
            }
        });
    }

    pub fn request_waveform(&mut self, track: &Track) {
        if self.waveforms.contains_key(&track.id) {
            return;
        }
        if let Some(ref url) = track.waveform_url
            && !url.is_empty()
            && self.waveforms_pending.insert(track.id)
        {
            let api = self.api.clone();
            let tid = track.id;
            let url = url.clone();
            let inbox = self.inbox.clone();
            self.rt.spawn(async move {
                let peaks = api.fetch_waveform(tid, &url, 150).await.ok();
                inbox.send(CoreMsg::WaveformLoaded(tid, peaks));
            });
        }
    }

    pub fn request_comments(&mut self, track_id: u64) {
        if track_id == 0 || self.comments.contains_key(&track_id) || !self.comments_pending.insert(track_id) {
            return;
        }
        let api = self.api.clone();
        let inbox = self.inbox.clone();
        self.rt.spawn(async move {
            let list = api.fetch_track_comments(track_id, 50).await.ok();
            inbox.send(CoreMsg::CommentsLoaded(track_id, list));
        });
    }

    /// Ensures related tracks are auto-loaded for `track`, skipping local tracks and respecting
    /// in-flight requests and failure cooldowns.
    pub fn ensure_related_for_track(&mut self, track: &Track) {
        if track.id == 0 || track.is_local() {
            self.active_related_track_id = None;
            return;
        }
        self.spawn_related_fetch(track.id, false);
    }

    pub fn request_related_tracks(&mut self, track_id: u64) {
        self.spawn_related_fetch(track_id, false);
    }

    /// Forces a fresh reload of related tracks for `track_id`, bypassing cache and retry cooldown.
    pub fn refresh_related_tracks(&mut self, track_id: u64) {
        self.spawn_related_fetch(track_id, true);
    }

    fn spawn_related_fetch(&mut self, track_id: u64, force: bool) {
        if track_id == 0 {
            return;
        }
        self.active_related_track_id = Some(track_id);
        if !force && self.related_tracks.get(&track_id).is_some_and(|v| !v.is_empty()) {
            self.loading_related_for = None;
            return;
        }
        if !force && self.related_pending.contains(&track_id) {
            self.loading_related_for = Some(track_id);
            return;
        }
        if !force
            && self
                .related_retry_after
                .get(&track_id)
                .is_some_and(|&until| Instant::now() < until)
        {
            if self.loading_related_for != Some(track_id) {
                self.loading_related_for = None;
            }
            return;
        }
        self.related_retry_after.remove(&track_id);
        self.related_pending.insert(track_id);
        self.related_fetch_seq = self.related_fetch_seq.wrapping_add(1);
        let req_id = self.related_fetch_seq;
        self.related_req_ids.insert(track_id, req_id);
        self.loading_related_for = Some(track_id);
        let api = self.api.clone();
        let inbox = self.inbox.clone();
        let session_gen = api.session_generation();
        self.rt.spawn(async move {
            let mut api_res = api.get_related_tracks(track_id, 15).await;
            if api_res.is_err() && api.session_generation() == session_gen {
                tokio::time::sleep(Duration::from_millis(400)).await;
                if api.session_generation() == session_gen {
                    api_res = api.get_related_tracks(track_id, 15).await;
                }
            }
            let res = api_res
                .map(|list| {
                    let mut seen = HashSet::with_capacity(list.len());
                    list.into_iter()
                        .filter(|t| t.id != track_id && seen.insert(t.id))
                        .collect()
                })
                .map_err(|e| e.to_string());
            if api.session_generation() == session_gen {
                inbox.send(CoreMsg::RelatedLoaded(track_id, req_id, session_gen, res));
            }
        });
    }

    pub fn post_comment(&mut self, track_id: u64, body: String, timestamp_ms: u64) {
        let clean = body.trim().to_string();
        if clean.is_empty() || track_id == 0 {
            return;
        }
        let api = self.api.clone();
        let inbox = self.inbox.clone();
        self.rt.spawn(async move {
            let res = api
                .post_track_comment(track_id, &clean, timestamp_ms)
                .await
                .map_err(|e| e.to_string());
            inbox.send(CoreMsg::CommentPosted(track_id, res));
        });
    }

    /// Sets and persists the per-track lyrics sync offset in milliseconds (`-30_000..=30_000`).
    pub fn set_lyrics_offset_ms(&mut self, track_id: u64, offset_ms: i64) {
        if track_id == 0 {
            return;
        }
        let clamped = offset_ms.clamp(-30_000, 30_000);
        if let Err(err) = self.api.storage().set_lyrics_offset_ms(track_id, clamped) {
            tracing::warn!(track_id, offset_ms = clamped, %err, "failed to persist lyrics offset");
        }
        if self.lyrics_track_id == track_id
            && let Some(ref mut lyr) = self.current_lyrics
        {
            lyr.offset_secs = clamped as f64 / 1000.0;
            if lyr.track_id == track_id {
                rc_core::save_lyrics_offset(&self.api.storage(), lyr);
            }
            self.notify_island();
        }
        wake_ui(&self.wake_slot);
    }

    /// Adjusts the per-track lyrics sync offset by `delta_ms` relative to the current offset.
    pub fn nudge_lyrics_offset_ms(&mut self, track_id: u64, delta_ms: i64) {
        if track_id == 0 {
            return;
        }
        let current = if self.lyrics_track_id == track_id
            && let Some(ref lyr) = self.current_lyrics
        {
            (lyr.offset_secs * 1000.0).round() as i64
        } else {
            self.api.storage().get_lyrics_offset_ms(track_id)
        };
        self.set_lyrics_offset_ms(track_id, current.saturating_add(delta_ms));
    }

    /// Resets the per-track lyrics sync offset back to `0 ms`.
    pub fn reset_lyrics_offset(&mut self, track_id: u64) {
        self.set_lyrics_offset_ms(track_id, 0);
    }

    /// Snaps a lyric line timestamp (`line_time_secs`) to playback position `pos_secs`.
    pub fn align_lyrics_line_to_pos(
        &mut self,
        track_id: u64,
        line_time_secs: f64,
        pos_secs: f64,
    ) {
        if track_id == 0 || !line_time_secs.is_finite() || !pos_secs.is_finite() {
            return;
        }
        let off_ms = ((line_time_secs - pos_secs) * 1000.0).round() as i64;
        self.set_lyrics_offset_ms(track_id, off_ms);
    }

    pub fn ensure_lyrics_for_track(&mut self, track: &Track) {
        if self.lyrics_track_id == track.id {
            if self.lyrics_loading {
                return;
            }
            if let Some(ref cur) = self.current_lyrics {
                if cur.found {
                    return;
                }
                let ttl = Duration::from_secs(rc_core::NEGATIVE_CACHE_TTL_SECS as u64);
                if self.lyrics_loaded_at.is_some_and(|at| at.elapsed() < ttl) {
                    return;
                }
            }
        }
        self.lyrics_track_id = track.id;
        self.current_lyrics = None;
        self.lyrics_loaded_at = None;
        self.lyrics_loading = true;
        self.notify_island();
        self.lyrics_fetch_id = self.lyrics_fetch_id.wrapping_add(1);
        let req = self.lyrics_fetch_id;
        let tid = track.id;
        let trk = track.clone();
        let api = self.api.clone();
        let inbox = self.inbox.clone();
        self.rt.spawn(async move {
            let lyr = rc_core::fetch_track_lyrics(&api.net(), &api.storage(), &trk).await;
            inbox.send(CoreMsg::LyricsLoaded(tid, req, lyr));
        });
    }

    pub fn refresh_lyrics_for_track(&mut self, track: &Track) {
        self.lyrics_track_id = track.id;
        self.current_lyrics = None;
        self.lyrics_loaded_at = None;
        self.lyrics_loading = true;
        self.notify_island();
        self.lyrics_fetch_id = self.lyrics_fetch_id.wrapping_add(1);
        let req = self.lyrics_fetch_id;
        let tid = track.id;
        let trk = track.clone();
        let api = self.api.clone();
        let inbox = self.inbox.clone();
        self.rt.spawn(async move {
            let lyr = rc_core::fetch_track_lyrics_with_override(
                &api.net(),
                &api.storage(),
                &trk,
                None,
                true,
            )
            .await;
            inbox.send(CoreMsg::LyricsLoaded(tid, req, lyr));
        });
    }

    pub fn search_lyrics_custom(&mut self, track: &Track, query: &str) {
        let q = query.trim().to_string();
        if q.is_empty() {
            self.refresh_lyrics_for_track(track);
            return;
        }
        self.lyrics_track_id = track.id;
        self.current_lyrics = None;
        self.lyrics_loaded_at = None;
        self.lyrics_loading = true;
        self.notify_island();
        self.lyrics_fetch_id = self.lyrics_fetch_id.wrapping_add(1);
        let req = self.lyrics_fetch_id;
        let tid = track.id;
        let trk = track.clone();
        let api = self.api.clone();
        let inbox = self.inbox.clone();
        self.rt.spawn(async move {
            let lyr = rc_core::fetch_track_lyrics_with_override(
                &api.net(),
                &api.storage(),
                &trk,
                Some(&q),
                true,
            )
            .await;
            inbox.send(CoreMsg::LyricsLoaded(tid, req, lyr));
        });
    }

    /// Silently prefetches lyrics into SQLite cache for the next queued track without updating UI state.
    pub fn prefetch_lyrics_for_track(&mut self, track: &Track) {
        if track.id == 0 || track.is_local() {
            return;
        }
        if self.lyrics_prefetched.len() >= 256 {
            self.lyrics_prefetched.clear();
        }
        if !self.lyrics_prefetched.insert(track.id) {
            return;
        }
        let trk = track.clone();
        let api = self.api.clone();
        self.rt.spawn(async move {
            let _ = rc_core::fetch_track_lyrics(&api.net(), &api.storage(), &trk).await;
        });
    }

    pub fn start_external_playlist_import(&mut self) {
        let url = self.import_playlist_url.trim().to_string();
        if url.is_empty() || self.import_running || self.import_review.is_some() {
            return;
        }
        self.import_error = None;
        self.import_progress = None;
        self.import_running = true;
        let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
        self.import_cancel = Some(cancel.clone());
        let api = self.api.clone();
        let inbox = self.inbox.clone();
        let progress_inbox = self.inbox.clone();
        self.rt.spawn(async move {
            let last_sent = std::sync::Mutex::new(Instant::now() - Duration::from_secs(1));
            let res = rc_core::import_external_playlist_with_progress(
                &api,
                &url,
                10_000,
                Some(cancel),
                move |p| {
                    let should_send = if p.done == 0 || p.done >= p.total {
                        true
                    } else if let Ok(mut ts) = last_sent.lock() {
                        if ts.elapsed() >= Duration::from_millis(120) {
                            *ts = Instant::now();
                            true
                        } else {
                            false
                        }
                    } else {
                        false
                    };
                    if should_send {
                        progress_inbox.send(CoreMsg::ImportProgress(p.done, p.total, p.matched));
                    }
                },
            )
            .await
            .map_err(|e| format!("{e:#}"));
            inbox.send(CoreMsg::PlaylistImported(res));
        });
    }

    pub fn cancel_external_playlist_import(&mut self) {
        if let Some(cancel) = self.import_cancel.take() {
            cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        self.import_running = false;
        self.import_progress = None;
        self.import_error = None;
        self.push_toast(loc("Import canceled", "Импорт отменён").to_string());
    }

    pub fn lookup_import_row(&mut self, index: usize, query: String) {
        if self.import_lookup.is_some() || query.trim().is_empty() {
            return;
        }
        self.import_lookup = Some(index);
        let api = self.api.clone();
        let inbox = self.inbox.clone();
        self.rt.spawn(async move {
            let res = api.search_tracks(&query, 12).await.map_err(|e| e.to_string());
            inbox.send(CoreMsg::ImportCandidates(index, res));
        });
    }

    pub fn retry_failed_import_rows(&mut self) {
        if self.import_lookup.is_some() {
            return;
        }
        let Some(ref rep) = self.import_review else {
            return;
        };
        let mut q: Vec<(usize, String)> = rep
            .rows
            .iter()
            .enumerate()
            .filter(|(_, r)| r.lookup_failed && !r.query.trim().is_empty())
            .map(|(i, r)| (i, r.query.clone()))
            .collect();
        if q.is_empty() {
            return;
        }
        q.reverse();
        self.import_retry_queue = q;
        if let Some((i, query)) = self.import_retry_queue.pop() {
            self.lookup_import_row(i, query);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_hub() -> (tokio::runtime::Runtime, CoreHub, PathBuf) {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        static NEXT_ID: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(1);
        let seq = NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let tick = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "nimbus-corehub-test-{}-{tick}-{seq}",
            std::process::id()
        ));
        std::fs::create_dir(&root).unwrap();
        let paths = rc_core::AppPaths {
            db_path: root.join("nimbus.db"),
            is_portable: true,
            artwork_cache: root.join("art"),
            waveform_cache: root.join("wave"),
            audio_cache: root.join("audio"),
            downloads_dir: root.join("downloads"),
            themes_dir: root.join("themes"),
            root: root.clone(),
        };
        let storage = rc_core::Storage::open_at(paths).unwrap();
        let net = rc_net::NetClient::new(rc_net::NetConfig {
            mode: rc_net::NetMode::Direct,
            use_doh: false,
            use_cf_edge_pool: false,
            ..Default::default()
        });
        let api = SoundCloudApi::new(net, storage);
        let hub = CoreHub::new(rt.handle().clone(), api, crate::new_wake_slot());
        (rt, hub, root)
    }

    #[test]
    fn corehub_logout_mid_save_does_not_freeze_and_poll_respects_budget() {
        let (_rt, mut hub, root) = mk_hub();

        // 1. Logout mid-net_config save MUST NOT leave net_config_saving stuck true
        let mut cfg = hub.api.net().config();
        cfg.data_saver_mode = true;
        assert!(hub.save_net_config(cfg, None, false));
        assert!(hub.net_config_saving);
        hub.logout();
        let deadline = Instant::now() + Duration::from_secs(3);
        while hub.net_config_saving && Instant::now() < deadline {
            hub.poll();
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(!hub.net_config_saving);

        // 2. Bounded poll processes at most 64 messages per call and signals has_more=true
        for i in 0..100 {
            hub.inbox.send(CoreMsg::Toast(format!("msg {i}")));
        }
        let has_more = hub.poll();
        assert!(has_more, "poll() must bound per-frame work and report remaining messages");
        assert!(hub.pending_inbox_depth() > 0);
        while hub.poll() {}
        assert_eq!(hub.pending_inbox_depth(), 0);

        // 3. Back / Forward navigation preserves page history
        hub.navigate_to(NavPage::Library);
        hub.navigate_to(NavPage::Settings);
        assert!(hub.can_go_back());
        hub.go_back();
        assert_eq!(hub.page, NavPage::Library);
        hub.go_forward();
        assert_eq!(hub.page, NavPage::Settings);

        drop(hub);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn corehub_corrupt_local_playlists_blocks_silent_overwrite() {
        let (_rt, mut hub, root) = mk_hub();
        hub.local_playlists_corrupt_error = Some("corrupt json".into());
        hub.create_local_playlist("New List".into(), vec![]);
        assert!(
            hub.local_playlists.is_empty(),
            "must refuse silent overwrite while corrupt storage error is active"
        );
        hub.reset_corrupt_local_playlists();
        assert!(hub.local_playlists_corrupt_error.is_none());
        hub.create_local_playlist("Recovered List".into(), vec![]);
        assert_eq!(hub.local_playlists.len(), 1);

        drop(hub);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn stress_10000_tracks_cached_filter_and_nonblocking_writes() {
        let (_rt, mut hub, root) = mk_hub();

        // Populate 10,000 tracks
        let mut big = Vec::with_capacity(10_000);
        for i in 1..=10_000u64 {
            big.push(Track {
                id: i,
                title: format!("Synthwave Track #{i:05}"),
                duration: 180_000 + (i % 90) * 1000,
                ..Default::default()
            });
        }
        hub.likes = big;
        hub.likes_revision = hub.likes_revision.wrapping_add(1);
        hub.likes_filter_query = "99".into();

        // Cold filter over 10,000 tracks
        let t0 = Instant::now();
        let cold = hub.filtered_likes_arc();
        let cold_us = t0.elapsed().as_micros();
        assert!(!cold.is_empty());

        // Warm cached hit (must be O(1) pointer clone)
        let t1 = Instant::now();
        let warm = hub.filtered_likes_arc();
        let warm_us = t1.elapsed().as_micros();
        assert!(Arc::ptr_eq(&cold, &warm), "warm hit must reuse Arc without O(N) clone");
        assert!(warm_us < 2_000, "cached 10k filter hit took {warm_us}us");

        // Non-blocking prefs & net saves + bounded 500-msg inbox poll
        let t_save = Instant::now();
        hub.save_prefs();
        let save_ms = t_save.elapsed().as_secs_f64() * 1000.0;
        assert!(save_ms < 20.0, "save_prefs must not block UI thread (took {save_ms:.2}ms)");

        for i in 0..500 {
            hub.inbox.send(CoreMsg::Toast(format!("burst {i}")));
        }
        let mut chunks = 0usize;
        let mut max_poll_ms = 0.0f64;
        loop {
            let tp = Instant::now();
            let more = hub.poll();
            let p_ms = tp.elapsed().as_secs_f64() * 1000.0;
            max_poll_ms = max_poll_ms.max(p_ms);
            chunks += 1;
            if !more {
                break;
            }
        }
        assert!(chunks >= 8, "500 messages must be chunked across >=8 frames (got {chunks})");
        assert_eq!(hub.pending_inbox_depth(), 0);
        println!(
            "[BENCH_10K] cold_filter_10k={cold_us}us warm_arc_hit={warm_us}us matched={} save_prefs={save_ms:.3}ms poll_500_chunks={chunks} max_poll={max_poll_ms:.3}ms",
            cold.len()
        );

        drop(hub);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn navigate_back_or_home_handles_history_and_root() {
        let (_rt, mut hub, root) = mk_hub();

        assert_eq!(hub.page, NavPage::Home);
        assert!(!hub.navigate_back_or_home());

        hub.navigate_to(NavPage::Library);
        hub.navigate_to(NavPage::Settings);
        assert!(hub.navigate_back_or_home());
        assert_eq!(hub.page, NavPage::Library);

        // Simulate being on a non-Home page with empty back stack and stale forward stack.
        hub.nav_back.clear();
        assert!(!hub.nav_forward.is_empty());
        assert!(hub.navigate_back_or_home());
        assert_eq!(hub.page, NavPage::Home);
        assert!(hub.nav_back.is_empty());
        assert!(hub.nav_forward.is_empty());
        assert!(!hub.navigate_back_or_home());

        drop(hub);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn lyrics_offset_api_clamps_persists_updates_current_and_wakes_ui() {
        let (_rt, mut hub, root) = mk_hub();
        let wakes = Arc::new(AtomicUsize::new(0));
        let wakes_cb = wakes.clone();
        *hub.wake_slot.lock() = Some(Arc::new(move || {
            wakes_cb.fetch_add(1, Ordering::Relaxed);
        }));

        let track_id = 4242_u64;
        let other_id = 9999_u64;
        let mut lyr = TrackLyrics::not_found(track_id, None);
        lyr.found = true;
        hub.lyrics_track_id = track_id;
        hub.current_lyrics = Some(lyr);

        hub.set_lyrics_offset_ms(track_id, 45_000);
        assert_eq!(hub.api.storage().get_lyrics_offset_ms(track_id), 30_000);
        assert!((hub.current_lyrics.as_ref().unwrap().offset_secs - 30.0).abs() < 1e-6);
        assert!(wakes.load(Ordering::Relaxed) >= 1);

        hub.nudge_lyrics_offset_ms(track_id, -65_000);
        assert_eq!(hub.api.storage().get_lyrics_offset_ms(track_id), -30_000);
        assert!((hub.current_lyrics.as_ref().unwrap().offset_secs - (-30.0)).abs() < 1e-6);

        hub.nudge_lyrics_offset_ms(track_id, 500);
        assert_eq!(hub.api.storage().get_lyrics_offset_ms(track_id), -29_500);

        // Updating another track persists to storage without overwriting active track's lyrics.
        hub.set_lyrics_offset_ms(other_id, 1250);
        assert_eq!(hub.api.storage().get_lyrics_offset_ms(other_id), 1250);
        assert!((hub.current_lyrics.as_ref().unwrap().offset_secs - (-29.5)).abs() < 1e-6);

        hub.reset_lyrics_offset(track_id);
        assert_eq!(hub.api.storage().get_lyrics_offset_ms(track_id), 0);
        assert!((hub.current_lyrics.as_ref().unwrap().offset_secs).abs() < 1e-6);

        drop(hub);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn app_prefs_deserializes_legacy_removed_fields() {
        let legacy = r#"{
            "onboarding_done": true,
            "center_player_controls": true,
            "linked_player": true,
            "linked_player_offset": [12.0, -4.0],
            "auto_download_likes": true,
            "auto_trim_ram_cache": false,
            "whisper_model": "Small",
            "cache_quota_mb": 750,
            "transparent_window": true
        }"#;
        let prefs: AppPrefs = serde_json::from_str(legacy).unwrap();
        assert_eq!(prefs.cache_quota_mb, 750);
        assert!(prefs.transparent_window);
        assert!(prefs.animations_enabled);
    }

    #[test]
    fn island_wake_version_and_current_lyric_line() {
        let (_rt, mut hub, root) = mk_hub();
        let wakes = Arc::new(AtomicUsize::new(0));
        let wakes_cb = wakes.clone();
        hub.set_island_wake(Arc::new(move || {
            wakes_cb.fetch_add(1, Ordering::Relaxed);
        }));

        let v0 = hub.island_version();
        let track_id = 777_u64;
        let mut lyr = TrackLyrics::not_found(track_id, None);
        lyr.found = true;
        lyr.synced = vec![
            rc_core::LyricLine {
                time_secs: 5.0,
                end_secs: Some(9.0),
                text: "First line".into(),
                words: Vec::new(),
                section: None,
            },
            rc_core::LyricLine {
                time_secs: 25.0,
                end_secs: Some(29.0),
                text: "After break".into(),
                words: Vec::new(),
                section: None,
            },
        ];
        hub.lyrics_track_id = track_id;
        hub.lyrics_fetch_id = 1;
        hub.handle_msg(CoreMsg::LyricsLoaded(track_id, 1, lyr));

        assert!(hub.island_version() > v0);
        assert!(wakes.load(Ordering::Relaxed) >= 1);
        assert_eq!(hub.current_lyric_line(track_id, 2.0), None);
        assert_eq!(
            hub.current_lyric_line(track_id, 6.0).as_deref(),
            Some("First line")
        );
        assert_eq!(hub.current_lyric_line(track_id, 16.0), None);
        assert_eq!(
            hub.current_lyric_line(track_id, 26.0).as_deref(),
            Some("After break")
        );
        assert_eq!(hub.current_lyric_line(888, 6.0), None);
        assert_eq!(hub.current_lyric_line(track_id, f32::NAN), None);

        let v1 = hub.island_version();
        hub.set_lyrics_offset_ms(track_id, 4_000);
        assert!(hub.island_version() > v1);
        assert_eq!(
            hub.current_lyric_line(track_id, 2.0).as_deref(),
            Some("First line")
        );

        let v2 = hub.island_version();
        let wakes_before_clear = wakes.load(Ordering::Relaxed);
        hub.clear_island_wake();
        hub.save_prefs();
        assert!(hub.island_version() > v2);
        assert_eq!(wakes.load(Ordering::Relaxed), wakes_before_clear);

        drop(hub);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn related_tracks_guards_stale_responses_and_avoids_permanent_empty_poisoning() {
        let (_rt, mut hub, root) = mk_hub();
        let sess = hub.api.session_generation();

        hub.active_related_track_id = Some(20);
        hub.loading_related_for = Some(20);
        hub.related_pending.insert(10);
        hub.related_req_ids.insert(10, 2);

        let t_ok = Track {
            id: 901,
            title: "Sim A".into(),
            ..Default::default()
        };
        // Stale req_id must be ignored.
        hub.handle_msg(CoreMsg::RelatedLoaded(10, 1, sess, Ok(vec![t_ok.clone()])));
        assert!(!hub.related_tracks.contains_key(&10));
        assert!(hub.related_pending.contains(&10));
        assert_eq!(hub.loading_related_for, Some(20));

        // Stale session_gen must be ignored.
        hub.handle_msg(CoreMsg::RelatedLoaded(
            10,
            2,
            sess.wrapping_add(1),
            Ok(vec![t_ok.clone()]),
        ));
        assert!(!hub.related_tracks.contains_key(&10));
        assert!(hub.related_pending.contains(&10));

        // Valid response for track 10 caches it without clearing loading_related_for(20).
        hub.handle_msg(CoreMsg::RelatedLoaded(10, 2, sess, Ok(vec![t_ok])));
        assert_eq!(hub.related_tracks.get(&10).map(Vec::len), Some(1));
        assert!(!hub.related_pending.contains(&10));
        assert_eq!(hub.loading_related_for, Some(20));

        // Error response for track 20 clears loading flag and sets retry cooldown instead of poisoning cache.
        hub.related_pending.insert(20);
        hub.related_req_ids.insert(20, 3);
        hub.handle_msg(CoreMsg::RelatedLoaded(20, 3, sess, Err("timeout".into())));
        assert!(!hub.related_tracks.contains_key(&20));
        assert_eq!(hub.loading_related_for, None);
        assert!(hub.related_retry_after.contains_key(&20));

        drop(hub);
        let _ = std::fs::remove_dir_all(&root);
    }
}
