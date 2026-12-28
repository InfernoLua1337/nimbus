pub mod discord;
pub mod dsp;
pub mod engine;
pub mod lastfm;
pub mod obs_overlay;
pub mod queue;
pub mod smtc;
pub mod streamer;
pub mod video_export;

pub use discord::{DiscordJamContext, DiscordRpcConfig, DiscordStatus, DiscordStatusDisplay};
pub use dsp::{
    DspConfig, DspPreset, DspProcessor, EQ_BANDS_HZ, EQ_LABELS, LoudnessAnalyzer, SPECTRUM_BARS,
};
pub use engine::{
    AudioDeviceHealth, AudioDeviceStatus, AudioEngine, BatchDownloadProgress, PlayState,
    PlaybackSnapshot, PlaybackStage, RepeatMode,
};
pub use lastfm::{LastFmConfig, LastFmOutcome};
pub use obs_overlay::{ObsControlCommand, ObsNowPlaying, ObsOverlayServer, StreamerOverlayConfig};
pub use queue::{
    QueueEntry, QueueState, RecoveryAction, RecoveryFailureKind, RecoveryPolicyInput,
    classify_playback_error, decide_playback_recovery,
};
pub use video_export::{
    ExportProgress, SnippetFormat, SnippetLyricLine, SnippetLyricWord, VIDEO_FPS,
    VideoExportRequest, copy_file_to_clipboard_hdrop, download_ffmpeg_to_dir,
    export_video_snippet, find_ffmpeg, render_snippet_audio, reveal_in_explorer,
};
