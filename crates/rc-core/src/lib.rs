pub mod api;
pub mod auth;
pub mod captcha;
pub mod cloud_sync;
pub mod dpapi;
pub mod import;
pub mod jam;
pub mod lyrics;
pub mod models;
pub mod oauth;
pub mod portable_lists;
pub mod stats;
pub mod storage;
pub mod tagging;
pub mod updater;
#[cfg(target_os = "windows")]
pub(crate) mod webview2_login;
#[cfg(target_os = "linux")]
pub(crate) mod linux_login;

pub use api::{
    MutationError, MutationErrorKind, MutationOutcome, SecurityChallenge, SessionVerifyError,
    SoundCloudApi, classify_mutation_error,
};
pub use auth::{APP_USER_AGENT, BROWSER_USER_AGENT, parse_oauth_token_input};
pub use import::{
    ExternalPlatform, ImportProgress, PlaylistImportReport, detect_platform,
    import_external_playlist, import_external_playlist_with_progress,
    parse_external_playlist_html,
};
pub use lyrics::{
    LYRICS_PARSER_VERSION, LyricCandidate, LyricCursor, LyricLine, LyricSectionHeader,
    LyricSectionKind, LyricWord, NEGATIVE_CACHE_TTL_SECS, ParsedTrackQuery, TrackIdentification,
    TrackLyrics, TrackVariant, clean_track_query, estimate_lyrics_offset_from_pcm,
    fetch_track_lyrics,
    fetch_track_lyrics_with_override, identify_track, normalize_plain_lyrics_lines,
    parse_and_clean_track, parse_lrc, parse_section_header, save_lyrics_offset,
};
pub use cloud_sync::{
    AppReleaseInfo, CloudSyncClient, CrowdAudioProfile, CrowdMoodVotes, CrowdTrackIntel,
    EmbeddingJobRequest, GlobalTrackEntry, LeaderboardEntry, LeaderboardPeriod, PlaySyncResponse,
    PublicServerConfig, SYNC_BATCH_SIZE, ServerUpdateCheck, SharedThemePayload,
    SharedThemePublishResponse, UploadedThemeAsset, UserNimbusStatus, sha256_hex,
};
pub use jam::{
    ClockEstimator, DEFAULT_JAM_HEALTH_URL, DEFAULT_JAM_WS_URL, FriendPresence,
    JAM_DRIFT_CHECK_INTERVAL_MS, JAM_SEEK_DRIFT_THRESHOLD_MS, JAM_SEEK_HARD_THRESHOLD_MS,
    JAM_SERVER_URL_ENV, JamClient, JamConnectionStatus, JamEventKind, JamIncoming, JamMember,
    JamRoomState, JamTrack, JamWakeFn, PresencePayload, api_base_url_from_ws_url,
    compute_backoff_delay, compute_jam_sync_position_from_instant_ms,
    compute_jam_sync_position_ms, compute_rtt_and_offset, default_jam_ws_url,
    health_url_from_ws_url, normalize_ws_url, now_unix_ms, should_seek_jam,
};
pub use models::{
    ArtistPage, FeedItem, FriendActivityItem, FriendActivityKind, HomeShelf, OfflineTrackEntry,
    Paged, Playlist, PublisherMetadata, ResolvedEntity, SearchResults, SocialOverview, Track,
    TrackChapter, TrackComment, UserProfile, WaveCharacter, WaveFilter, WaveLanguage, WaveMood,
    is_ad_or_promoted, parse_track_chapters, resample_waveform,
};
pub use portable_lists::{
    ImportedTrackStub, LocalPlaylist, export_tracks_json, export_tracks_m3u8, import_tracks_json,
    parse_m3u8_entries,
};
pub use stats::{
    PlayHistoryRow, PlaySource, RankedArtist, RankedTrack, RemotePlayEvent, StatsPeriod,
    StatsSummary, SyncPlayRecord, compute_stats, mark_monthly_recap_seen, pending_monthly_recap_key,
};
pub use storage::{
    AllowedTrack, AppPaths, CacheBreakdown, CachedTrackEmbedding, ContentBlocklist,
    FileOperationReport, HiddenChannel, MoodScores, PRESET_BLOCK_TAGS, SocialKind, Storage,
    StorageError, TrackAudioProfile, TrackGrowthSnapshot, TrackLoudness, mood_storage_tag,
    normalize_block_tag,
};
pub use tagging::{encode_ringtone_wav, inject_ogg_opus_tags};
pub use updater::{
    CURRENT_VERSION, DEFAULT_RELEASES_URL, UpdateConfig, UpdateManifest, check_for_update,
    download_and_launch_update, is_newer_version, is_safe_release_url, mark_startup_ok,
    open_release_url, release_manifest_url, updates_configured,
};
pub mod ipc;

/// Generates a cryptographically strong random API token (`rs_<32 hex chars>`).
pub fn generate_random_token() -> String {
    use ring::rand::{SecureRandom, SystemRandom};
    let mut bytes = [0u8; 16];
    if SystemRandom::new().fill(&mut bytes).is_err() {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(1);
        bytes.copy_from_slice(&stamp.to_le_bytes());
    }
    let mut hex = String::with_capacity(3 + bytes.len() * 2);
    hex.push_str("rs_");
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{b:02x}");
    }
    hex
}
