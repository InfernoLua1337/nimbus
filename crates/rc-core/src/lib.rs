pub mod api;
pub mod auth;
pub mod dpapi;
pub mod import;
pub mod lyrics;
pub mod models;
pub mod oauth;
pub mod portable_lists;
pub mod stats;
pub mod storage;
pub mod tagging;
pub mod updater;

pub use api::{MutationOutcome, SessionVerifyError, SoundCloudApi};
pub use auth::parse_oauth_token_input;
pub use import::{
    ExternalPlatform, PlaylistImportReport, detect_platform, import_external_playlist,
    parse_external_playlist_html,
};
pub use lyrics::{
    LyricCandidate, LyricCursor, LyricLine, LyricSectionHeader, LyricSectionKind, LyricWord,
    ParsedTrackQuery, TrackIdentification, TrackLyrics, TrackVariant, clean_track_query,
    fetch_track_lyrics, fetch_track_lyrics_with_override, identify_track,
    normalize_plain_lyrics_lines, parse_and_clean_track, parse_lrc, parse_section_header,
    save_lyrics_offset,
};
pub use models::{
    ArtistPage, FeedItem, HomeShelf, OfflineTrackEntry, Paged, Playlist, ResolvedEntity,
    SearchResults, SocialOverview, Track, TrackChapter, TrackComment, UserProfile, WaveCharacter,
    WaveFilter, WaveLanguage, WaveMood, is_ad_or_promoted, parse_track_chapters, resample_waveform,
};
pub use portable_lists::{
    ImportedTrackStub, LocalPlaylist, export_tracks_json, export_tracks_m3u8, import_tracks_json,
    parse_m3u8_entries,
};
pub use stats::{
    PlayHistoryRow, RankedArtist, RankedTrack, StatsPeriod, StatsSummary, compute_stats,
    mark_monthly_recap_seen, pending_monthly_recap_key,
};
pub use storage::{
    AppPaths, FileOperationReport, SocialKind, Storage, StorageError, TrackLoudness,
};
pub use tagging::{encode_ringtone_wav, inject_ogg_opus_tags};
pub use updater::{
    UpdateConfig, UpdateManifest, check_for_update, download_and_launch_update, is_newer_version,
    mark_startup_ok, release_manifest_url, updates_configured,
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
