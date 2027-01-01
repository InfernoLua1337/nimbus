use crate::discord::{
    DiscordJamContext, DiscordRpc, DiscordRpcConfig, DiscordStatus,
};
use crate::dsp::{DspConfig, DspPreset, DspProcessor, SPECTRUM_BARS, WsolaStretcher};
use crate::lastfm::{LastFmConfig, submit_lastfm_scrobble};
use crate::obs_overlay::{
    ObsControlCommand, ObsNowPlaying, ObsOverlayServer, StreamerOverlayConfig,
};
use crate::smtc::{MediaKeyEvent, WindowsSmtc};
use crate::streamer::{TrackAudioBuffer, download_track_offline, start_streaming_track};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use parking_lot::{Mutex, RwLock};
use rc_core::{SoundCloudApi, Track};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};
use tokio::runtime::Handle;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RepeatMode {
    Off,
    All,
    One,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlayState {
    Stopped,
    Loading,
    Buffering,
    Seeking,
    Playing,
    Paused,
    Finished,
    Error,
}

impl PlayState {
    pub fn is_active(self) -> bool {
        matches!(
            self,
            Self::Playing | Self::Buffering | Self::Seeking | Self::Loading
        )
    }
}

#[derive(Debug, Clone, Default)]
pub struct BatchDownloadProgress {
    pub active: bool,
    pub completed: usize,
    pub total: usize,
    pub failed: usize,
    pub current_title: String,
    pub started_at: Option<Instant>,
    pub last_failed: Option<String>,
    pub cancel_requested: bool,
}

impl BatchDownloadProgress {
    fn start(total: usize) -> Self {
        Self {
            active: true,
            total,
            ..Self::default()
        }
    }

    fn begin_track(&mut self, title: String) -> bool {
        if !self.active || self.cancel_requested {
            return false;
        }
        self.current_title = title;
        self.started_at = Some(Instant::now());
        true
    }

    fn record_result(&mut self, success: bool) {
        self.completed += 1;
        if !success {
            self.failed += 1;
            // Never expose raw network errors: they can contain signed URLs.
            self.last_failed = Some(self.current_title.clone());
        }
        self.started_at = None;
    }

    fn request_cancel(&mut self) {
        if self.active {
            self.cancel_requested = true;
        }
    }

    fn finish(&mut self) -> bool {
        let cancelled = self.cancel_requested && self.completed < self.total;
        self.active = false;
        self.started_at = None;
        self.current_title.clear();
        self.cancel_requested = false;
        cancelled
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum AudioDeviceHealth {
    #[default]
    Initializing,
    Ready,
    FallbackToDefault,
    NoOutputDevice,
    StreamError(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AudioDeviceStatus {
    pub actual_device: Option<String>,
    pub desired_device: Option<String>,
    pub is_fallback: bool,
    pub health: AudioDeviceHealth,
    pub disconnected_event_seq: u64,
}

/// Clear human-understandable loading/playback stage so the UI explains any pause at 0:00.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PlaybackStage {
    #[default]
    Idle,
    WaitingNetwork,
    DecodingAudio,
    WaitingAudioDevice,
    Playing,
    Paused,
    Error,
}

impl PlaybackStage {
    pub fn label_ru(self) -> &'static str {
        match self {
            Self::Idle => "Ожидание",
            Self::WaitingNetwork => "Ожидание сети / потока SoundCloud",
            Self::DecodingAudio => "Декодирование аудио",
            Self::WaitingAudioDevice => "Ожидание аудиоустройства Windows",
            Self::Playing => "Воспроизведение",
            Self::Paused => "Пауза",
            Self::Error => "Ошибка воспроизведения",
        }
    }

    pub fn label_en(self) -> &'static str {
        match self {
            Self::Idle => "Idle",
            Self::WaitingNetwork => "Waiting for network / SoundCloud stream",
            Self::DecodingAudio => "Decoding audio",
            Self::WaitingAudioDevice => "Waiting for Windows audio device",
            Self::Playing => "Playing",
            Self::Paused => "Paused",
            Self::Error => "Playback error",
        }
    }

    pub fn label(self) -> &'static str {
        if rc_net::is_russian() {
            self.label_ru()
        } else {
            self.label_en()
        }
    }
}

#[derive(Debug, Clone)]
pub struct PlaybackSnapshot {
    pub state: PlayState,
    pub current_track: Option<Track>,
    pub position_secs: f64,
    /// Estimated CPAL/WASAPI output buffer latency currently subtracted from the raw playhead (seconds).
    pub output_latency_secs: f64,
    pub duration_secs: f64,
    pub buffered_fraction: f32,
    pub volume: f32,
    pub muted: bool,
    pub shuffle: bool,
    pub repeat: RepeatMode,
    pub queue: Arc<Vec<Track>>,
    pub queue_sources: Arc<Vec<Option<String>>>,
    pub queue_origin: Option<String>,
    pub queue_index: usize,
    pub spectrum: [f32; SPECTRUM_BARS],
    /// Smoothed sub-bass (25–72 Hz) energy in `0.0..=1.0` with independent auto-gain (pre-gain/pre-FX).
    pub sub_bass_energy: f32,
    /// Smoothed kick/punch (72–185 Hz) energy in `0.0..=1.0` with independent auto-gain + onset (pre-gain/pre-FX).
    pub kick_energy: f32,
    /// Smoothed mid/vocal (250–2000 Hz) energy in `0.0..=1.0` with independent auto-gain + onset (pre-gain/pre-FX).
    pub mid_energy: f32,
    /// Smoothed high/hat (2500–9000 Hz) energy in `0.0..=1.0` with independent auto-gain + onset (pre-gain/pre-FX).
    pub high_energy: f32,
    /// Smoothed broadband RMS energy in `0.0..=1.0` computed pre-gain/pre-FX.
    pub rms_energy: f32,
    pub dsp: DspConfig,
    pub auto_radio: bool,
    pub personal_wave: bool,
    pub wave_loading: bool,
    pub wave_filter: rc_core::WaveFilter,
    pub unavailable_track_ids: Arc<std::collections::HashSet<u64>>,
    pub output_device: Option<String>,
    pub actual_output_device: Option<String>,
    pub output_is_fallback: bool,
    pub device_health: AudioDeviceHealth,
    pub playback_stage: PlaybackStage,
    pub pcm_underruns: u64,
    pub pcm_lock_misses: u64,
    pub pcm_missing_pages: u64,
    pub consecutive_errors: u32,
    pub download_progress: BatchDownloadProgress,
    /// Real-time crossfade progress (`0.0` when idle, `> 0.0..=1.0` while fading out into the next track).
    pub crossfade_progress: f32,
    /// Track ID of the incoming crossfade target while audio overlap is active (`0` otherwise).
    pub crossfade_target_track_id: u64,
    /// Effective crossfade overlap seconds (`0.0` if smooth transition is disabled).
    pub crossfade_secs: f32,
    pub error: Option<String>,
}

impl PlaybackSnapshot {
    #[inline]
    pub fn is_track_unavailable(&self, track_id: u64) -> bool {
        self.unavailable_track_ids.contains(&track_id)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PersistedSession {
    volume: f32,
    muted: bool,
    shuffle: bool,
    repeat: RepeatMode,
    queue: Vec<Track>,
    queue_index: usize,
    position_secs: f64,
}

#[allow(clippy::large_enum_variant)]
enum PlaybackWrite {
    Session(PersistedSession),
    PlayCheckpoint {
        started_at: i64,
        track: Track,
        listened_ms: u64,
        origin: Option<String>,
    },
    Flush(mpsc::Sender<()>),
}

/// Lock-free atomic audio parameters shared directly with the real-time CPAL audio callback.
struct AtomicAudioParams {
    playhead_frames_bits: AtomicU64,
    is_playing: AtomicBool,
    volume_bits: AtomicU32,
    muted: AtomicBool,
    game_mode: AtomicBool,
    spectrum_active: AtomicBool,
    loop_a_bits: AtomicU64,
    loop_b_bits: AtomicU64,
    crossfade_bits: AtomicU32,
    crossfade_live_progress_bits: AtomicU32,
    crossfade_live_target_id: AtomicU64,
    skip_silence: AtomicBool,
    smart_mix: AtomicBool,
    active_load_gen: AtomicU64,
    finished_load_gen: AtomicU64,
    finished_track_id: AtomicU64,
    finished_playhead: AtomicU64,
    finished_mix_micros: AtomicU64,
    finished_mix_track: AtomicU64,
    rendered_micros: AtomicU64,
    /// Smoothed CPAL/WASAPI output buffer latency in microseconds (hardware delay + half block).
    output_latency_micros: AtomicU64,
    seeking: AtomicBool,
    buffering: AtomicBool,
    dsp_dirty: AtomicBool,
    device_dirty: AtomicBool,
    track_lufs_bits: AtomicU32,
    sub_bass_bits: AtomicU32,
    kick_energy_bits: AtomicU32,
    mid_energy_bits: AtomicU32,
    high_energy_bits: AtomicU32,
    rms_energy_bits: AtomicU32,
    spectrum: [AtomicU32; SPECTRUM_BARS],
    event_thread: std::sync::OnceLock<std::thread::Thread>,
}

impl AtomicAudioParams {
    fn new(volume: f32, muted: bool) -> Self {
        Self {
            playhead_frames_bits: AtomicU64::new(0f64.to_bits()),
            is_playing: AtomicBool::new(false),
            volume_bits: AtomicU32::new(volume.clamp(0.0, 1.0).to_bits()),
            muted: AtomicBool::new(muted),
            game_mode: AtomicBool::new(false),
            spectrum_active: AtomicBool::new(true),
            loop_a_bits: AtomicU64::new(f64::NAN.to_bits()),
            loop_b_bits: AtomicU64::new(f64::NAN.to_bits()),
            crossfade_bits: AtomicU32::new(0f32.to_bits()),
            crossfade_live_progress_bits: AtomicU32::new(0f32.to_bits()),
            crossfade_live_target_id: AtomicU64::new(0),
            skip_silence: AtomicBool::new(false),
            smart_mix: AtomicBool::new(false),
            active_load_gen: AtomicU64::new(0),
            finished_load_gen: AtomicU64::new(0),
            finished_track_id: AtomicU64::new(0),
            finished_playhead: AtomicU64::new(u64::MAX),
            finished_mix_micros: AtomicU64::new(0),
            finished_mix_track: AtomicU64::new(0),
            rendered_micros: AtomicU64::new(0),
            output_latency_micros: AtomicU64::new(0),
            seeking: AtomicBool::new(false),
            buffering: AtomicBool::new(false),
            dsp_dirty: AtomicBool::new(true),
            device_dirty: AtomicBool::new(false),
            track_lufs_bits: AtomicU32::new(f32::NAN.to_bits()),
            sub_bass_bits: AtomicU32::new(0f32.to_bits()),
            kick_energy_bits: AtomicU32::new(0f32.to_bits()),
            mid_energy_bits: AtomicU32::new(0f32.to_bits()),
            high_energy_bits: AtomicU32::new(0f32.to_bits()),
            rms_energy_bits: AtomicU32::new(0f32.to_bits()),
            spectrum: std::array::from_fn(|_| AtomicU32::new(0f32.to_bits())),
            event_thread: std::sync::OnceLock::new(),
        }
    }

    #[inline]
    fn wake_event_loop(&self) {
        if let Some(t) = self.event_thread.get() {
            t.unpark();
        }
    }

    #[inline]
    fn track_lufs(&self) -> Option<f32> {
        let v = f32::from_bits(self.track_lufs_bits.load(Ordering::Relaxed));
        v.is_finite().then_some(v)
    }

    #[inline]
    fn set_track_lufs(&self, lufs: Option<f32>) {
        self.track_lufs_bits
            .store(lufs.unwrap_or(f32::NAN).to_bits(), Ordering::Relaxed);
    }

    #[inline]
    fn playhead(&self) -> f64 {
        Self::position(self.playhead_frames_bits.load(Ordering::Acquire))
    }

    #[inline]
    fn set_playhead(&self, frames: f64) {
        // Store the command generation and fixed-point frame together so a callback
        // cannot overwrite a seek, including a seek to its current position.
        let _ = self
            .playhead_frames_bits
            .try_update(Ordering::AcqRel, Ordering::Acquire, |old| {
                Some(Self::encode_position(old.wrapping_add(1 << 44), frames))
            });
    }

    fn position(stamped: u64) -> f64 {
        (stamped & ((1 << 44) - 1)) as f64 / 4096.0
    }

    fn encode_position(stamped: u64, frames: f64) -> u64 {
        const POSITION_MASK: u64 = (1 << 44) - 1;
        (stamped & !POSITION_MASK) | ((frames.max(0.0) * 4096.0) as u64).min(POSITION_MASK)
    }

    #[inline]
    fn volume(&self) -> f32 {
        f32::from_bits(self.volume_bits.load(Ordering::Relaxed))
    }

    #[inline]
    fn set_volume(&self, v: f32) {
        if !v.is_finite() {
            return;
        }
        self.volume_bits
            .store(v.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
    }

    fn read_spectrum(&self) -> [f32; SPECTRUM_BARS] {
        std::array::from_fn(|i| f32::from_bits(self.spectrum[i].load(Ordering::Relaxed)))
    }

    fn write_spectrum(&self, spec: &[f32; SPECTRUM_BARS]) {
        for (slot, &val) in self.spectrum.iter().zip(spec.iter()) {
            slot.store(val.to_bits(), Ordering::Relaxed);
        }
    }

    fn read_sub_bass(&self) -> f32 {
        let v = f32::from_bits(self.sub_bass_bits.load(Ordering::Relaxed));
        if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.0 }
    }

    fn write_sub_bass(&self, v: f32) {
        let clamped = if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.0 };
        self.sub_bass_bits.store(clamped.to_bits(), Ordering::Relaxed);
    }

    fn read_kick_energy(&self) -> f32 {
        let v = f32::from_bits(self.kick_energy_bits.load(Ordering::Relaxed));
        if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.0 }
    }

    fn write_kick_energy(&self, v: f32) {
        let clamped = if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.0 };
        self.kick_energy_bits.store(clamped.to_bits(), Ordering::Relaxed);
    }

    fn read_mid_energy(&self) -> f32 {
        let v = f32::from_bits(self.mid_energy_bits.load(Ordering::Relaxed));
        if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.0 }
    }

    fn write_mid_energy(&self, v: f32) {
        let clamped = if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.0 };
        self.mid_energy_bits.store(clamped.to_bits(), Ordering::Relaxed);
    }

    fn read_high_energy(&self) -> f32 {
        let v = f32::from_bits(self.high_energy_bits.load(Ordering::Relaxed));
        if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.0 }
    }

    fn write_high_energy(&self, v: f32) {
        let clamped = if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.0 };
        self.high_energy_bits.store(clamped.to_bits(), Ordering::Relaxed);
    }

    fn read_rms_energy(&self) -> f32 {
        let v = f32::from_bits(self.rms_energy_bits.load(Ordering::Relaxed));
        if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.0 }
    }

    fn write_rms_energy(&self, v: f32) {
        let clamped = if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.0 };
        self.rms_energy_bits.store(clamped.to_bits(), Ordering::Relaxed);
    }

    fn clear_spectrum(&self) {
        for slot in &self.spectrum {
            slot.store(0f32.to_bits(), Ordering::Relaxed);
        }
        self.sub_bass_bits.store(0f32.to_bits(), Ordering::Relaxed);
        self.kick_energy_bits.store(0f32.to_bits(), Ordering::Relaxed);
        self.mid_energy_bits.store(0f32.to_bits(), Ordering::Relaxed);
        self.high_energy_bits.store(0f32.to_bits(), Ordering::Relaxed);
        self.rms_energy_bits.store(0f32.to_bits(), Ordering::Relaxed);
    }
}

type Prebuffer = (u64, Arc<TrackAudioBuffer>, Arc<AtomicBool>);

struct SharedBuffers {
    buffer: Option<Arc<TrackAudioBuffer>>,
    buffer_track_id: Option<u64>,
    buffer_gen: Option<u64>,
    retired_buffer: Option<Arc<TrackAudioBuffer>>,
    retired_pages: [Option<crate::streamer::PcmPageSnapshot>; 4],
    mix_next: Option<(u64, Arc<TrackAudioBuffer>)>,
    retired_mix: Option<(u64, Arc<TrackAudioBuffer>)>,
    dsp_cfg: DspConfig,
    desired_device: Option<String>,
}

/// Переписанный потокобезопасный аудиодвижок Nimbus:
/// lock-free real-time путь, кубический ресемплинг Catmull-Rom, чанковый буфер, предзагрузка (gapless),
/// горячее переключение устройств вывода и сохранение сессии (без кроссфейда).
type RecapPrebufferMap = std::collections::HashMap<u64, (Arc<TrackAudioBuffer>, Arc<AtomicBool>)>;
type LoudnessCache = (std::collections::HashMap<u64, Option<f32>>, std::collections::VecDeque<u64>);

pub struct AudioEngine {
    rt: Handle,
    api: Arc<SoundCloudApi>,
    atomics: Arc<AtomicAudioParams>,
    shared: Arc<Mutex<SharedBuffers>>,
    meta: RwLock<EngineMeta>,
    load_generation: AtomicU64,
    current_cancel: Mutex<Option<Arc<AtomicBool>>>,
    prebuffer: Mutex<Option<Prebuffer>>,
    prebuffer_in_flight: Mutex<Option<(u64, Arc<AtomicBool>)>>,
    prebuffer_failed: Mutex<Option<u64>>,
    recap_prebuffers: Mutex<RecapPrebufferMap>,
    recap_in_flight: Mutex<std::collections::HashSet<u64>>,
    recap_failed: Mutex<std::collections::HashSet<u64>>,
    recap_generation: AtomicU64,
    prefetched_url_state: Mutex<(u64, u64)>,
    download_prog: Mutex<BatchDownloadProgress>,
    discord: DiscordRpc,
    obs_overlay: Mutex<ObsOverlayServer>,
    smtc: Mutex<WindowsSmtc>,
    smtc_rx: Mutex<Option<mpsc::Receiver<MediaKeyEvent>>>,
    events_lock: Mutex<()>,
    ui_waker: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
    _audio_thread_alive: Arc<AtomicBool>,
    storage_writes: mpsc::Sender<PlaybackWrite>,
    loudness_cache: RwLock<LoudnessCache>,
    device_watch_rx: tokio::sync::watch::Receiver<AudioDeviceStatus>,
    jam_guest_locked: AtomicBool,
    pending_jam_wave_sync: Mutex<Option<(Track, Vec<Track>)>>,
    pending_jam_queue_sync: Mutex<Option<Vec<Track>>>,
}

impl Drop for AudioEngine {
    fn drop(&mut self) {
        self._audio_thread_alive.store(false, Ordering::Release);
        if let Some(t) = self.atomics.event_thread.get() {
            t.unpark();
        }
    }
}

struct EngineMeta {
    state: PlayState,
    queue_state: crate::queue::QueueState,
    repeat: RepeatMode,
    auto_radio: bool,
    radio_loading: bool,
    radio_generation: u64,
    personal_wave: bool,
    pending_wave_advance: bool,
    wave_request: u64,
    wave_filter: rc_core::WaveFilter,
    error: Option<String>,
    auto_skip_errors: bool,
    pause_on_device_disconnect: bool,
    consecutive_failures: u32,
    failed_streak_entries: std::collections::HashSet<u64>,
    unavailable_tracks: Arc<std::collections::HashSet<u64>>,
    last_device_disconnect_seq: u64,
    discord_enabled: bool,
    listenbrainz_token: Option<String>,
    lastfm_cfg: LastFmConfig,
    obs_cfg: StreamerOverlayConfig,
    last_saved_lufs_track_id: u64,
    pending_restore_pos_secs: Option<f64>,
    stream_recovery_attempts: u8,
    healthy_playback_ms: f64,
    last_session_save: Instant,
    tracked_track: Option<Track>,
    tracked_started_at: i64,
    tracked_origin: Option<String>,
    tracked_flushed_ms: f64,
    volume_changed_at: Option<Instant>,
    tracked_listened_ms: f64,
    tracked_recorded: bool,
    last_started_track_id: Option<u64>,
}

impl EngineMeta {
    fn mark_track_unavailable(&mut self, track_id: u64) {
        if track_id == 0 || self.unavailable_tracks.contains(&track_id) {
            return;
        }
        let set = Arc::make_mut(&mut self.unavailable_tracks);
        if set.len() >= 2048 {
            set.clear();
        }
        set.insert(track_id);
    }

    fn clear_track_unavailable(&mut self, track_id: u64) {
        if track_id == 0 || !self.unavailable_tracks.contains(&track_id) {
            return;
        }
        Arc::make_mut(&mut self.unavailable_tracks).remove(&track_id);
    }
}

impl AudioEngine {
    pub fn new(
        rt: Handle,
        api: Arc<SoundCloudApi>,
        initial_dsp: DspConfig,
        discord_enabled: bool,
    ) -> Arc<Self> {
        let auto_radio: bool = api.storage().get_json("audio_auto_radio").unwrap_or(true);
        let wave_filter: rc_core::WaveFilter = api
            .storage()
            .get_json("wave_filter_v1")
            .unwrap_or_default();
        let lb_token: Option<String> = api
            .storage()
            .get_protected_json("listenbrainz_token")
            .unwrap_or_else(|_| {
                tracing::warn!("Unable to load ListenBrainz credentials");
                None
            })
            .flatten();
        let lastfm_cfg: LastFmConfig = api
            .storage()
            .get_protected_json("lastfm_config_v1")
            .unwrap_or_else(|_| {
                tracing::warn!("Unable to load Last.fm credentials");
                None
            })
            .unwrap_or_default();
        let obs_cfg: StreamerOverlayConfig = api
            .storage()
            .get_json("streamer_obs_cfg_v1")
            .unwrap_or_default();
        let mut obs_server = ObsOverlayServer::new();
        obs_server.sync_config(&rt, &obs_cfg);
        let saved_device: Option<String> = api
            .storage()
            .get_json::<Option<String>>("audio_output_device")
            .flatten();
        let persisted: Option<PersistedSession> = api.storage().get_json("playback_session_v1");

        let (init_vol, init_muted, init_shuf, init_rep, init_queue, init_idx, init_pos) =
            if let Some(p) = persisted {
                let idx = if p.queue.is_empty() {
                    0
                } else {
                    p.queue_index.min(p.queue.len() - 1)
                };
                let track_dur = p
                    .queue
                    .get(idx)
                    .map(|t| t.duration_ms() as f64 / 1000.0)
                    .unwrap_or(0.0);
                let restored_pos = if p.position_secs.is_finite() && p.position_secs > 0.1 {
                    let clamped = if track_dur > 0.1 {
                        p.position_secs.clamp(0.0, (track_dur - 0.1).max(0.0))
                    } else {
                        p.position_secs.max(0.0)
                    };
                    Some(clamped)
                } else {
                    None
                };
                (
                    p.volume.clamp(0.0, 1.0),
                    p.muted,
                    p.shuffle,
                    p.repeat,
                    p.queue,
                    idx,
                    restored_pos,
                )
            } else {
                (0.80, false, false, RepeatMode::Off, Vec::new(), 0, None)
            };

        let atomics = Arc::new(AtomicAudioParams::new(init_vol, init_muted));
        let shared = Arc::new(Mutex::new(SharedBuffers {
            buffer: None,
            buffer_track_id: None,
            buffer_gen: None,
            retired_buffer: None,
            retired_pages: [None, None, None, None],
            mix_next: None,
            retired_mix: None,
            dsp_cfg: initial_dsp,
            desired_device: saved_device.clone(),
        }));

        let (device_watch_tx, device_watch_rx) = tokio::sync::watch::channel(AudioDeviceStatus {
            actual_device: None,
            desired_device: saved_device,
            is_fallback: false,
            health: AudioDeviceHealth::Initializing,
            disconnected_event_seq: 0,
        });

        let alive = Arc::new(AtomicBool::new(true));
        spawn_cpal_output_thread(
            atomics.clone(),
            shared.clone(),
            alive.clone(),
            device_watch_tx,
        );

        let init_state = if init_queue.is_empty() {
            PlayState::Stopped
        } else {
            PlayState::Paused
        };

        let storage = api.storage();
        let (storage_writes, writes) = mpsc::channel();
        std::thread::spawn(move || {
            while let Ok(write) = writes.recv() {
                let result = match write {
                    PlaybackWrite::Session(session) => {
                        storage.set_json("playback_session_v1", &session)
                    }
                    PlaybackWrite::PlayCheckpoint {
                        started_at,
                        track,
                        listened_ms,
                        origin,
                    } => storage.record_play_checkpoint(
                        &track,
                        started_at,
                        listened_ms,
                        origin.as_deref(),
                    ),
                    PlaybackWrite::Flush(done) => {
                        let _ = done.send(());
                        continue;
                    }
                };
                if let Err(error) = result {
                    tracing::warn!("Could not save playback data: {error}");
                }
            }
        });

        let engine = Arc::new(Self {
            rt,
            api,
            storage_writes,
            atomics: atomics.clone(),
            shared,
            meta: RwLock::new(EngineMeta {
                state: init_state,
                queue_state: crate::queue::QueueState::new(init_queue, init_idx, init_shuf),
                repeat: init_rep,
                auto_radio,
                radio_loading: false,
                radio_generation: 1,
                personal_wave: false,
                pending_wave_advance: false,
                wave_request: 0,
                wave_filter,
                error: None,
                auto_skip_errors: true,
                pause_on_device_disconnect: true,
                consecutive_failures: 0,
                failed_streak_entries: Default::default(),
                unavailable_tracks: Arc::new(std::collections::HashSet::new()),
                last_device_disconnect_seq: 0,
                discord_enabled,
                listenbrainz_token: lb_token,
                lastfm_cfg,
                obs_cfg,
                last_saved_lufs_track_id: 0,
                pending_restore_pos_secs: init_pos,
                stream_recovery_attempts: 0,
                healthy_playback_ms: 0.0,
                last_session_save: Instant::now(),
                tracked_track: None,
                tracked_started_at: 0,
                tracked_origin: None,
                tracked_flushed_ms: 0.0,
                volume_changed_at: None,
                tracked_listened_ms: 0.0,
                tracked_recorded: false,
                last_started_track_id: None,
            }),
            load_generation: AtomicU64::new(1),
            current_cancel: Mutex::new(None),
            prebuffer: Mutex::new(None),
            prebuffer_in_flight: Mutex::new(None),
            prebuffer_failed: Mutex::new(None),
            recap_prebuffers: Mutex::new(std::collections::HashMap::new()),
            recap_in_flight: Mutex::new(std::collections::HashSet::new()),
            recap_failed: Mutex::new(std::collections::HashSet::new()),
            recap_generation: AtomicU64::new(1),
            prefetched_url_state: Mutex::new((0, 0)),
            download_prog: Mutex::new(BatchDownloadProgress::default()),
            discord: DiscordRpc::new(discord_enabled),
            obs_overlay: Mutex::new(obs_server),
            smtc: Mutex::new(WindowsSmtc::empty()),
            smtc_rx: Mutex::new(None),
            events_lock: Mutex::new(()),
            ui_waker: Mutex::new(None),
            _audio_thread_alive: alive.clone(),
            loudness_cache: RwLock::new((std::collections::HashMap::new(), std::collections::VecDeque::new())),
            device_watch_rx,
            jam_guest_locked: AtomicBool::new(false),
            pending_jam_wave_sync: Mutex::new(None),
            pending_jam_queue_sync: Mutex::new(None),
        });

        // Background event loop: ensures autoplay, repeat, SMTC and OBS
        // keep working smoothly even when the window is minimized or hidden to tray.
        let weak_eng = Arc::downgrade(&engine);
        let atomics_bg = atomics;
        let alive_bg = alive;
        let _ = std::thread::Builder::new()
            .name("nimbus-audio-events".into())
            .spawn(move || {
                let _ = atomics_bg.event_thread.set(std::thread::current());
                while alive_bg.load(Ordering::Relaxed) {
                    let Some(eng) = weak_eng.upgrade() else {
                        break;
                    };
                    eng.poll_events();
                    drop(eng);
                    let wait_ms = if atomics_bg.is_playing.load(Ordering::Relaxed) {
                        120
                    } else {
                        1000
                    };
                    std::thread::park_timeout(Duration::from_millis(wait_ms));
                }
            });

        engine
    }

    pub fn set_ui_waker(&self, waker: Arc<dyn Fn() + Send + Sync>) {
        *self.ui_waker.lock() = Some(waker);
    }

    fn wake_ui(&self) {
        if let Some(w) = self.ui_waker.lock().clone() {
            w();
        }
    }

    pub fn list_output_devices(&self) -> Vec<String> {
        let host = cpal::default_host();
        let Ok(devs) = host.output_devices() else {
            return Vec::new();
        };
        let mut names: Vec<String> = devs.filter_map(|d| d.name().ok()).collect();
        names.sort();
        names.dedup();
        names
    }

    pub fn set_output_device(&self, name: Option<String>) {
        let clean = name.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
        self.shared.lock().desired_device = clean.clone();
        self.atomics.device_dirty.store(true, Ordering::Release);
        let _ = self.api.storage().set_json("audio_output_device", &clean);
    }

    fn loudness_cache_put(
        cache: &mut (std::collections::HashMap<u64, Option<f32>>, std::collections::VecDeque<u64>),
        track_id: u64,
        lufs: Option<f32>,
    ) {
        const MAX_LOUDNESS_CACHE: usize = 1024;
        if let std::collections::hash_map::Entry::Occupied(mut e) = cache.0.entry(track_id) {
            e.insert(lufs);
            if let Some(pos) = cache.1.iter().position(|&id| id == track_id) {
                cache.1.remove(pos);
            }
            cache.1.push_back(track_id);
            return;
        }
        while cache.0.len() >= MAX_LOUDNESS_CACHE {
            if let Some(oldest) = cache.1.pop_front() {
                cache.0.remove(&oldest);
            } else {
                break;
            }
        }
        cache.0.insert(track_id, lufs);
        cache.1.push_back(track_id);
    }

    pub fn set_auto_radio(&self, enabled: bool) {
        self.meta.write().auto_radio = enabled;
        let _ = self.api.storage().set_json("audio_auto_radio", &enabled);
    }

    pub fn set_game_mode(&self, enabled: bool) {
        self.atomics.game_mode.store(enabled, Ordering::Relaxed);
        if enabled {
            self.atomics.clear_spectrum();
        }
    }

    pub fn set_smart_mix(&self, enabled: bool) {
        self.atomics.smart_mix.store(enabled, Ordering::Relaxed);
        if enabled {
            self.schedule_smart_mix_analysis();
        }
    }

    pub fn smart_mix_enabled(&self) -> bool {
        self.atomics.smart_mix.load(Ordering::Relaxed)
    }

    fn schedule_smart_mix_analysis(&self) {
        if !self.atomics.smart_mix.load(Ordering::Relaxed) {
            return;
        }
        let (cur_buf, next_buf) = {
            let st = self.shared.lock();
            (
                st.buffer.clone(),
                st.mix_next.as_ref().map(|(_, b)| b.clone()),
            )
        };
        if let Some(buf) = cur_buf
            && buf.begin_smart_outro_analysis()
        {
            self.rt.spawn_blocking(move || {
                let out_ms = buf.compute_smart_outro_ms();
                buf.smart_mix_outro_ms.store(out_ms, Ordering::Release);
            });
        }
        if let Some(nb) = next_buf
            && nb.begin_smart_intro_analysis()
        {
            self.rt.spawn_blocking(move || {
                let in_ms = nb.compute_smart_intro_ms();
                nb.smart_mix_intro_ms.store(in_ms, Ordering::Release);
            });
        }
    }

    pub fn set_spectrum_enabled(&self, enabled: bool) {
        let prev = self
            .atomics
            .spectrum_active
            .swap(enabled, Ordering::Relaxed);
        if prev && !enabled {
            self.atomics.clear_spectrum();
        }
    }

    pub fn set_low_memory_mode(&self, low_mem: bool) {
        // Three pages keep the active page plus cubic-interpolation look-ahead;
        // normal mode keeps one additional page preloaded.
        crate::streamer::set_pcm_chunk_budget(if low_mem { 3 } else { 4 });
    }

    pub fn set_loop_a(&self, secs: Option<f64>) {
        self.atomics
            .loop_a_bits
            .store(secs.unwrap_or(f64::NAN).to_bits(), Ordering::Relaxed);
    }

    pub fn set_loop_b(&self, secs: Option<f64>) {
        self.atomics
            .loop_b_bits
            .store(secs.unwrap_or(f64::NAN).to_bits(), Ordering::Relaxed);
    }

    pub fn clear_ab_loop(&self) {
        self.set_loop_a(None);
        self.set_loop_b(None);
    }

    pub fn ab_loop(&self) -> (Option<f64>, Option<f64>) {
        let a = f64::from_bits(self.atomics.loop_a_bits.load(Ordering::Relaxed));
        let b = f64::from_bits(self.atomics.loop_b_bits.load(Ordering::Relaxed));
        (
            if a.is_finite() { Some(a) } else { None },
            if b.is_finite() { Some(b) } else { None },
        )
    }

    /// Exports `[start_secs..end_secs]` of the currently buffered track as a 16-bit stereo WAV ringtone.
    pub fn export_ringtone_wav(
        &self,
        start_secs: f64,
        end_secs: f64,
        dest: std::path::PathBuf,
    ) -> anyhow::Result<std::path::PathBuf> {
        let buf = self
            .shared
            .lock()
            .buffer
            .clone()
            .ok_or_else(|| anyhow::anyhow!("{}", rc_net::loc("Play a track first", "Сначала включите трек")))?;
        let sr = buf.sample_rate;
        let total = buf.total_frames().max(1);
        let s_frame = ((start_secs.max(0.0) * sr as f64).round() as usize).min(total);
        let e_frame = ((end_secs.max(start_secs + 0.5) * sr as f64).round() as usize).min(total);
        if e_frame <= s_frame {
            anyhow::bail!("{}", rc_net::loc("Ringtone range is empty", "Интервал рингтона пуст"));
        }
        let pcm = buf.read_stereo_range(s_frame, e_frame)?;
        let wav =
            rc_core::encode_ringtone_wav(&pcm, sr, 0.0, (e_frame - s_frame) as f64 / sr as f64)?;
        std::fs::write(&dest, wav)?;
        Ok(dest)
    }

    /// Reads interleaved stereo PCM covering `[start_ms..end_ms]` for `track` (prefers the live
    /// decoded buffer when matching, otherwise falls back to offline file or streaming decode).
    pub async fn fetch_track_pcm_range(
        &self,
        track: rc_core::Track,
        start_ms: u64,
        end_ms: u64,
        cancel: Arc<AtomicBool>,
    ) -> anyhow::Result<(u32, Vec<f32>)> {
        let start_s = (start_ms as f64) / 1000.0;
        let end_s = ((end_ms.max(start_ms + 500)) as f64) / 1000.0;

        // 1. Live active buffer hit (instant, zero network I/O)
        let live_buf = {
            let cur_id = self.current_track().map(|t| t.id).unwrap_or(0);
            if cur_id == track.id {
                self.shared.lock().buffer.clone()
            } else {
                None
            }
        };
        if let Some(buf) = live_buf {
            let sr = buf.sample_rate;
            let s_frame = (start_s * sr as f64).round() as usize;
            let e_frame = (end_s * sr as f64).round() as usize;
            let avail = buf.highest_frame();
            if avail > s_frame + sr as usize / 2 {
                let target_end = e_frame.min(avail);
                if target_end > s_frame
                    && let Ok(pcm) = buf.read_stereo_range_readonly(s_frame, target_end)
                    && pcm.len() >= (sr as usize)
                {
                    return Ok((sr, pcm));
                }
            }
        }

        // 2. Local or offline file
        if let Some(local_p) = track
            .local_path
            .as_deref()
            .filter(|p| !p.is_empty())
            .map(std::path::PathBuf::from)
            .or_else(|| self.api.storage().get_offline_track_path(track.id))
            && local_p.is_file()
        {
            let ext = local_p
                .extension()
                .and_then(|e| e.to_str())
                .map(str::to_string);
            let p_clone = local_p.clone();
            let (sr, snippet_pcm) = tokio::task::spawn_blocking(move || {
                crate::streamer::decode_audio_file_range(&p_clone, ext.as_deref(), start_s, end_s)
            })
            .await??;
            if !snippet_pcm.is_empty() {
                return Ok((sr, snippet_pcm));
            }
        }

        // 3. Stream into temporary buffer and wait until `end_s` (or EOF) is decoded
        let buf = start_streaming_track(self.api.clone(), track, cancel.clone()).await?;
        let sr = buf.sample_rate;
        let e_frame = (end_s * sr as f64).round() as usize;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(45);
        loop {
            if cancel.load(Ordering::Acquire) {
                buf.cancelled.store(true, Ordering::Release);
                anyhow::bail!("{}", rc_net::loc("Export canceled", "Экспорт отменён"));
            }
            if let Some(err) = buf.failure() {
                buf.cancelled.store(true, Ordering::Release);
                anyhow::bail!("{err}");
            }
            let avail = buf.highest_frame();
            let done = buf.fully_loaded.load(Ordering::Acquire);
            if avail >= e_frame || done {
                break;
            }
            if std::time::Instant::now() > deadline {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(80)).await;
        }
        let avail = buf.highest_frame();
        let s_frame = ((start_s * sr as f64).round() as usize).min(avail);
        let target_end = e_frame.min(avail);
        let pcm = if target_end > s_frame {
            buf.read_stereo_range_readonly(s_frame, target_end)?
        } else {
            Vec::new()
        };
        buf.cancelled.store(true, Ordering::Release);
        if pcm.len() < sr as usize {
            anyhow::bail!(
                "{}",
                rc_net::loc(
                    "Could not fetch audio snippet for track",
                    "Не удалось получить аудиофрагмент трека",
                )
            );
        }
        Ok((sr, pcm))
    }

    pub fn net_client(&self) -> Arc<rc_net::NetClient> {
        self.api.net()
    }

    pub fn data_dir(&self) -> std::path::PathBuf {
        self.api.storage().paths().root.clone()
    }

    pub fn set_listenbrainz_token(&self, token: Option<String>) -> anyhow::Result<()> {
        let clean = token
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty());
        self.api
            .storage()
            .set_protected_json("listenbrainz_token", &clean)?;
        self.meta.write().listenbrainz_token = clean;
        Ok(())
    }

    pub fn lastfm_config(&self) -> LastFmConfig {
        self.meta.read().lastfm_cfg.clone()
    }

    pub fn set_lastfm_config(&self, cfg: LastFmConfig) -> anyhow::Result<()> {
        self.api
            .storage()
            .set_protected_json("lastfm_config_v1", &cfg)?;
        self.meta.write().lastfm_cfg = cfg;
        Ok(())
    }

    pub fn streamer_overlay_config(&self) -> StreamerOverlayConfig {
        self.meta.read().obs_cfg.clone()
    }

    pub fn set_streamer_overlay_config(&self, cfg: StreamerOverlayConfig) {
        self.meta.write().obs_cfg = cfg.clone();
        let _ = self.api.storage().set_json("streamer_obs_cfg_v1", &cfg);
        self.obs_overlay.lock().sync_config(&self.rt, &cfg);
    }

    pub fn set_obs_lyric_line(&self, track_id: u64, line: String) {
        if self.meta.read().obs_cfg.enabled {
            self.obs_overlay.lock().set_lyric_line(track_id, line);
        }
    }

    pub fn current_track_lufs(&self) -> Option<f32> {
        self.atomics.track_lufs()
    }

    /// Cycles to the next built-in EQ/DSP preset (preserving loudness normalization & crossfade settings),
    /// persists to SQLite, and returns the newly selected preset.
    pub fn cycle_dsp_preset(&self) -> DspPreset {
        const CYCLE: &[DspPreset] = &[
            DspPreset::Flat,
            DspPreset::BassBoost,
            DspPreset::UltraBass,
            DspPreset::PhonkHard,
            DspPreset::Electronic,
            DspPreset::VocalClarity,
            DspPreset::SlowedReverb,
            DspPreset::Nightcore,
            DspPreset::Muffled,
            DspPreset::Vinyl,
            DspPreset::LoFiWarm,
            DspPreset::ClubHall,
            DspPreset::NightDrive,
        ];
        let cur = self.dsp_config();
        let idx = CYCLE.iter().position(|&p| p == cur.preset).unwrap_or(0);
        let next_preset = CYCLE[(idx + 1) % CYCLE.len()];
        self.apply_dsp_preset_preserving_playback_opts(next_preset);
        next_preset
    }

    fn apply_dsp_preset_preserving_playback_opts(&self, preset: DspPreset) {
        let cur = self.dsp_config();
        let mut next = DspConfig::from_preset(preset);
        next.normalize_loudness = cur.normalize_loudness;
        next.target_lufs = cur.target_lufs;
        next.crossfade_secs = cur.crossfade_secs;
        next.skip_silence = cur.skip_silence;
        next.sweet_fades = cur.sweet_fades;
        next.wasapi_exclusive = cur.wasapi_exclusive;
        let _ = self.api.storage().set_json("dsp_config", &next);
        self.update_dsp(next);
    }

    pub fn lyrics_audio_buffer(&self, track_id: u64) -> anyhow::Result<Option<Arc<TrackAudioBuffer>>> {
        if self.current_track().is_none_or(|track| track.id != track_id) {
            anyhow::bail!("{}", rc_net::loc("Canceled", "Отменено"));
        }
        let shared = self.shared.lock();
        let Some(buffer) = shared.buffer.as_ref().filter(|_| shared.buffer_track_id == Some(track_id)) else {
            return Ok(None);
        };
        if let Some(error) = buffer.failure() {
            anyhow::bail!("{error}");
        }
        Ok(buffer.fully_loaded.load(Ordering::Acquire).then(|| buffer.clone()))
    }

    /// Monotonic generation token incremented on every track switch or new play request.
    /// All async continuations verify `gen == self.load_generation()` before mutating state.
    #[inline]
    pub fn load_generation(&self) -> u64 {
        self.load_generation.load(Ordering::Acquire)
    }

    #[inline]
    fn bump_load_generation(&self) -> u64 {
        self.load_generation.fetch_add(1, Ordering::AcqRel) + 1
    }

    pub fn is_track_unavailable(&self, track_id: u64) -> bool {
        self.meta.read().unavailable_tracks.contains(&track_id)
    }

    pub fn unavailable_track_ids(&self) -> Arc<std::collections::HashSet<u64>> {
        Arc::clone(&self.meta.read().unavailable_tracks)
    }

    pub fn set_jam_guest_locked(&self, locked: bool) {
        let was_locked = self.jam_guest_locked.swap(locked, Ordering::AcqRel);
        if locked && !was_locked {
            let mut m = self.meta.write();
            m.personal_wave = false;
            m.pending_wave_advance = false;
            m.radio_loading = false;
            m.wave_request = m.wave_request.wrapping_add(1);
            m.radio_generation = m.radio_generation.wrapping_add(1);
            drop(m);
            *self.pending_jam_wave_sync.lock() = None;
            *self.pending_jam_queue_sync.lock() = None;
        }
    }

    pub fn is_jam_guest_locked(&self) -> bool {
        self.jam_guest_locked.load(Ordering::Acquire)
    }

    /// Consumes a freshly generated My Wave track + upcoming queue so a Jam host
    /// broadcasts the entire wave batch to the room instead of only playing locally.
    pub fn take_pending_jam_wave_sync(&self) -> Option<(Track, Vec<Track>)> {
        self.pending_jam_wave_sync.lock().take()
    }

    /// Consumes an updated upcoming wave queue appended in the background so a Jam host
    /// keeps the server room queue stocked without interrupting playback.
    pub fn take_pending_jam_queue_sync(&self) -> Option<Vec<Track>> {
        self.pending_jam_queue_sync.lock().take()
    }

    pub fn set_auto_skip_errors(&self, enabled: bool) {
        self.meta.write().auto_skip_errors = enabled;
    }

    pub fn set_pause_on_device_disconnect(&self, enabled: bool) {
        self.meta.write().pause_on_device_disconnect = enabled;
    }

    pub fn device_status(&self) -> AudioDeviceStatus {
        self.device_watch_rx.borrow().clone()
    }

    pub fn radio_generation(&self) -> u64 {
        self.meta.read().radio_generation
    }

    /// Retries loading the currently selected track from scratch (or current position).
    pub fn retry_current_track(self: &Arc<Self>) {
        if self.is_jam_guest_locked() {
            return;
        }
        let load = {
            let mut m = self.meta.write();
            m.consecutive_failures = 0;
            m.failed_streak_entries.clear();
            m.stream_recovery_attempts = 0;
            m.healthy_playback_ms = 0.0;
            m.error = None;
            m.wave_request = m.wave_request.wrapping_add(1);
            let t = m.queue_state.current_track().cloned();
            t.map(|track| {
                m.state = PlayState::Loading;
                let load_gen = self.bump_load_generation();
                (track, load_gen)
            })
        };
        if let Some((tr, load_gen)) = load {
            self.start_loading_track_for_gen(tr, None, load_gen, None);
        }
    }

    pub fn persist_session_now(&self) {
        let m = self.meta.read();
        let cur_track_id = m.queue_state.current_track().map(|t| t.id);
        let cur_gen = self.load_generation.load(Ordering::Acquire);
        let (buf, buf_matches_current) = {
            let s = self.shared.lock();
            let matches = s.buffer_track_id.is_some()
                && s.buffer_track_id == cur_track_id
                && s.buffer_gen == Some(cur_gen);
            (s.buffer.clone(), matches)
        };
        let pos_secs = if buf_matches_current {
            buf.as_ref()
                .map(|b| self.atomics.playhead() / b.sample_rate as f64)
                .unwrap_or(0.0)
        } else {
            m.pending_restore_pos_secs.unwrap_or(0.0)
        };
        let q_idx = m.queue_state.current_index();
        let window_start = q_idx.saturating_sub(32);
        let session = PersistedSession {
            volume: self.atomics.volume(),
            muted: self.atomics.muted.load(Ordering::Relaxed),
            shuffle: m.queue_state.shuffle,
            repeat: m.repeat,
            queue: m
                .queue_state
                .tracks_slice()
                .iter()
                .skip(window_start)
                .take(100)
                .cloned()
                .collect(),
            queue_index: q_idx.saturating_sub(window_start),
            position_secs: pos_secs,
        };
        let _ = self.storage_writes.send(PlaybackWrite::Session(session));
    }

    pub fn flush_playback_storage(&self) {
        self.finish_listening();
        self.persist_session_now();
        let (done, wait) = mpsc::channel();
        if self.storage_writes.send(PlaybackWrite::Flush(done)).is_ok() {
            let _ = wait.recv_timeout(Duration::from_secs(2));
        }
    }

    fn finish_listening(&self) {
        let mut m = self.meta.write();
        if let Some(track) = m.tracked_track.take() {
            let pending = self.atomics.rendered_micros.swap(0, Ordering::AcqRel) / 1000;
            let listened_ms = m.tracked_listened_ms as u64 + pending;
            let started_at = m.tracked_started_at;
            let origin = m.tracked_origin.take();
            if listened_ms >= 1_000 {
                let _ = self.storage_writes.send(PlaybackWrite::PlayCheckpoint {
                    started_at,
                    track,
                    listened_ms,
                    origin,
                });
            }
        }
        m.tracked_started_at = 0;
        m.tracked_origin = None;
        m.tracked_flushed_ms = 0.0;
        m.tracked_listened_ms = 0.0;
        m.tracked_recorded = false;
    }

    pub fn seek_seconds(&self, target_secs: f64) {
        if self.is_jam_guest_locked() {
            return;
        }
        self.seek_seconds_inner(target_secs);
    }

    /// Seeks playback strictly for authoritative Jam guest synchronization,
    /// bypassing `jam_guest_locked`.
    pub fn jam_remote_seek_seconds(&self, target_secs: f64) {
        self.seek_seconds_inner(target_secs);
    }

    fn seek_seconds_inner(&self, target_secs: f64) {
        if !target_secs.is_finite() {
            return;
        }
        let mut shared = self.shared.lock();
        let buf_opt = shared.buffer.clone();
        if let Some(buf) = buf_opt {
            let sr = buf.sample_rate as f64;
            let dur = buf.duration_secs().max(1.0);
            let clamped_secs = target_secs.clamp(0.0, (dur - 0.1).max(0.0));
            let target_frame = (clamped_secs * sr).round() as usize;
            // Clear any active crossfade target so stale tail buffers never bleed into the seek position.
            shared.mix_next = None;
            // Instant random-access HLS seek: wake background downloader for this exact frame!
            buf.request_seek_frame(target_frame);
            self.atomics.finished_mix_micros.store(0, Ordering::Release);
            self.atomics.finished_mix_track.store(0, Ordering::Release);
            self.atomics.crossfade_live_progress_bits.store(0f32.to_bits(), Ordering::Relaxed);
            self.atomics.crossfade_live_target_id.store(0, Ordering::Relaxed);
            self.atomics.finished_track_id.store(0, Ordering::Release);
            self.atomics.finished_playhead.store(u64::MAX, Ordering::Release);
            self.atomics.seeking.store(true, Ordering::Release);
            self.atomics.output_latency_micros.store(0, Ordering::Release);
            self.atomics.set_playhead(target_frame as f64);
            drop(shared);
            // Release orphaned prebuffer when seeking back well before track end so crossfade
            // can re-arm later and we don't keep an extra 8 MiB PCM buffer + cache thread resident.
            if (dur - clamped_secs) > 16.0 {
                let stale_pre = self.prebuffer.lock().take();
                if let Some((_, pbuf, pcancel)) = stale_pre {
                    pcancel.store(true, Ordering::Release);
                    pbuf.cancelled.store(true, Ordering::Release);
                    self.rt.spawn_blocking(move || drop(pbuf));
                }
            }
            let playing = self.atomics.is_playing.load(Ordering::Relaxed);
            if let Some(tr) = self.current_track() {
                self.update_discord_track(&tr, playing, clamped_secs);
            }
        } else {
            // No audio buffer loaded yet (restored session before Play, or mid-load):
            // update the pending restore position so UI, session storage, and upcoming Play honor it.
            drop(shared);
            let updated = {
                let mut m = self.meta.write();
                m.queue_state.current_track().cloned().map(|tr| {
                    let dur = tr.duration_ms() as f64 / 1000.0;
                    let clamped_secs = if dur > 0.1 {
                        target_secs.clamp(0.0, (dur - 0.1).max(0.0))
                    } else {
                        target_secs.max(0.0)
                    };
                    m.pending_restore_pos_secs = Some(clamped_secs);
                    (tr, clamped_secs)
                })
            };
            if let Some((tr, clamped_secs)) = updated {
                self.persist_session_now();
                let playing = self.atomics.is_playing.load(Ordering::Relaxed);
                self.update_discord_track(&tr, playing, clamped_secs);
                self.wake_ui();
            }
        }
    }

    pub fn seek_fraction(&self, frac: f32) {
        if self.is_jam_guest_locked() {
            return;
        }
        let f = frac.clamp(0.0, 0.999) as f64;
        let buf_dur = self
            .shared
            .lock()
            .buffer
            .as_ref()
            .map(|b| b.duration_secs())
            .unwrap_or(0.0);
        let dur = if buf_dur > 0.1 {
            buf_dur
        } else {
            self.meta
                .read()
                .queue_state
                .current_track()
                .map(|t| t.duration_ms() as f64 / 1000.0)
                .unwrap_or(0.0)
        };
        if dur > 0.1 {
            self.seek_seconds_inner(dur * f);
        }
    }

    pub fn attach_windows_smtc(&self, hwnd_raw: isize) {
        let (tx, rx) = mpsc::channel();
        *self.smtc.lock() = WindowsSmtc::attach(hwnd_raw, tx);
        *self.smtc_rx.lock() = Some(rx);
    }

    pub fn set_discord_enabled(&self, enabled: bool) {
        self.meta.write().discord_enabled = enabled;
        self.discord.set_enabled(enabled);
        if enabled {
            self.refresh_discord_activity();
        }
    }

    pub fn set_discord_config(&self, config: DiscordRpcConfig) {
        self.discord.set_config(config);
        self.refresh_discord_activity();
    }

    pub fn set_discord_context_title(&self, title: Option<String>) {
        self.discord.set_context_title(title);
        self.refresh_discord_activity();
    }

    pub fn set_discord_jam(&self, jam: Option<DiscordJamContext>) {
        self.discord.set_jam_context(jam);
        self.refresh_discord_activity();
    }

    pub fn set_discord_activity_label(&self, label: Option<String>) {
        self.discord.set_activity_label(label);
        self.refresh_discord_activity();
    }

    pub fn discord_status(&self) -> DiscordStatus {
        self.discord.status()
    }

    pub fn take_discord_join_requests(&self) -> Vec<String> {
        self.discord.take_join_requests()
    }

    fn update_discord_track(&self, track: &Track, is_playing: bool, position_secs: f64) {
        let speed = clamp_speed(self.shared.lock().dsp_cfg.speed);
        self.discord
            .update_track(track, is_playing, position_secs, speed);
    }

    fn refresh_discord_activity(&self) {
        let snapshot = self.snapshot();
        if let Some(track) = snapshot.current_track {
            self.update_discord_track(&track, snapshot.state.is_active(), snapshot.position_secs);
        } else {
            self.discord.update_idle();
        }
    }

    /// Обрабатывает события аудиодвижка (вызывается фоновым потоком даже при скрытом окне и безопасно из UI):
    /// SMTC, предзагрузка следующего трека (gapless), автопереход + Auto-Radio, статистика и автосохранение.
    pub fn poll_events(self: &Arc<Self>) {
        let Some(_poll_guard) = self.events_lock.try_lock() else {
            return;
        };
        // 1. Клавиши Windows SMTC
        let pending_keys: Vec<MediaKeyEvent> = {
            let guard = self.smtc_rx.lock();
            if let Some(ref rx) = *guard {
                rx.try_iter().collect()
            } else {
                Vec::new()
            }
        };
        for key in pending_keys {
            match key {
                MediaKeyEvent::Play => self.play(),
                MediaKeyEvent::Pause => self.pause(),
                MediaKeyEvent::TogglePlayPause => self.toggle_play_pause(),
                MediaKeyEvent::Next => self.next_track(),
                MediaKeyEvent::Previous => self.prev_track(),
                MediaKeyEvent::Stop => self.pause(),
            }
        }

        // 1b. Local HTTP/JSON Control API commands (127.0.0.1)
        let obs_cmds = self.obs_overlay.lock().drain_commands();
        for cmd in obs_cmds {
            match cmd {
                ObsControlCommand::Play => self.play(),
                ObsControlCommand::Pause => self.pause(),
                ObsControlCommand::Toggle => self.toggle_play_pause(),
                ObsControlCommand::Next => self.next_track(),
                ObsControlCommand::Prev => self.prev_track(),
                ObsControlCommand::SetVolume(v) => self.set_volume(v),
                ObsControlCommand::Seek(secs) => self.seek_seconds(secs),
                ObsControlCommand::SetEqPreset(preset_name) => match preset_name.as_deref() {
                    Some(name) => {
                        let low = name.trim().to_ascii_lowercase();
                        let picked = match low.as_str() {
                            "flat" => Some(DspPreset::Flat),
                            "bassboost" | "bass" => Some(DspPreset::BassBoost),
                            "ultrabass" => Some(DspPreset::UltraBass),
                            "phonk" | "phonkhard" => Some(DspPreset::PhonkHard),
                            "electronic" => Some(DspPreset::Electronic),
                            "vocal" | "vocalclarity" => Some(DspPreset::VocalClarity),
                            "slowed" | "slowedreverb" => Some(DspPreset::SlowedReverb),
                            "nightcore" => Some(DspPreset::Nightcore),
                            "muffled" | "wall" => Some(DspPreset::Muffled),
                            "vinyl" => Some(DspPreset::Vinyl),
                            "lofi" | "lofiwarm" => Some(DspPreset::LoFiWarm),
                            "club" | "clubhall" => Some(DspPreset::ClubHall),
                            "nightdrive" => Some(DspPreset::NightDrive),
                            _ => None,
                        };
                        if let Some(p) = picked {
                            self.apply_dsp_preset_preserving_playback_opts(p);
                        } else {
                            let _ = self.cycle_dsp_preset();
                        }
                    }
                    None => {
                        let _ = self.cycle_dsp_preset();
                    }
                },
            }
        }

        // 2. Check audio output device disconnect (e.g. unplugged headphones -> auto-pause if configured)
        let mut trigger_device_pause = false;
        {
            let dev_st = self.device_watch_rx.borrow().clone();
            let mut m = self.meta.write();
            if dev_st.disconnected_event_seq > m.last_device_disconnect_seq {
                m.last_device_disconnect_seq = dev_st.disconnected_event_seq;
                if m.pause_on_device_disconnect
                    && (self.atomics.is_playing.load(Ordering::Relaxed)
                        || matches!(m.state, PlayState::Playing | PlayState::Loading))
                {
                    trigger_device_pause = true;
                }
            }
        }
        if trigger_device_pause {
            self.pause();
            self.wake_ui();
        }

        // 3. Play history (>= 30s) + periodic session persistence
        self.schedule_smart_mix_analysis();
        let is_actively_playing = self.atomics.is_playing.load(Ordering::Relaxed);
        let mut need_persist = false;
        {
            let mut m = self.meta.write();
            let rendered_ms =
                self.atomics.rendered_micros.swap(0, Ordering::AcqRel) as f64 / 1000.0;
            if rendered_ms > 50.0 {
                if m.consecutive_failures > 0 {
                    m.consecutive_failures = 0;
                    m.failed_streak_entries.clear();
                }
                if m.state == PlayState::Playing {
                    m.healthy_playback_ms += rendered_ms;
                    if m.healthy_playback_ms >= 5_000.0 {
                        m.stream_recovery_attempts = 0;
                    }
                }
            }
            let cur_track = m.queue_state.current_track().cloned();
            if let Some(tr) = cur_track {
                if rendered_ms > 50.0 {
                    m.clear_track_unavailable(tr.id);
                }
                if m.tracked_track.is_none() && is_actively_playing && m.state == PlayState::Playing
                {
                    m.tracked_track = Some(tr.clone());
                    m.tracked_started_at = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_secs() as i64)
                        .unwrap_or(0);
                    m.tracked_origin = m.queue_state.current_source().map(str::to_string);
                    m.tracked_flushed_ms = 0.0;
                }
                m.tracked_listened_ms += rendered_ms;
                // Periodically checkpoint active playback every 30s so admin panel and local stats
                // advance smoothly even during long tracks or continuous mixes.
                if m.tracked_started_at > 0
                    && m.tracked_listened_ms - m.tracked_flushed_ms >= 30_000.0
                    && let Some(active_tr) = m.tracked_track.clone()
                {
                    let started_at = m.tracked_started_at;
                    let listened_ms = m.tracked_listened_ms as u64;
                    let origin = m.tracked_origin.clone();
                    m.tracked_flushed_ms = m.tracked_listened_ms;
                    let _ = self.storage_writes.send(PlaybackWrite::PlayCheckpoint {
                        started_at,
                        track: active_tr,
                        listened_ms,
                        origin,
                    });
                }
                if !m.tracked_recorded && m.tracked_listened_ms >= 30_000.0 {
                    m.tracked_recorded = true;
                    if let Some(ref lb_tok) = m.listenbrainz_token {
                        let net = self.api.net();
                        let tok = lb_tok.clone();
                        let tr_c = tr.clone();
                        self.rt.spawn(async move {
                            let _ = submit_listenbrainz_scrobble(&net, &tok, &tr_c).await;
                        });
                    }
                    if m.lastfm_cfg.is_ready() {
                        let net = self.api.net();
                        let lfm = m.lastfm_cfg.clone();
                        let tr_c = tr.clone();
                        let ts = std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .map(|d| d.as_secs())
                            .unwrap_or(0);
                        self.rt.spawn(async move {
                            match submit_lastfm_scrobble(&net, &lfm, &tr_c, ts).await {
                                Ok(crate::lastfm::LastFmOutcome::Accepted) => {}
                                Ok(other) => {
                                    tracing::warn!("Last.fm scrobble non-accepted: {other:?}");
                                }
                                Err(err) => {
                                    tracing::warn!("Last.fm scrobble failed: {err}");
                                }
                            }
                        });
                    }
                }
            }
            if m.obs_cfg.enabled {
                let dur = m
                    .queue_state
                    .current_track()
                    .map(|t| t.duration_ms() as f64 / 1000.0)
                    .unwrap_or(0.0);
                let (pos_s, eq_preset_title) = {
                    let s = self.shared.lock();
                    let sr = s
                        .buffer
                        .as_ref()
                        .map(|b| b.sample_rate as f64)
                        .unwrap_or(44100.0);
                    (self.atomics.playhead() / sr, s.dsp_cfg.preset.title().to_string())
                };
                let cur_tr = m.queue_state.current_track();
                let rep_str = match m.repeat {
                    RepeatMode::Off => "off",
                    RepeatMode::All => "all",
                    RepeatMode::One => "one",
                };
                self.obs_overlay.lock().update_state(ObsNowPlaying {
                    track_id: cur_tr.map(|t| t.id).unwrap_or(0),
                    playing: is_actively_playing,
                    title: cur_tr.map(|t| t.title.clone()).unwrap_or_default(),
                    artist: cur_tr
                        .map(|t| t.user.display_name().to_string())
                        .unwrap_or_default(),
                    artwork_url: cur_tr
                        .and_then(|t| t.best_artwork_url())
                        .unwrap_or_default(),
                    position_secs: pos_s,
                    duration_secs: dur,
                    progress: if dur > 0.5 {
                        (pos_s / dur).clamp(0.0, 1.0) as f32
                    } else {
                        0.0
                    },
                    volume: self.atomics.volume(),
                    muted: self.atomics.muted.load(Ordering::Relaxed),
                    shuffle: m.queue_state.shuffle,
                    repeat: rep_str.to_string(),
                    eq_preset: eq_preset_title,
                    loudness_lufs: self.atomics.track_lufs(),
                    lyric_line: String::new(),
                });
            }
            if m.volume_changed_at
                .is_some_and(|change| change.elapsed() >= Duration::from_millis(400))
            {
                m.volume_changed_at = None;
                need_persist = true;
            }
            if is_actively_playing && m.last_session_save.elapsed() >= Duration::from_secs(12) {
                m.last_session_save = Instant::now();
                need_persist = true;
            }
        }
        if need_persist {
            self.persist_session_now();
        }

        // Keep the active buffer, its playhead and the current track paired while
        // publishing measurements or a stream error.
        let Some(current_load) = self.current_cancel.try_lock() else {
            return;
        };
        let cur_gen = self.load_generation.load(Ordering::Acquire);
        let (active_buffer, buf_track_id, buf_gen) = {
            let s = self.shared.lock();
            (s.buffer.clone(), s.buffer_track_id, s.buffer_gen)
        };
        let buffer_is_current = buf_gen == Some(cur_gen);
        if buffer_is_current
            && let Some(ref buffer) = active_buffer
            && let Some((lufs, peak)) = buffer.measured_lufs()
        {
            if self.atomics.track_lufs().is_none() || buffer.fully_loaded.load(Ordering::Acquire) {
                self.atomics.set_track_lufs(Some(lufs));
            }
            if buffer.fully_loaded.load(Ordering::Acquire) {
                let mut m = self.meta.write();
                let cur_tid = m.queue_state.current_track().map_or(0, |t| t.id);
                if m.state != PlayState::Loading
                    && self.load_generation.load(Ordering::Acquire) == cur_gen
                    && cur_tid != 0
                    && buf_track_id == Some(cur_tid)
                    && m.last_saved_lufs_track_id != cur_tid
                {
                    m.last_saved_lufs_track_id = cur_tid;
                    {
                        let mut cache = self.loudness_cache.write();
                        Self::loudness_cache_put(&mut cache, cur_tid, Some(lufs));
                    }
                    let st = self.api.storage();
                    let net_for_intel = self.api.net();
                    let buf_for_prof = active_buffer.clone();
                    self.rt.spawn_blocking(move || {
                        let _ = st.set_track_loudness(
                            cur_tid,
                            rc_core::TrackLoudness {
                                integrated_lufs: lufs,
                                true_peak_db: peak,
                            },
                        );
                        if let Some(ref b) = buf_for_prof
                            && let Some(prof) = compute_track_audio_profile(b, lufs, peak)
                        {
                            let _ = st.set_track_audio_profile(cur_tid, prof);
                            if let Some(tok) = st.load_oauth_token()
                                && let Some(base_url) = rc_core::api_base_url_from_ws_url(
                                    &rc_core::default_jam_ws_url(),
                                )
                            {
                                let client = rc_core::CloudSyncClient::new(net_for_intel);
                                if let Ok(rt) = tokio::runtime::Handle::try_current() {
                                    rt.spawn(async move {
                                        let _ = client
                                            .submit_audio_profile(&base_url, &tok, cur_tid, prof)
                                            .await;
                                    });
                                }
                            }
                        }
                    });
                }
            }
        }
        let playhead = self.atomics.playhead();
        if buffer_is_current
            && let Some(buffer) = active_buffer
            && let Some(error) = buffer.failure()
            && (playhead + 2.0 >= buffer.total_frames() as f64
                || !buffer.has_frame(playhead as usize))
        {
            let mut meta = self.meta.write();
            if self.load_generation.load(Ordering::Acquire) == cur_gen
                && meta.queue_state.current_track().map(|t| t.id) == buf_track_id
                && matches!(meta.state, PlayState::Playing | PlayState::Paused)
            {
                let dev_health = self.device_watch_rx.borrow().health.clone();
                let is_transient = is_transient_stream_error(&error);
                let is_permanent = crate::queue::is_permanent_unavailable_error(&error);
                let failure_kind = if matches!(
                    dev_health,
                    AudioDeviceHealth::NoOutputDevice | AudioDeviceHealth::StreamError(_)
                ) {
                    crate::queue::RecoveryFailureKind::AudioDeviceUnavailable
                } else if is_transient {
                    crate::queue::RecoveryFailureKind::NetworkDown
                } else {
                    crate::queue::classify_playback_error(&error)
                };
                if let Some(eid) = meta.queue_state.current_entry_id() {
                    meta.failed_streak_entries.insert(eid);
                }
                let failed_track_id = meta.queue_state.current_track().map(|t| t.id).unwrap_or(0);
                let is_local = meta
                    .queue_state
                    .current_track()
                    .is_none_or(|t| t.is_local());
                let can_retry = current_load.is_some()
                    && !is_local
                    && !is_permanent
                    && meta.stream_recovery_attempts < MAX_STREAM_RECOVERY_RETRIES
                    && meta.state == PlayState::Playing
                    && failure_kind != crate::queue::RecoveryFailureKind::AudioDeviceUnavailable;
                if can_retry {
                    let track = meta.queue_state.current_track().cloned().unwrap();
                    let position = (playhead / buffer.sample_rate as f64).max(0.0);
                    let attempt = meta.stream_recovery_attempts + 1;
                    meta.stream_recovery_attempts = attempt;
                    meta.healthy_playback_ms = 0.0;
                    meta.state = PlayState::Loading;
                    drop(meta);
                    let generation = current_load.as_ref().cloned();
                    drop(current_load);
                    let delay = stream_recovery_backoff(attempt, is_transient);
                    self.start_loading_track_for_gen_delayed(
                        track,
                        Some(position),
                        cur_gen,
                        generation,
                        attempt,
                        delay,
                    );
                    self.wake_ui();
                    return;
                }
                let has_next = meta.queue_state.can_advance_available(
                    meta.personal_wave,
                    meta.repeat == RepeatMode::All,
                    &meta.unavailable_tracks,
                );
                let action = crate::queue::decide_playback_recovery(
                    crate::queue::RecoveryPolicyInput {
                        failure_kind,
                        already_retried_current: true,
                        auto_skip_enabled: meta.auto_skip_errors && meta.state == PlayState::Playing,
                        consecutive_failures: meta.consecutive_failures,
                        queue_len: meta.queue_state.len(),
                        failed_unique_in_streak: meta.failed_streak_entries.len(),
                        has_next_track: has_next,
                    },
                );
                match action {
                    crate::queue::RecoveryAction::SkipNext => {
                        if failure_kind == crate::queue::RecoveryFailureKind::SingleTrack {
                            meta.mark_track_unavailable(failed_track_id);
                        }
                        meta.consecutive_failures = meta.consecutive_failures.saturating_add(1);
                        meta.stream_recovery_attempts = 0;
                        meta.healthy_playback_ms = 0.0;
                        drop(meta);
                        drop(current_load);
                        self.advance_next_skipping_unavailable();
                        self.wake_ui();
                        return;
                    }
                    crate::queue::RecoveryAction::PreservePositionAndStop { reason } => {
                        self.atomics.is_playing.store(false, Ordering::Release);
                        self.atomics.buffering.store(false, Ordering::Release);
                        meta.state = PlayState::Error;
                        meta.error = Some(format!("{reason} ({error})"));
                        drop(meta);
                        self.smtc.lock().set_status(false);
                        self.discord.clear_activity();
                        self.wake_ui();
                        return;
                    }
                    crate::queue::RecoveryAction::StopWithDiagnostics { reason } => {
                        if failure_kind == crate::queue::RecoveryFailureKind::SingleTrack {
                            meta.mark_track_unavailable(failed_track_id);
                        }
                        self.atomics.is_playing.store(false, Ordering::Release);
                        self.atomics.buffering.store(false, Ordering::Release);
                        meta.state = PlayState::Error;
                        meta.error = Some(format!("{reason} ({error})"));
                        drop(meta);
                        self.smtc.lock().set_status(false);
                        self.discord.clear_activity();
                        self.wake_ui();
                        return;
                    }
                    crate::queue::RecoveryAction::RetryCurrent => {
                        if failure_kind == crate::queue::RecoveryFailureKind::SingleTrack {
                            meta.mark_track_unavailable(failed_track_id);
                        }
                        self.atomics.is_playing.store(false, Ordering::Release);
                        self.atomics.buffering.store(false, Ordering::Release);
                        meta.state = PlayState::Error;
                        meta.error = Some(error);
                        drop(meta);
                        self.smtc.lock().set_status(false);
                        self.discord.clear_activity();
                        self.wake_ui();
                        return;
                    }
                }
            }
        }
        drop(current_load);

        // 4. Gapless pre-buffering of the next track ~12s before end
        if is_actively_playing && !self.is_jam_guest_locked() {
            self.maybe_prebuffer_next();
        }

        // 5. Auto-advance on track finish (+ Auto-Radio)
        let finished = self
            .atomics
            .finished_playhead
            .swap(u64::MAX, Ordering::AcqRel);
        let finished_gen = self.atomics.finished_load_gen.load(Ordering::Acquire);
        let finished_tid = self.atomics.finished_track_id.swap(0, Ordering::AcqRel);
        let active_gen = self.load_generation.load(Ordering::Acquire);
        let active_tid = self.meta.read().queue_state.current_track().map(|t| t.id);
        if finished != u64::MAX
            && finished_gen == active_gen
            && (finished_tid == 0 || active_tid == Some(finished_tid))
            && finished == self.atomics.playhead_frames_bits.load(Ordering::Acquire)
        {
            self.atomics.is_playing.store(false, Ordering::Release);
            self.finish_listening();

            // Guests in a Jam room never auto-advance, repeat, or trigger Auto-Radio on EOF;
            // only the host initiates `advance_queue`.
            if self.jam_guest_locked.load(Ordering::Acquire) {
                self.meta.write().state = PlayState::Finished;
                self.smtc.lock().set_status(false);
                self.wake_ui();
                return;
            }

            let repeat = self.meta.read().repeat;
            match repeat {
                RepeatMode::One => {
                    self.seek_seconds(0.0);
                    self.play();
                    self.wake_ui();
                }
                RepeatMode::All | RepeatMode::Off => {
                    let (can_next, radio_seed, wait_wave_append) = {
                        let mut m = self.meta.write();
                        let next_ok = m.queue_state.can_advance_available(
                            m.personal_wave,
                            repeat == RepeatMode::All,
                            &m.unavailable_tracks,
                        );
                        let seed =
                            if !next_ok && (m.auto_radio || m.personal_wave) && !m.radio_loading {
                                m.queue_state.current_track().cloned()
                            } else {
                                None
                            };
                        let wait_wave_append = !next_ok && m.personal_wave && m.radio_loading;
                        if wait_wave_append {
                            m.pending_wave_advance = true;
                            m.state = PlayState::Loading;
                        }
                        (next_ok, seed, wait_wave_append)
                    };
                    if can_next {
                        let next_id = self.atomics.finished_mix_track.load(Ordering::Acquire);
                        let heard = self.atomics.finished_mix_micros.load(Ordering::Acquire) as f64
                            / 1_000_000.0;
                        self.advance_next((heard > 0.0).then_some((next_id, heard)));
                        self.wake_ui();
                    } else if wait_wave_append {
                        self.wake_ui();
                    } else if let Some(seed_track) = radio_seed {
                        if seed_track.is_local() {
                            self.meta.write().state = PlayState::Finished;
                            self.smtc.lock().set_status(false);
                            self.wake_ui();
                            return;
                        }
                        if self.meta.read().personal_wave {
                            self.refill_wave(Some(seed_track.id), false);
                            self.wake_ui();
                            return;
                        }
                        let (request, expected_gen) = {
                            let mut m = self.meta.write();
                            m.radio_loading = true;
                            (m.wave_request, self.load_generation.load(Ordering::Acquire))
                        };
                        let eng = self.clone();
                        let api = self.api.clone();
                        let session = api.session_generation();
                        self.rt.spawn(async move {
                            let res = api.get_related_tracks(seed_track.id, 15).await;
                            let next_to_play = {
                                let mut m = eng.meta.write();
                                if m.wave_request != request
                                    || eng.load_generation.load(Ordering::Acquire) != expected_gen
                                {
                                    return;
                                }
                                if api.session_generation() != session
                                    || eng.jam_guest_locked.load(Ordering::Acquire)
                                {
                                    m.radio_loading = false;
                                    return;
                                }
                                m.radio_loading = false;
                                let user_paused = m.state == PlayState::Paused;
                                match res {
                                    Ok(rel) if !rel.is_empty() => {
                                        let existing: std::collections::HashSet<u64> =
                                            m.queue_state.tracks_slice().iter().map(|t| t.id).collect();
                                        let fresh: Vec<Track> = rel
                                            .into_iter()
                                            .filter(|t| !existing.contains(&t.id))
                                            .collect();
                                        if fresh.is_empty() {
                                            m.state = PlayState::Paused;
                                            None
                                        } else {
                                            let next_idx = m.queue_state.len();
                                            m.queue_state.extend_end(fresh);
                                            if user_paused {
                                                // User explicitly paused while radio was loading: keep tracks queued without resuming audio!
                                                m.queue_state.trim_front(150);
                                                None
                                            } else {
                                                m.state = PlayState::Loading;
                                                let picked = m.queue_state
                                                    .jump_to(next_idx)
                                                    .map(|tr| (tr, eng.bump_load_generation()));
                                                m.queue_state.trim_front(150);
                                                picked
                                            }
                                        }
                                    }
                                    _ => {
                                        m.state = PlayState::Paused;
                                        None
                                    }
                                }
                            };
                            if let Some((tr, load_gen)) = next_to_play {
                                eng.persist_session_now();
                                eng.start_loading_track_for_gen(tr, None, load_gen, None);
                            } else {
                                eng.smtc.lock().set_status(false);
                                eng.refresh_discord_activity();
                            }
                        });
                    } else {
                        self.meta.write().state = PlayState::Finished;
                        self.smtc.lock().set_status(false);
                        self.discord.clear_activity();
                    }
                }
            }
        }
    }

    fn maybe_prebuffer_next(self: &Arc<Self>) {
        let buf_opt = self.shared.lock().buffer.clone();
        let Some(buf) = buf_opt else {
            return;
        };
        let pos = self.atomics.playhead() / buf.sample_rate as f64;
        let dur = buf.duration_secs();
        if dur < 4.0 {
            return;
        }
        let next_track = {
            let m = self.meta.read();
            if m.repeat == RepeatMode::One {
                None
            } else {
                m.queue_state
                    .peek_next_available_index(
                        m.personal_wave,
                        m.repeat == RepeatMode::All,
                        &m.unavailable_tracks,
                    )
                    .and_then(|idx| m.queue_state.get(idx).cloned())
            }
        };
        let Some(next) = next_track else {
            self.cancel_pending_prebuffer();
            self.shared.lock().mix_next = None;
            return;
        };
        let expected_gen = self.load_generation.load(Ordering::Acquire);
        // Lightweight stream URL prefetch runs early as soon as the current track plays, so
        // manual Next/skip feels instant even before the last-14s full PCM prebuffer window.
        if !next.is_local() && !next.is_geo_blocked() {
            let should_prefetch_url = {
                let mut st = self.prefetched_url_state.lock();
                if *st != (expected_gen, next.id) {
                    *st = (expected_gen, next.id);
                    true
                } else {
                    false
                }
            };
            if should_prefetch_url {
                let api_pf = self.api.clone();
                let next_pf = next.clone();
                let data_saver = api_pf.net().config().data_saver_mode;
                self.rt.spawn(async move {
                    api_pf.prefetch_stream_candidates(&next_pf, data_saver).await;
                });
            }
        }
        if (dur - pos) > (dur * 0.5).min(14.0) {
            return;
        }
        if self
            .prebuffer
            .lock()
            .as_ref()
            .is_some_and(|(id, _, _)| *id == next.id)
        {
            return;
        }
        if *self.prebuffer_failed.lock() == Some(next.id) {
            return;
        }
        self.shared.lock().mix_next = None;
        let cancel = Arc::new(AtomicBool::new(false));
        {
            let mut in_flight = self.prebuffer_in_flight.lock();
            if in_flight.as_ref().is_some_and(|(id, _)| *id == next.id) {
                return;
            }
            if let Some((_, previous)) = in_flight.replace((next.id, cancel.clone())) {
                previous.store(true, Ordering::Release);
            }
        }

        let eng = self.clone();
        let api = self.api.clone();
        let track_id = next.id;
        let cancel_c = cancel.clone();
        self.rt.spawn(async move {
            let result = start_streaming_track(api, next, cancel_c.clone()).await;
            let mut in_flight = eng.prebuffer_in_flight.lock();
            let stale = !in_flight
                .as_ref()
                .is_some_and(|(_, active)| Arc::ptr_eq(active, &cancel_c))
                || eng.load_generation.load(Ordering::Acquire) != expected_gen
                || cancel_c.load(Ordering::Acquire);
            if stale {
                if let Ok(pb) = result {
                    pb.cancelled.store(true, Ordering::Release);
                }
                return;
            }
            *in_flight = None;
            if let Ok(pb) = result {
                let mut slot = eng.prebuffer.lock();
                eng.shared.lock().mix_next = Some((track_id, pb.clone()));
                if eng.atomics.smart_mix.load(Ordering::Relaxed) && pb.begin_smart_intro_analysis() {
                    let pb_c = pb.clone();
                    eng.rt.spawn_blocking(move || {
                        let in_ms = pb_c.compute_smart_intro_ms();
                        pb_c.smart_mix_intro_ms.store(in_ms, Ordering::Release);
                    });
                }
                if let Some((_, old_b, old_c)) = slot.replace((track_id, pb, cancel)) {
                    old_c.store(true, Ordering::Release);
                    old_b.cancelled.store(true, Ordering::Release);
                }
            } else {
                *eng.prebuffer_failed.lock() = Some(track_id);
            }
        });
    }

    fn cancel_pending_prebuffer(&self) {
        if let Some((_, cancel)) = self.prebuffer_in_flight.lock().take() {
            cancel.store(true, Ordering::Release);
        }
    }

    pub fn play_queue(self: &Arc<Self>, queue: Vec<Track>, start_index: usize) {
        self.play_queue_from(queue, start_index, None);
    }

    pub fn play_queue_from(
        self: &Arc<Self>,
        queue: Vec<Track>,
        start_index: usize,
        origin: Option<String>,
    ) {
        if self.is_jam_guest_locked() || queue.is_empty() {
            return;
        }
        let idx = start_index.min(queue.len() - 1);
        let track = queue[idx].clone();
        let load_gen = {
            let mut m = self.meta.write();
            m.personal_wave = false;
            m.pending_wave_advance = false;
            m.radio_loading = false;
            m.wave_request = m.wave_request.wrapping_add(1);
            m.radio_generation = m.radio_generation.wrapping_add(1);
            m.queue_state.replace_all_with_source(queue, idx, origin);
            m.state = PlayState::Loading;
            m.error = None;
            m.consecutive_failures = 0;
            m.failed_streak_entries.clear();
            m.pending_restore_pos_secs = None;
            self.bump_load_generation()
        };
        self.persist_session_now();
        self.start_loading_track_for_gen(track, None, load_gen, None);
    }

    pub fn start_personal_wave(self: &Arc<Self>, seed: Option<u64>) {
        if self.is_jam_guest_locked() {
            return;
        }
        self.refill_wave(seed, true);
    }

    pub fn wave_filter(&self) -> rc_core::WaveFilter {
        self.meta.read().wave_filter
    }

    pub fn set_wave_filter(self: &Arc<Self>, filter: rc_core::WaveFilter) {
        let should_refresh = {
            let mut m = self.meta.write();
            if m.wave_filter == filter {
                return;
            }
            m.wave_filter = filter;
            m.personal_wave && !self.is_jam_guest_locked()
        };
        let _ = self.api.storage().set_json("wave_filter_v1", &filter);
        if should_refresh {
            // Re-seed cleanly for the new mood/language/character instead of anchoring on the old track.
            self.refill_wave(None, true);
        }
    }

    fn record_wave_artist_skip(&self, artist_id: u64, artist_name: Option<&str>, weight: u32) {
        let delta = weight.max(1);
        if artist_id != 0 {
            let mut penalties: std::collections::HashMap<u64, u32> = self
                .api
                .storage()
                .get_json("wave_skipped_artists")
                .unwrap_or_default();
            let entry = penalties.entry(artist_id).or_insert(0);
            *entry = entry.saturating_add(delta).min(8);
            if penalties.len() > 200 {
                let min_key = penalties
                    .iter()
                    .min_by_key(|(_, v)| *v)
                    .map(|(k, _)| *k);
                if let Some(k) = min_key {
                    penalties.remove(&k);
                }
            }
            let _ = self
                .api
                .storage()
                .set_json("wave_skipped_artists", &penalties);
        }
        if let Some(raw_name) = artist_name {
            let cluster = rc_core::api::normalize_wave_artist_key(raw_name);
            if cluster.len() >= 3 {
                let mut clusters: std::collections::HashMap<String, u32> = self
                    .api
                    .storage()
                    .get_json("wave_skipped_artist_clusters")
                    .unwrap_or_default();
                let entry = clusters.entry(cluster).or_insert(0);
                *entry = entry.saturating_add(delta).min(8);
                if clusters.len() > 200
                    && let Some(min_key) = clusters
                        .iter()
                        .min_by_key(|(_, v)| *v)
                        .map(|(k, _)| k.clone())
                {
                    clusters.remove(&min_key);
                }
                let _ = self
                    .api
                    .storage()
                    .set_json("wave_skipped_artist_clusters", &clusters);
            }
        }
    }

    pub fn hide_wave_track(self: &Arc<Self>, track_id: u64) {
        if self.is_jam_guest_locked() {
            return;
        }
        let (artist_id, artist_name, active_mood) = {
            let m = self.meta.read();
            let (aid, aname) = m
                .queue_state
                .current_track()
                .filter(|t| t.id == track_id)
                .map(|t| (t.user.id, Some(t.user.display_name().to_string())))
                .unwrap_or((0, None));
            (aid, aname, m.wave_filter.mood)
        };
        if let Some(mood_tag) = rc_core::mood_storage_tag(active_mood) {
            // Contextual feedback: disliking inside Sad/Calm keeps the track alive in other moods!
            let st = self.api.storage();
            let _ = st.record_track_mood_feedback(track_id, mood_tag, -2);
            if let Some(tok) = st.load_oauth_token()
                && let Some(base_url) =
                    rc_core::api_base_url_from_ws_url(&rc_core::default_jam_ws_url())
            {
                let client = rc_core::CloudSyncClient::new(self.api.net());
                let mt = mood_tag.to_string();
                self.rt.spawn(async move {
                    let _ = client
                        .submit_mood_vote(&base_url, &tok, track_id, &mt, -1)
                        .await;
                });
            }
        } else {
            let mut hidden: std::collections::HashSet<u64> = self
                .api
                .storage()
                .get_json("wave_hidden_tracks")
                .unwrap_or_default();
            hidden.insert(track_id);
            let _ = self.api.storage().set_json("wave_hidden_tracks", &hidden);
            self.record_wave_artist_skip(artist_id, artist_name.as_deref(), 2);
        }
        self.next_track();
    }

    fn refill_wave(self: &Arc<Self>, seed: Option<u64>, initial: bool) {
        if self.is_jam_guest_locked() {
            return;
        }
        let (request, mut seen, filter) = {
            let mut m = self.meta.write();
            // Always allow an explicit `initial` wave/mood switch to supersede an in-flight
            // request or background append (never silently drop the user's new mood!).
            if !initial && m.radio_loading {
                m.pending_wave_advance = true;
                m.state = PlayState::Loading;
                return;
            }
            m.radio_loading = true;
            m.personal_wave = true;
            m.pending_wave_advance = false;
            m.wave_request = m.wave_request.wrapping_add(1);
            if initial {
                m.radio_generation = m.radio_generation.wrapping_add(1);
            }
            let seen: std::collections::HashSet<u64> =
                m.queue_state.tracks_slice().iter().map(|t| t.id).collect();
            (m.wave_request, seen, m.wave_filter)
        };
        let recent_seen: Vec<u64> = self
            .api
            .storage()
            .get_json("wave_recent_seen")
            .unwrap_or_default();
        seen.extend(recent_seen.iter().copied());
        let skip_penalties: std::collections::HashMap<u64, u32> = self
            .api
            .storage()
            .get_json("wave_skipped_artists")
            .unwrap_or_default();
        let engine = self.clone();
        let session = self.api.session_generation();
        self.rt.spawn(async move {
            let result = engine
                .api
                .get_personal_wave_with_filter(seed, &seen, filter, &skip_penalties)
                .await;
            let (track, load_gen) = {
                let mut m = engine.meta.write();
                if m.wave_request != request || !m.personal_wave || m.wave_filter != filter {
                    if m.wave_request == request {
                        m.radio_loading = false;
                    }
                    return;
                }
                if engine.api.session_generation() != session {
                    m.radio_loading = false;
                    m.personal_wave = false;
                    m.state = PlayState::Paused;
                    return;
                }
                if engine.jam_guest_locked.load(Ordering::Acquire) {
                    m.radio_loading = false;
                    m.personal_wave = false;
                    return;
                }
                m.radio_loading = false;
                m.pending_wave_advance = false;
                let tracks = match result {
                    Ok(tracks) if !tracks.is_empty() => tracks,
                    _ => {
                        m.error = Some(
                            rc_net::loc(
                                "No new tracks for Wave right now. Try changing the mood or starting from another track.",
                                "Для волны сейчас нет новых треков. Попробуй изменить настроение или начать с другого трека.",
                            )
                            .into(),
                        );
                        if initial {
                            m.personal_wave = false;
                        } else {
                            m.state = PlayState::Paused;
                            engine.atomics.is_playing.store(false, Ordering::Release);
                            engine.atomics.buffering.store(false, Ordering::Release);
                            engine.wake_ui();
                        }
                        return;
                    }
                };
                // Remember delivered track IDs (capped ring of 800) so repeating waves stay fresh.
                let mut updated_seen = recent_seen;
                for t in &tracks {
                    if !updated_seen.contains(&t.id) {
                        updated_seen.push(t.id);
                    }
                }
                if updated_seen.len() > 800 {
                    let drop_n = updated_seen.len() - 800;
                    updated_seen.drain(0..drop_n);
                }
                let _ = engine
                    .api
                    .storage()
                    .set_json("wave_recent_seen", &updated_seen);
                let user_paused = !initial && m.state == PlayState::Paused;
                let wave_label = Some(
                    if seed.is_some() {
                        rc_net::loc("Wave · from track", "Моя волна · от трека")
                    } else {
                        rc_net::loc("My Wave", "Моя волна")
                    }
                    .to_string(),
                );
                if initial {
                    m.queue_state
                        .replace_all_linear_with_source(tracks, 0, wave_label);
                } else {
                    if m.queue_state.len() > 150 {
                        let trim = m.queue_state.len() - 150;
                        m.queue_state.trim_front(trim);
                    }
                    let next_idx = m.queue_state.len();
                    m.queue_state.extend_end_with_source(tracks, wave_label);
                    if user_paused {
                        return;
                    }
                    let _ = m.queue_state.jump_to(next_idx);
                }
                m.state = PlayState::Loading;
                m.error = None;
                if initial {
                    m.consecutive_failures = 0;
                    m.failed_streak_entries.clear();
                }
                m.pending_restore_pos_secs = None;
                let Some(t) = m.queue_state.current_track().cloned() else {
                    return;
                };
                let upcoming: Vec<Track> = m
                    .queue_state
                    .tracks_slice()
                    .iter()
                    .skip(m.queue_state.current_index() + 1)
                    .take(80)
                    .cloned()
                    .collect();
                *engine.pending_jam_wave_sync.lock() = Some((t.clone(), upcoming));
                (t, engine.bump_load_generation())
            };
            engine.persist_session_now();
            engine.start_loading_track_for_gen(track, None, load_gen, None);
        });
    }

    fn spawn_wave_background_append(self: &Arc<Self>, seed: u64) {
        let (radio_gen, mut seen, filter) = {
            let mut m = self.meta.write();
            if m.radio_loading || !m.personal_wave {
                return;
            }
            m.radio_loading = true;
            let seen: std::collections::HashSet<u64> =
                m.queue_state.tracks_slice().iter().map(|t| t.id).collect();
            (m.radio_generation, seen, m.wave_filter)
        };
        let recent_seen: Vec<u64> = self
            .api
            .storage()
            .get_json("wave_recent_seen")
            .unwrap_or_default();
        seen.extend(recent_seen.iter().copied());
        let skip_penalties: std::collections::HashMap<u64, u32> = self
            .api
            .storage()
            .get_json("wave_skipped_artists")
            .unwrap_or_default();
        let engine = self.clone();
        let session = self.api.session_generation();
        self.rt.spawn(async move {
            let result = engine
                .api
                .get_personal_wave_with_filter(Some(seed), &seen, filter, &skip_penalties)
                .await;
            let mut m = engine.meta.write();
            // Always release `radio_loading` if this background preload still matches the active wave
            // (and never let track skipping kill an in-flight preload or leak `radio_loading = true`!).
            if m.radio_generation != radio_gen || !m.personal_wave || m.wave_filter != filter {
                return;
            }
            m.radio_loading = false;
            let do_advance = std::mem::take(&mut m.pending_wave_advance);
            if engine.api.session_generation() != session
                || engine.jam_guest_locked.load(Ordering::Acquire)
            {
                return;
            }
            if let Ok(tracks) = result
                && !tracks.is_empty()
            {
                let mut updated_seen = recent_seen;
                for t in &tracks {
                    if !updated_seen.contains(&t.id) {
                        updated_seen.push(t.id);
                    }
                }
                if updated_seen.len() > 800 {
                    let drop_n = updated_seen.len() - 800;
                    updated_seen.drain(0..drop_n);
                }
                let _ = engine
                    .api
                    .storage()
                    .set_json("wave_recent_seen", &updated_seen);
                if m.queue_state.len() > 150 {
                    let trim = m.queue_state.len() - 150;
                    m.queue_state.trim_front(trim);
                }
                m.queue_state
                    .extend_end_with_source(tracks, Some(rc_net::loc("My Wave", "Моя волна").to_string()));
                if do_advance && m.state != PlayState::Paused {
                    let empty = std::collections::HashSet::new();
                    if let Some(next_tr) =
                        m.queue_state.advance_next_skipping_unavailable(true, false, &empty)
                    {
                        m.state = PlayState::Loading;
                        m.error = None;
                        m.consecutive_failures = 0;
                        m.failed_streak_entries.clear();
                        m.pending_restore_pos_secs = None;
                        let upcoming: Vec<Track> = m
                            .queue_state
                            .tracks_slice()
                            .iter()
                            .skip(m.queue_state.current_index() + 1)
                            .take(80)
                            .cloned()
                            .collect();
                        *engine.pending_jam_wave_sync.lock() = Some((next_tr.clone(), upcoming));
                        let load_gen = engine.bump_load_generation();
                        drop(m);
                        engine.persist_session_now();
                        engine.start_loading_track_for_gen(next_tr, None, load_gen, None);
                        engine.wake_ui();
                        return;
                    }
                }
                let upcoming: Vec<Track> = m
                    .queue_state
                    .tracks_slice()
                    .iter()
                    .skip(m.queue_state.current_index() + 1)
                    .take(80)
                    .cloned()
                    .collect();
                *engine.pending_jam_queue_sync.lock() = Some(upcoming);
                drop(m);
                engine.persist_session_now();
                engine.wake_ui();
            } else if do_advance && m.state != PlayState::Paused {
                m.error = Some(
                    rc_net::loc(
                        "No new tracks for Wave right now. Try changing the mood or starting from another track.",
                        "Для волны сейчас нет новых треков. Попробуй изменить настроение или начать с другого трека.",
                    )
                    .into(),
                );
                m.state = PlayState::Paused;
                drop(m);
                engine.wake_ui();
            }
        });
    }

    pub fn play_single(self: &Arc<Self>, track: Track) {
        if self.is_jam_guest_locked() {
            return;
        }
        self.play_queue(vec![track], 0);
    }

    pub fn play_at_offset(
        self: &Arc<Self>,
        queue: Vec<Track>,
        start_index: usize,
        offset_secs: f64,
    ) {
        self.play_at_offset_from(queue, start_index, offset_secs, None);
    }

    pub fn play_at_offset_from(
        self: &Arc<Self>,
        queue: Vec<Track>,
        start_index: usize,
        offset_secs: f64,
        origin: Option<String>,
    ) {
        if self.is_jam_guest_locked() || queue.is_empty() {
            return;
        }
        let idx = start_index.min(queue.len() - 1);
        let track = queue[idx].clone();
        let load_gen = {
            let mut m = self.meta.write();
            m.personal_wave = false;
            m.pending_wave_advance = false;
            m.radio_loading = false;
            m.wave_request = m.wave_request.wrapping_add(1);
            m.radio_generation = m.radio_generation.wrapping_add(1);
            m.queue_state.replace_all_with_source(queue, idx, origin);
            m.state = PlayState::Loading;
            m.error = None;
            m.consecutive_failures = 0;
            m.failed_streak_entries.clear();
            m.pending_restore_pos_secs = None;
            self.bump_load_generation()
        };
        self.persist_session_now();
        self.start_loading_track_for_gen(track, Some(offset_secs), load_gen, None);
    }

    /// Loads a single track for Jam guest synchronization at `offset_secs`, honoring `should_play`
    /// so paused rooms never briefly blast audio on load completion.
    pub fn load_track_for_jam(
        self: &Arc<Self>,
        track: Track,
        offset_secs: f64,
        should_play: bool,
    ) {
        self.load_track_for_jam_inner(track, offset_secs, should_play, false);
    }

    /// Loads a resolved Jam track for the room host while optionally preserving active My Wave state.
    pub fn load_track_for_jam_preserving_wave(
        self: &Arc<Self>,
        track: Track,
        offset_secs: f64,
        should_play: bool,
    ) {
        self.load_track_for_jam_inner(track, offset_secs, should_play, true);
    }

    fn load_track_for_jam_inner(
        self: &Arc<Self>,
        track: Track,
        offset_secs: f64,
        should_play: bool,
        preserve_wave: bool,
    ) {
        let clamped_off = offset_secs.max(0.0);
        let load_gen = {
            let mut m = self.meta.write();
            let keep_wave = preserve_wave && m.personal_wave;
            m.personal_wave = keep_wave;
            m.pending_wave_advance = false;
            m.radio_loading = false;
            m.wave_request = m.wave_request.wrapping_add(1);
            if !keep_wave {
                m.radio_generation = m.radio_generation.wrapping_add(1);
            }
            m.queue_state.replace_all(vec![track.clone()], 0);
            m.state = if should_play {
                PlayState::Loading
            } else {
                PlayState::Paused
            };
            m.error = None;
            m.consecutive_failures = 0;
            m.failed_streak_entries.clear();
            m.pending_restore_pos_secs = Some(clamped_off);
            self.bump_load_generation()
        };
        self.atomics.is_playing.store(false, Ordering::Release);
        self.start_loading_track_for_gen(track, Some(clamped_off), load_gen, None);
    }

    /// Restores a previously saved queue at `offset_secs` strictly in `PlayState::Paused`
    /// without flashing audio or resetting the displayed position to `0:00`.
    pub fn restore_paused_queue(
        self: &Arc<Self>,
        queue: Vec<Track>,
        start_index: usize,
        offset_secs: f64,
        personal_wave: bool,
    ) {
        if self.is_jam_guest_locked() || queue.is_empty() {
            return;
        }
        let idx = start_index.min(queue.len() - 1);
        let track = queue[idx].clone();
        let clamped_off = offset_secs.max(0.0);
        let load_gen = {
            let mut m = self.meta.write();
            m.personal_wave = personal_wave;
            m.pending_wave_advance = false;
            m.radio_loading = false;
            m.wave_request = m.wave_request.wrapping_add(1);
            m.radio_generation = m.radio_generation.wrapping_add(1);
            m.queue_state.replace_all(queue, idx);
            m.state = PlayState::Paused;
            m.error = None;
            m.consecutive_failures = 0;
            m.failed_streak_entries.clear();
            m.pending_restore_pos_secs = Some(clamped_off);
            self.bump_load_generation()
        };
        self.atomics.is_playing.store(false, Ordering::Release);
        self.persist_session_now();
        self.start_loading_track_for_gen(track, Some(clamped_off), load_gen, None);
    }

    /// Pre-warms a bounded set of tracks (e.g. Year Recap slides) in the background so
    /// switching into Recap or stepping between slides starts playing with zero delay.
    /// URLs are prefetched in parallel; decoded disk-spooled buffers warm sequentially so
    /// slide 0 is always ready first without saturating bandwidth.
    pub fn prewarm_tracks_at_offsets(self: &Arc<Self>, items: Vec<(Track, f64)>) {
        const MAX_RECAP_PREBUFFERS: usize = 3;
        if items.is_empty() || self.is_jam_guest_locked() {
            return;
        }
        let recap_gen = self.recap_generation.load(Ordering::Acquire);
        let mut to_warm: Vec<(Track, f64)> = Vec::new();
        let mut seen = std::collections::HashSet::new();
        {
            let ready = self.recap_prebuffers.lock();
            let in_flight = self.recap_in_flight.lock();
            let failed = self.recap_failed.lock();
            for (tr, off) in items {
                if tr.id == 0
                    || tr.is_geo_blocked()
                    || !seen.insert(tr.id)
                    || ready.contains_key(&tr.id)
                    || in_flight.contains(&tr.id)
                    || failed.contains(&tr.id)
                {
                    continue;
                }
                to_warm.push((tr, off.max(0.0)));
                if ready.len() + in_flight.len() + to_warm.len() >= MAX_RECAP_PREBUFFERS {
                    break;
                }
            }
        }
        if to_warm.is_empty() {
            return;
        }
        {
            let mut in_flight = self.recap_in_flight.lock();
            for (tr, _) in &to_warm {
                in_flight.insert(tr.id);
            }
        }
        // Kick off lightweight URL prefetches in parallel first.
        let data_saver = self.api.net().config().data_saver_mode;
        for (tr, _) in &to_warm {
            if !tr.is_local() {
                let api_pf = self.api.clone();
                let tr_pf = tr.clone();
                self.rt.spawn(async move {
                    api_pf.prefetch_stream_candidates(&tr_pf, data_saver).await;
                });
            }
        }
        // Warm decoded buffers sequentially so the first track becomes instant ASAP.
        let eng = self.clone();
        self.rt.spawn(async move {
            for (tr, off_secs) in to_warm {
                let tid = tr.id;
                if eng.recap_generation.load(Ordering::Acquire) != recap_gen {
                    eng.recap_in_flight.lock().remove(&tid);
                    continue;
                }
                let cancel = Arc::new(AtomicBool::new(false));
                let res = start_streaming_track(eng.api.clone(), tr, cancel.clone()).await;
                eng.recap_in_flight.lock().remove(&tid);
                if eng.recap_generation.load(Ordering::Acquire) != recap_gen {
                    if let Ok(buf) = res {
                        cancel.store(true, Ordering::Release);
                        buf.cancelled.store(true, Ordering::Release);
                    }
                    continue;
                }
                match res {
                    Ok(buf) => {
                        if off_secs > 0.05 {
                            let f = (off_secs * buf.sample_rate as f64).round() as usize;
                            buf.request_seek_frame(f);
                        }
                        let mut map = eng.recap_prebuffers.lock();
                        if map.len() < MAX_RECAP_PREBUFFERS && !map.contains_key(&tid) {
                            map.insert(tid, (buf, cancel));
                        } else {
                            cancel.store(true, Ordering::Release);
                            buf.cancelled.store(true, Ordering::Release);
                        }
                    }
                    Err(_) => {
                        eng.recap_failed.lock().insert(tid);
                    }
                }
            }
        });
    }

    pub fn clear_recap_prebuffers(&self) {
        self.recap_generation.fetch_add(1, Ordering::AcqRel);
        self.recap_in_flight.lock().clear();
        self.recap_failed.lock().clear();
        let mut map = self.recap_prebuffers.lock();
        for (_, (buf, cancel)) in map.drain() {
            cancel.store(true, Ordering::Release);
            buf.cancelled.store(true, Ordering::Release);
        }
    }

    /// Mirrors the server's authoritative Jam queue into the host's upcoming local queue
    /// without interrupting the currently playing track.
    pub fn replace_upcoming_queue(&self, upcoming: Vec<Track>) {
        let next_id = upcoming.first().map(|t| t.id);
        {
            let mut m = self.meta.write();
            m.queue_state.replace_upcoming(upcoming);
        }
        // Invalidate prebuffer if the upcoming head track changed (e.g. guest used "Play Next").
        let stale_prebuf = {
            let mut slot = self.prebuffer.lock();
            if slot
                .as_ref()
                .is_some_and(|(id, _, _)| Some(*id) != next_id)
            {
                slot.take()
            } else {
                None
            }
        };
        if let Some((_, buf, cancel)) = stale_prebuf {
            cancel.store(true, Ordering::Release);
            buf.cancelled.store(true, Ordering::Release);
        }
    }

    pub fn enqueue_next(&self, track: Track) {
        self.enqueue_next_from(track, None);
    }

    pub fn enqueue_next_from(&self, track: Track, origin: Option<String>) {
        if self.is_jam_guest_locked() {
            return;
        }
        let mut m = self.meta.write();
        m.queue_state.enqueue_next_with_source(track, origin);
        drop(m);
        self.persist_session_now();
    }

    /// Inserts a radio recommendation batch right after the currently playing track
    /// in exact API order (never reversed), ignoring stale responses after queue replacement.
    pub fn enqueue_radio_batch(&self, expected_generation: u64, tracks: Vec<Track>) -> bool {
        if self.is_jam_guest_locked() || tracks.is_empty() {
            return false;
        }
        let mut m = self.meta.write();
        if m.radio_generation != expected_generation {
            return false;
        }
        let existing: std::collections::HashSet<u64> =
            m.queue_state.tracks_slice().iter().map(|t| t.id).collect();
        let fresh: Vec<Track> = tracks
            .into_iter()
            .filter(|t| !existing.contains(&t.id))
            .collect();
        if fresh.is_empty() {
            return false;
        }
        m.queue_state
            .insert_batch_after_current_with_source(fresh, Some(rc_net::loc("Similar", "Похожие").to_string()));
        drop(m);
        self.persist_session_now();
        true
    }

    pub fn enqueue_end(&self, track: Track) {
        self.enqueue_end_from(track, None);
    }

    pub fn enqueue_end_from(&self, track: Track, origin: Option<String>) {
        if self.is_jam_guest_locked() {
            return;
        }
        let mut m = self.meta.write();
        m.queue_state.enqueue_end_with_source(track, origin);
        drop(m);
        self.persist_session_now();
    }

    pub fn remove_from_queue(&self, idx: usize) {
        if self.is_jam_guest_locked() {
            return;
        }
        let changed = self.meta.write().queue_state.remove_at(idx);
        if changed {
            self.persist_session_now();
        }
    }

    pub fn move_queue_item(&self, from: usize, to: usize) {
        if self.is_jam_guest_locked() {
            return;
        }
        let changed = self.meta.write().queue_state.move_item(from, to);
        if changed {
            self.persist_session_now();
        }
    }

    pub fn jump_to_queue_index(self: &Arc<Self>, idx: usize) {
        if self.is_jam_guest_locked() {
            return;
        }
        let (tr, load_gen, preload_seed) = {
            let mut m = self.meta.write();
            let Some(track) = m.queue_state.jump_to(idx) else {
                return;
            };
            let remaining = m
                .queue_state
                .len()
                .saturating_sub(m.queue_state.current_index() + 1);
            let preload_seed = if m.personal_wave && !m.radio_loading && remaining <= 8 {
                Some(track.id)
            } else {
                None
            };
            m.wave_request = m.wave_request.wrapping_add(1);
            m.state = PlayState::Loading;
            m.error = None;
            m.consecutive_failures = 0;
            m.failed_streak_entries.clear();
            m.pending_restore_pos_secs = None;
            (track, self.bump_load_generation(), preload_seed)
        };
        if let Some(seed) = preload_seed {
            self.spawn_wave_background_append(seed);
        }
        self.persist_session_now();
        self.start_loading_track_for_gen(tr, None, load_gen, None);
    }

    pub fn clear_upcoming_queue(&self) {
        if self.is_jam_guest_locked() {
            return;
        }
        let mut m = self.meta.write();
        if m.queue_state.len() <= 1 {
            return;
        }
        m.radio_generation = m.radio_generation.wrapping_add(1);
        m.queue_state.clear_upcoming();
        drop(m);
        self.persist_session_now();
    }

    fn start_loading_track_for_gen(
        self: &Arc<Self>,
        track: Track,
        initial_seek_secs: Option<f64>,
        expected_gen: u64,
        recover_generation: Option<Arc<AtomicBool>>,
    ) {
        self.start_loading_track_for_gen_delayed(
            track,
            initial_seek_secs,
            expected_gen,
            recover_generation,
            0,
            Duration::ZERO,
        );
    }

    fn start_loading_track_for_gen_delayed(
        self: &Arc<Self>,
        track: Track,
        initial_seek_secs: Option<f64>,
        expected_gen: u64,
        recover_generation: Option<Arc<AtomicBool>>,
        recover_attempt: u8,
        retry_delay: Duration,
    ) {
        let mut current = self.current_cancel.lock();
        if self.load_generation.load(Ordering::Acquire) != expected_gen {
            return;
        }
        if let Some(generation) = &recover_generation
            && (!current.as_ref().is_some_and(|active| Arc::ptr_eq(active, generation))
                || self.current_track().is_none_or(|active| active.id != track.id))
        {
            return;
        }
        let recovering = recover_generation.is_some();
        // Automatically clear A-B loop when switching to a different track (even while the previous
        // track is still buffering); preserve on same-track recovery/restore.
        let prev_started = {
            let mut m = self.meta.write();
            let prev = m.last_started_track_id.replace(track.id);
            m.stream_recovery_attempts = recover_attempt;
            if !recovering {
                m.healthy_playback_ms = 0.0;
            }
            prev
        };
        let prev_buf_track = self.shared.lock().buffer_track_id;
        let switched_track = prev_started.is_some_and(|prev_id| prev_id != track.id)
            || prev_buf_track.is_some_and(|prev_id| prev_id != track.id);
        if !recovering && switched_track {
            self.clear_ab_loop();
        }
        self.cancel_pending_prebuffer();
        *self.prebuffer_failed.lock() = None;
        self.shared.lock().mix_next = None;
        self.atomics.finished_mix_micros.store(0, Ordering::Release);
        self.atomics.finished_mix_track.store(0, Ordering::Release);
        self.atomics.finished_track_id.store(0, Ordering::Release);
        self.atomics.finished_playhead.store(u64::MAX, Ordering::Release);
        self.atomics.active_load_gen.store(expected_gen, Ordering::Release);
        self.atomics.is_playing.store(false, Ordering::Release);
        self.atomics.seeking.store(false, Ordering::Release);
        self.atomics.buffering.store(true, Ordering::Release);
        self.atomics.output_latency_micros.store(0, Ordering::Release);
        // Immediately reset timeline playhead to 0:00 on fresh track switch so stale previous
        // position never flashes or jumps while the new stream loads.
        if !recovering && initial_seek_secs.is_none() {
            let mut s = self.shared.lock();
            s.buffer_track_id = None;
            s.buffer_gen = None;
            self.atomics.set_playhead(0.0);
        } else {
            self.atomics.set_playhead(self.atomics.playhead());
        }
        self.finish_listening();
        self.atomics.rendered_micros.store(0, Ordering::Release);
        // Never block the caller/UI thread reading SQLite loudness on track switch:
        // check in-memory cache first, and populate asynchronously from SQLite on miss.
        let cached_opt = self.loudness_cache.read().0.get(&track.id).copied();
        if let Some(lufs) = cached_opt {
            self.atomics.set_track_lufs(lufs);
        } else {
            self.atomics.set_track_lufs(None);
            let eng_lufs = Arc::downgrade(self);
            let st_lufs = self.api.storage();
            let tid_lufs = track.id;
            self.rt.spawn_blocking(move || {
                let lufs = st_lufs
                    .get_track_loudness(tid_lufs)
                    .map(|l| l.integrated_lufs);
                if let Some(eng) = eng_lufs.upgrade() {
                    {
                        let mut cache = eng.loudness_cache.write();
                        Self::loudness_cache_put(&mut cache, tid_lufs, lufs);
                    }
                    if eng.load_generation.load(Ordering::Acquire) == expected_gen
                        && eng.current_track().is_some_and(|t| t.id == tid_lufs)
                    {
                        eng.atomics.set_track_lufs(lufs);
                    }
                }
            });
        }
        if let Some(prev) = current.take() {
            prev.store(true, Ordering::Relaxed);
        }

        // Fast gapless path: check queue prebuffer, then Recap pre-warm cache!
        let prebuf_hit = {
            let mut slot = self.prebuffer.lock();
            if slot
                .as_ref()
                .is_some_and(|(id, buffer, _)| *id == track.id && buffer.failure().is_none())
            {
                slot.take()
            } else {
                if let Some((_, buffer, cancel)) = slot.take() {
                    cancel.store(true, Ordering::Release);
                    buffer.cancelled.store(true, Ordering::Release);
                }
                None
            }
        }
        .or_else(|| {
            let mut recap = self.recap_prebuffers.lock();
            if let Some((buf, cancel)) = recap.remove(&track.id) {
                if buf.failure().is_none() {
                    Some((track.id, buf, cancel))
                } else {
                    cancel.store(true, Ordering::Release);
                    buf.cancelled.store(true, Ordering::Release);
                    None
                }
            } else {
                None
            }
        });

        if let Some((_, buf, cancel)) = prebuf_hit {
            *current = Some(cancel);
            let buf_sr = buf.sample_rate as f64;
            let start_frame = initial_seek_secs
                .map(|sec| {
                    let desired = (sec.max(0.0) * buf_sr).round() as usize;
                    let f = if desired == 0 || buf.has_frame(desired) {
                        desired
                    } else if buf.has_frame(0) {
                        // Start immediately from 0:00 if target offset isn't decoded yet
                        0
                    } else {
                        desired
                    };
                    buf.request_seek_frame(f);
                    f as f64
                })
                .unwrap_or(0.0);
            let start_playing = self.meta.read().state != PlayState::Paused;
            let old_buf = {
                let mut s = self.shared.lock();
                s.buffer_track_id = Some(track.id);
                s.buffer_gen = Some(expected_gen);
                let old = s.buffer.replace(buf);
                self.atomics.active_load_gen.store(expected_gen, Ordering::Release);
                self.atomics.set_playhead(start_frame);
                old
            };
            if let Some(old) = old_buf {
                old.cancelled.store(true, Ordering::Relaxed);
                self.rt.spawn_blocking(move || drop(old));
            }
            if start_playing {
                self.meta.write().pending_restore_pos_secs = None;
                self.atomics.is_playing.store(true, Ordering::Release);
                {
                    let mut m = self.meta.write();
                    m.state = PlayState::Playing;
                    m.error = None;
                    m.clear_track_unavailable(track.id);
                }
                self.smtc.lock().update_metadata(&track, true);
                self.update_discord_track(&track, true, start_frame / buf_sr.max(1.0));
            } else {
                self.atomics.is_playing.store(false, Ordering::Release);
                self.smtc.lock().update_metadata(&track, false);
            }
            return;
        }

        let cancel = Arc::new(AtomicBool::new(false));
        *current = Some(cancel.clone());

        let old_buf = {
            let mut s = self.shared.lock();
            s.buffer_track_id = None;
            s.buffer_gen = None;
            let old = s.buffer.take();
            self.atomics.is_playing.store(false, Ordering::Release);
            self.atomics.set_playhead(0.0);
            old
        };
        if let Some(old) = old_buf {
            old.cancelled.store(true, Ordering::Relaxed);
            self.rt.spawn_blocking(move || drop(old));
        }
        self.atomics.clear_spectrum();

        let engine = self.clone();
        let api = self.api.clone();
        let track_for_meta = track.clone();

        self.rt.spawn(async move {
            if !retry_delay.is_zero() {
                let end = tokio::time::Instant::now() + retry_delay;
                while tokio::time::Instant::now() < end {
                    if cancel.load(Ordering::Acquire)
                        || engine.load_generation.load(Ordering::Acquire) != expected_gen
                    {
                        return;
                    }
                    let step = end
                        .saturating_duration_since(tokio::time::Instant::now())
                        .min(Duration::from_millis(50));
                    tokio::time::sleep(step).await;
                }
            }
            if cancel.load(Ordering::Acquire)
                || engine.load_generation.load(Ordering::Acquire) != expected_gen
            {
                return;
            }
            let local = track.is_local();
            // Alternate transport preference on retries: attempt 1 prefers progressive MP3,
            // attempt 2 tries fresh HLS so both CDNs/protocols get a clean shot.
            let prefer_progressive = recover_attempt == 1;
            let start = crate::streamer::start_streaming_track_with_preference(
                api, track, cancel.clone(), prefer_progressive,
            );
            let result = if local {
                start.await
            } else {
                tokio::time::timeout(Duration::from_secs(60), start).await
                    .unwrap_or_else(|_| {
                        Err(anyhow::anyhow!(
                            "{}",
                            rc_net::loc(
                                "Track start timed out. Check network and audio output.",
                                "Таймаут запуска трека. Проверь сеть и аудиовыход.",
                            )
                        ))
                    })
            };
            match result {
                Ok(buf) => {
                    let current = engine.current_cancel.lock();
                    if engine.load_generation.load(Ordering::Acquire) != expected_gen
                        || !current
                            .as_ref()
                            .is_some_and(|active| Arc::ptr_eq(active, &cancel))
                    {
                        buf.cancelled.store(true, Ordering::Relaxed);
                        return;
                    }
                    let start_secs = {
                        let m = engine.meta.read();
                        m.pending_restore_pos_secs
                            .or(initial_seek_secs)
                            .unwrap_or(0.0)
                    }
                    .max(0.0);
                    let start_frame = if start_secs > 0.05 {
                        let f = (start_secs * buf.sample_rate as f64).round() as usize;
                        buf.request_seek_frame(f);
                        f as f64
                    } else {
                        0.0
                    };
                    let old_buf = {
                        let mut s = engine.shared.lock();
                        s.buffer_track_id = Some(track_for_meta.id);
                        s.buffer_gen = Some(expected_gen);
                        let old = s.buffer.replace(buf);
                        engine.atomics.active_load_gen.store(expected_gen, Ordering::Release);
                        engine.atomics.set_playhead(start_frame);
                        old
                    };
                    if let Some(old) = old_buf {
                        old.cancelled.store(true, Ordering::Relaxed);
                        engine.rt.spawn_blocking(move || drop(old));
                    }
                    let playing = {
                        let mut m = engine.meta.write();
                        m.pending_restore_pos_secs = None;
                        let playing = m.state != PlayState::Paused;
                        if playing {
                            m.state = PlayState::Playing;
                        }
                        m.error = None;
                        m.clear_track_unavailable(track_for_meta.id);
                        playing
                    };
                    engine.atomics.is_playing.store(playing, Ordering::Release);
                    engine.smtc.lock().update_metadata(&track_for_meta, playing);
                    engine.update_discord_track(&track_for_meta, playing, start_secs);
                }
                Err(e) => {
                    let err_str = e.to_string();
                    let diagnostic = format!("{e:#}");
                    let decision = {
                        let mut current = engine.current_cancel.lock();
                        if engine.load_generation.load(Ordering::Acquire) != expected_gen
                            || !current
                                .as_ref()
                                .is_some_and(|active| Arc::ptr_eq(active, &cancel))
                        {
                            return;
                        }
                        let mut m = engine.meta.write();
                        let dev_health = engine.device_watch_rx.borrow().health.clone();
                        let is_transient = is_transient_stream_error(&diagnostic);
                        let is_permanent =
                            crate::queue::is_permanent_unavailable_error(&diagnostic);
                        let failure_kind = if matches!(
                            dev_health,
                            AudioDeviceHealth::NoOutputDevice | AudioDeviceHealth::StreamError(_)
                        ) {
                            crate::queue::RecoveryFailureKind::AudioDeviceUnavailable
                        } else if is_transient {
                            crate::queue::RecoveryFailureKind::NetworkDown
                        } else {
                            crate::queue::classify_playback_error(&diagnostic)
                        };
                        if let Some(eid) = m.queue_state.current_entry_id() {
                            m.failed_streak_entries.insert(eid);
                        }
                        let user_paused = m.state == PlayState::Paused;
                        let can_retry = !user_paused
                            && !is_permanent
                            && !track_for_meta.is_local()
                            && m.stream_recovery_attempts < MAX_STREAM_RECOVERY_RETRIES
                            && failure_kind
                                != crate::queue::RecoveryFailureKind::AudioDeviceUnavailable;
                        if can_retry {
                            let next_attempt = m.stream_recovery_attempts + 1;
                            m.stream_recovery_attempts = next_attempt;
                            m.healthy_playback_ms = 0.0;
                            m.state = PlayState::Loading;
                            let retry_gen = current.clone();
                            let delay = stream_recovery_backoff(next_attempt, is_transient);
                            (
                                Some((
                                    track_for_meta.clone(),
                                    initial_seek_secs,
                                    retry_gen,
                                    next_attempt,
                                    delay,
                                )),
                                false,
                            )
                        } else {
                            let has_next = m.queue_state.can_advance_available(
                                m.personal_wave,
                                m.repeat == RepeatMode::All,
                                &m.unavailable_tracks,
                            );
                            let action = crate::queue::decide_playback_recovery(
                                crate::queue::RecoveryPolicyInput {
                                    failure_kind,
                                    already_retried_current: true,
                                    auto_skip_enabled: m.auto_skip_errors
                                        && !user_paused
                                        && !engine.jam_guest_locked.load(Ordering::Acquire),
                                    consecutive_failures: m.consecutive_failures,
                                    queue_len: m.queue_state.len(),
                                    failed_unique_in_streak: m.failed_streak_entries.len(),
                                    has_next_track: has_next,
                                },
                            );
                            match action {
                                crate::queue::RecoveryAction::SkipNext => {
                                    current.take();
                                    if failure_kind
                                        == crate::queue::RecoveryFailureKind::SingleTrack
                                    {
                                        m.mark_track_unavailable(track_for_meta.id);
                                    }
                                    m.consecutive_failures =
                                        m.consecutive_failures.saturating_add(1);
                                    m.stream_recovery_attempts = 0;
                                    m.healthy_playback_ms = 0.0;
                                    (None, true)
                                }
                                crate::queue::RecoveryAction::PreservePositionAndStop {
                                    reason,
                                } => {
                                    current.take();
                                    m.state = PlayState::Error;
                                    m.error = Some(format!("{reason} ({err_str})"));
                                    engine.atomics.buffering.store(false, Ordering::Release);
                                    (None, false)
                                }
                                crate::queue::RecoveryAction::StopWithDiagnostics { reason } => {
                                    current.take();
                                    if failure_kind
                                        == crate::queue::RecoveryFailureKind::SingleTrack
                                    {
                                        m.mark_track_unavailable(track_for_meta.id);
                                    }
                                    m.state = PlayState::Error;
                                    m.error = Some(format!("{reason} ({err_str})"));
                                    engine.atomics.buffering.store(false, Ordering::Release);
                                    (None, false)
                                }
                                crate::queue::RecoveryAction::RetryCurrent => {
                                    current.take();
                                    if failure_kind
                                        == crate::queue::RecoveryFailureKind::SingleTrack
                                    {
                                        m.mark_track_unavailable(track_for_meta.id);
                                    }
                                    m.state = PlayState::Error;
                                    m.error = Some(err_str);
                                    engine.atomics.buffering.store(false, Ordering::Release);
                                    (None, false)
                                }
                            }
                        }
                    };
                    if let Some((retry_track, seek_pos, retry_gen, next_attempt, delay)) =
                        decision.0
                    {
                        engine.start_loading_track_for_gen_delayed(
                            retry_track,
                            seek_pos,
                            expected_gen,
                            retry_gen,
                            next_attempt,
                            delay,
                        );
                    } else if decision.1 {
                        engine.advance_next_skipping_unavailable();
                    }
                }
            }
            engine.wake_ui();
        });
    }

    pub fn play(self: &Arc<Self>) {
        if self.is_jam_guest_locked() {
            return;
        }
        self.play_inner();
    }

    /// Resumes playback strictly for authoritative Jam guest synchronization,
    /// bypassing `jam_guest_locked`.
    pub fn jam_remote_play(self: &Arc<Self>) {
        self.play_inner();
    }

    fn play_inner(self: &Arc<Self>) {
        let current = self.current_cancel.lock();
        let buffer = self.shared.lock().buffer.clone();
        let has_buf = buffer.is_some();
        if let Some(buffer) = buffer.filter(|buf| buf.failure().is_some()) {
            let pos = self.atomics.playhead() / buffer.sample_rate as f64;
            let resume = {
                let mut meta = self.meta.write();
                let Some(track) = meta.queue_state.current_track().cloned() else {
                    return;
                };
                meta.state = PlayState::Loading;
                meta.error = None;
                (track, self.bump_load_generation())
            };
            drop(current);
            self.start_loading_track_for_gen(resume.0, Some(pos), resume.1, None);
            return;
        }
        if has_buf {
            if self.meta.read().state == PlayState::Finished {
                self.seek_seconds_inner(0.0);
            }
            self.atomics.is_playing.store(true, Ordering::Release);
            let pos = self
                .shared
                .lock()
                .buffer
                .as_ref()
                .map(|b| self.atomics.playhead() / b.sample_rate as f64)
                .unwrap_or(0.0);
            self.meta.write().state = PlayState::Playing;
            self.smtc.lock().set_status(true);
            if let Some(tr) = self.current_track() {
                self.update_discord_track(&tr, true, pos);
            }
        } else {
            if current.is_some() {
                self.meta.write().state = PlayState::Loading;
                return;
            }
            // Restored session after restart: load the saved track at the saved (or pre-play scrubbed) timestamp!
            // Keep `pending_restore_pos_secs` set until the buffer is installed so snapshot() never flashes 0:00.
            let resume = {
                let mut m = self.meta.write();
                let tr = m.queue_state.current_track().cloned();
                let pos = m.pending_restore_pos_secs;
                tr.map(|t| {
                    m.state = PlayState::Loading;
                    m.error = None;
                    (t, pos, self.bump_load_generation())
                })
            };
            if let Some((tr, pos, load_gen)) = resume {
                drop(current);
                self.start_loading_track_for_gen(tr, pos, load_gen, None);
            }
        }
    }

    pub fn pause(&self) {
        if self.is_jam_guest_locked() {
            return;
        }
        self.pause_inner();
    }

    /// Pauses playback strictly for authoritative Jam guest synchronization,
    /// bypassing `jam_guest_locked`.
    pub fn jam_remote_pause(&self) {
        self.pause_inner();
    }

    fn pause_inner(&self) {
        let _current = self.current_cancel.lock();
        self.atomics.is_playing.store(false, Ordering::Release);
        {
            let mut m = self.meta.write();
            if matches!(m.state, PlayState::Playing | PlayState::Loading) {
                m.state = PlayState::Paused;
            }
        }
        self.persist_session_now();
        self.smtc.lock().set_status(false);
        self.refresh_discord_activity();
    }

    pub fn toggle_play_pause(self: &Arc<Self>) {
        if self.is_jam_guest_locked() {
            return;
        }
        if self.atomics.is_playing.load(Ordering::Relaxed)
            || self.meta.read().state == PlayState::Loading
        {
            self.pause_inner();
        } else {
            self.play_inner();
        }
    }

    pub fn next_track(self: &Arc<Self>) {
        if self.is_jam_guest_locked() {
            return;
        }
        self.advance_next(None);
    }

    fn spawn_auto_radio_next(
        self: &Arc<Self>,
        seed_track: Track,
        request: u64,
        expected_gen: u64,
    ) {
        let eng = self.clone();
        let api = self.api.clone();
        let session = api.session_generation();
        self.rt.spawn(async move {
            let res = api.get_related_tracks(seed_track.id, 15).await;
            let next_to_play = {
                let mut m = eng.meta.write();
                if m.wave_request != request
                    || eng.load_generation.load(Ordering::Acquire) != expected_gen
                {
                    return;
                }
                if api.session_generation() != session
                    || eng.jam_guest_locked.load(Ordering::Acquire)
                {
                    m.radio_loading = false;
                    return;
                }
                m.radio_loading = false;
                let user_paused = m.state == PlayState::Paused;
                match res {
                    Ok(rel) if !rel.is_empty() => {
                        let existing: std::collections::HashSet<u64> =
                            m.queue_state.tracks_slice().iter().map(|t| t.id).collect();
                        let fresh: Vec<Track> = rel
                            .into_iter()
                            .filter(|t| !existing.contains(&t.id))
                            .collect();
                        if fresh.is_empty() {
                            m.state = PlayState::Paused;
                            None
                        } else {
                            let next_idx = m.queue_state.len();
                            m.queue_state
                                .extend_end_with_source(fresh, Some(rc_net::loc("Automix", "Автомикс").to_string()));
                            if user_paused {
                                m.queue_state.trim_front(150);
                                None
                            } else {
                                m.state = PlayState::Loading;
                                let picked = m.queue_state
                                    .jump_to(next_idx)
                                    .map(|tr| (tr, eng.bump_load_generation()));
                                m.queue_state.trim_front(150);
                                picked
                            }
                        }
                    }
                    _ => {
                        m.state = PlayState::Paused;
                        None
                    }
                }
            };
            if let Some((tr, load_gen)) = next_to_play {
                eng.persist_session_now();
                eng.start_loading_track_for_gen(tr, None, load_gen, None);
            } else {
                eng.smtc.lock().set_status(false);
                eng.refresh_discord_activity();
            }
        });
    }

    fn advance_next(self: &Arc<Self>, mixed: Option<(u64, f64)>) {
        self.advance_next_inner(mixed, false);
    }

    fn advance_next_skipping_unavailable(self: &Arc<Self>) {
        self.advance_next_inner(None, true);
    }

    fn advance_next_inner(self: &Arc<Self>, mixed: Option<(u64, f64)>, skip_unavailable: bool) {
        // Gently downrank artists skipped early (< 15s) during manual skips inside My Wave.
        if mixed.is_none() && !skip_unavailable {
            let skipped_artist = {
                let m = self.meta.read();
                let pos = self
                    .shared
                    .lock()
                    .buffer
                    .as_ref()
                    .map(|b| self.atomics.playhead() / b.sample_rate.max(1) as f64)
                    .unwrap_or(0.0);
                if m.personal_wave && m.state == PlayState::Playing && pos > 1.0 && pos < 15.0 {
                    m.queue_state
                        .current_track()
                        .map(|t| (t.user.id, t.user.display_name().to_string()))
                } else {
                    None
                }
            };
            if let Some((artist_id, artist_name)) = skipped_artist {
                self.record_wave_artist_skip(artist_id, Some(&artist_name), 1);
            }
        }
        let wave_tail = {
            let m = self.meta.read();
            if m.personal_wave && m.queue_state.current_index() + 1 >= m.queue_state.len() {
                m.queue_state.current_track().map(|track| track.id)
            } else {
                None
            }
        };
        if let Some(seed) = wave_tail {
            self.refill_wave(Some(seed), false);
            return;
        }
        // Proactively append a fresh batch in the background when <= 8 tracks remain upcoming
        // so the 6-card "Up next in Wave" shelf never runs dry.
        let preload_seed = {
            let m = self.meta.read();
            let remaining = m
                .queue_state
                .len()
                .saturating_sub(m.queue_state.current_index() + 1);
            if m.personal_wave && !m.radio_loading && remaining <= 8 {
                m.queue_state.current_track().map(|track| track.id)
            } else {
                None
            }
        };
        if let Some(seed) = preload_seed {
            self.spawn_wave_background_append(seed);
        }
        let next = {
            let mut m = self.meta.write();
            if m.queue_state.is_empty() {
                return;
            }
            let personal_wave = m.personal_wave;
            let repeat_all = m.repeat == RepeatMode::All;
            let picked = if skip_unavailable {
                let unavail = Arc::clone(&m.unavailable_tracks);
                m.queue_state
                    .advance_next_skipping_unavailable(personal_wave, repeat_all, &unavail)
            } else {
                let empty = std::collections::HashSet::new();
                m.queue_state
                    .advance_next_skipping_unavailable(personal_wave, repeat_all, &empty)
            };
            let Some(track) = picked else {
                if skip_unavailable {
                    if m.personal_wave
                        && !m.radio_loading
                        && m.consecutive_failures < 3
                        && let Some(seed_id) = m.queue_state.current_track().map(|t| t.id)
                    {
                        drop(m);
                        self.refill_wave(Some(seed_id), false);
                        return;
                    }
                    self.atomics.is_playing.store(false, Ordering::Release);
                    self.atomics.buffering.store(false, Ordering::Release);
                    m.state = PlayState::Error;
                    m.error = Some(if m.queue_state.len() <= 1 {
                        rc_net::loc("Failed to play track.", "Не удалось воспроизвести трек.").to_string()
                    } else {
                        rc_net::loc(
                            "All available tracks in the queue are unavailable.",
                            "Все доступные треки в очереди недоступны.",
                        )
                        .to_string()
                    });
                    return;
                }
                if m.auto_radio
                    && !m.radio_loading
                    && let Some(seed_track) = m.queue_state.current_track().cloned()
                    && !seed_track.is_local()
                {
                    m.radio_loading = true;
                    let request = m.wave_request;
                    let expected_gen = self.load_generation.load(Ordering::Acquire);
                    drop(m);
                    self.spawn_auto_radio_next(seed_track, request, expected_gen);
                    return;
                }
                m.state = PlayState::Finished;
                return;
            };
            m.wave_request = m.wave_request.wrapping_add(1);
            m.state = PlayState::Loading;
            m.pending_restore_pos_secs = None;
            (track, self.bump_load_generation())
        };
        self.persist_session_now();
        let resume = mixed
            .filter(|(id, _)| *id == next.0.id)
            .map(|(_, seconds)| seconds);
        self.start_loading_track_for_gen(next.0, resume, next.1, None);
    }

    pub fn prev_track(self: &Arc<Self>) {
        if self.is_jam_guest_locked() {
            return;
        }
        let elapsed = self.snapshot().position_secs;
        if elapsed > 3.5 {
            self.seek_seconds(0.0);
            return;
        }
        let (prev_t, load_gen) = {
            let mut m = self.meta.write();
            let Some(track) = m.queue_state.step_prev() else {
                return;
            };
            m.wave_request = m.wave_request.wrapping_add(1);
            m.state = PlayState::Loading;
            m.pending_restore_pos_secs = None;
            (track, self.bump_load_generation())
        };
        self.persist_session_now();
        self.start_loading_track_for_gen(prev_t, None, load_gen, None);
    }

    pub fn set_volume(&self, vol: f32) {
        if !vol.is_finite() {
            return;
        }
        let clamped = vol.clamp(0.0, 1.0);
        self.atomics.set_volume(clamped);
        if clamped > 0.01 {
            self.atomics.muted.store(false, Ordering::Relaxed);
        }
        self.meta.write().volume_changed_at = Some(Instant::now());
    }

    pub fn adjust_volume(&self, delta: f32) -> f32 {
        let cur = self.atomics.volume();
        let base = if cur.is_finite() { cur } else { 0.8 };
        if !delta.is_finite() {
            return base;
        }
        let next = (base + delta).clamp(0.0, 1.0);
        self.set_volume(next);
        next
    }

    pub fn toggle_mute(&self) {
        let prev = self.atomics.muted.load(Ordering::Relaxed);
        self.atomics.muted.store(!prev, Ordering::Relaxed);
        self.persist_session_now();
    }

    pub fn toggle_shuffle(&self) {
        if self.is_jam_guest_locked() {
            return;
        }
        {
            let mut m = self.meta.write();
            if m.personal_wave {
                // In My Wave, shuffle ONLY upcoming tracks without dragging played history
                // back into "Up Next" or putting the same artist back-to-back.
                m.queue_state.shuffle_upcoming();
            } else {
                let next = !m.queue_state.shuffle;
                m.queue_state.set_shuffle(next);
            }
        }
        self.cancel_pending_prebuffer();
        if let Some((_, old_b, old_c)) = self.prebuffer.lock().take() {
            old_c.store(true, Ordering::Release);
            old_b.cancelled.store(true, Ordering::Release);
        }
        self.shared.lock().mix_next = None;
        self.persist_session_now();
        self.wake_ui();
    }

    pub fn cycle_repeat(&self) {
        if self.is_jam_guest_locked() {
            return;
        }
        let mut m = self.meta.write();
        m.repeat = match m.repeat {
            RepeatMode::Off => RepeatMode::All,
            RepeatMode::All => RepeatMode::One,
            RepeatMode::One => RepeatMode::Off,
        };
        drop(m);
        self.persist_session_now();
    }

    pub fn update_dsp(&self, cfg: DspConfig) {
        let speed_changed = {
            let mut shared = self.shared.lock();
            let prev = clamp_speed(shared.dsp_cfg.speed);
            let next = clamp_speed(cfg.speed);
            shared.dsp_cfg = cfg;
            (prev - next).abs() > 0.001
        };
        self.atomics.dsp_dirty.store(true, Ordering::Release);
        if speed_changed {
            self.refresh_discord_activity();
        }
    }

    pub fn dsp_config(&self) -> DspConfig {
        self.shared.lock().dsp_cfg.clone()
    }

    pub fn current_track(&self) -> Option<Track> {
        let m = self.meta.read();
        m.queue_state.current_track().cloned()
    }

    /// Extracts decoded audio of the currently loaded track as 16 kHz mono PCM for Whisper vocal alignment.
    pub fn extract_current_pcm_16k(
        &self,
        expected_track_id: u64,
        max_secs: f64,
    ) -> Option<(Vec<f32>, bool)> {
        let cur_id = self.current_track().map(|t| t.id)?;
        if cur_id != expected_track_id {
            return None;
        }
        let buf = self.shared.lock().buffer.clone()?;
        Some(buf.extract_mono_16k(max_secs))
    }

    pub fn download_offline(
        &self,
        track: Track,
        export_path: Option<PathBuf>,
        on_done: impl FnOnce(anyhow::Result<PathBuf>) + Send + 'static,
    ) {
        let api = self.api.clone();
        self.rt.spawn(async move {
            let res = download_track_offline(api, track, export_path).await;
            on_done(res);
        });
    }

    /// Downloads a playlist sequentially. Returns false if a batch is already
    /// running or no eligible tracks remain. Cancellation finishes the current track.
    pub fn download_batch_offline(
        self: &Arc<Self>,
        tracks: Vec<Track>,
        on_finish: impl FnOnce(usize, usize, bool) + Send + 'static,
    ) -> bool {
        if self.download_prog.lock().active {
            return false;
        }
        let mut seen = std::collections::HashSet::new();
        let cloud_tracks: Vec<Track> = tracks
            .into_iter()
            .filter(|t| {
                !t.is_local()
                    && seen.insert(t.id)
                    && self.api.storage().get_offline_track_path(t.id).is_none()
            })
            .collect();
        let total = cloud_tracks.len();
        if total == 0 {
            return false;
        }
        {
            let mut p = self.download_prog.lock();
            // Check again under the same lock used to publish the new batch.
            if p.active {
                return false;
            }
            *p = BatchDownloadProgress::start(total);
        }
        let eng = self.clone();
        let api = self.api.clone();
        self.rt.spawn(async move {
            let mut ok = 0usize;
            let mut fail = 0usize;
            for tr in cloud_tracks {
                let title = format!("{} - {}", tr.user.display_name(), tr.title);
                if !eng.download_prog.lock().begin_track(title) {
                    break;
                }
                // No progress lock is held across the network await.
                let success = download_track_offline(api.clone(), tr, None).await.is_ok();
                if success {
                    ok += 1;
                } else {
                    fail += 1;
                }
                eng.download_prog.lock().record_result(success);
            }
            let cancelled = eng.download_prog.lock().finish();
            on_finish(ok, fail, cancelled);
        });
        true
    }

    pub fn cancel_batch_download(&self) {
        self.download_prog.lock().request_cancel();
    }

    /// Reads up to 120 s of the currently decoded PCM buffer for `track_id` and estimates
    /// a signed `TrackLyrics.offset_secs` shift (`+` earlier, `-` later) plus confidence `0.0..=1.0`.
    pub fn estimate_lyrics_offset(
        &self,
        track_id: u64,
        synced: &[rc_core::LyricLine],
        max_shift_secs: f64,
    ) -> Option<(f64, f32)> {
        if track_id == 0 || synced.len() < 4 {
            return None;
        }
        let buf = {
            let s = self.shared.lock();
            if s.buffer_track_id != Some(track_id) {
                return None;
            }
            s.buffer.clone()?
        };
        let sr = buf.sample_rate;
        let max_frames = (sr as usize).saturating_mul(120);
        let avail = buf.highest_frame().min(max_frames);
        if avail < (sr as usize).saturating_mul(10) {
            return None;
        }
        let pcm = buf.read_stereo_range_readonly(0, avail).ok()?;
        rc_core::estimate_lyrics_offset_from_pcm(sr, &pcm, synced, max_shift_secs)
    }

    pub fn snapshot(&self) -> PlaybackSnapshot {
        let m = self.meta.read();
        let cur_track_id = m.queue_state.current_track().map(|t| t.id);
        let cur_gen = self.load_generation.load(Ordering::Acquire);
        let s = self.shared.lock();
        let buf_matches_current = s.buffer_track_id == cur_track_id && s.buffer_gen == Some(cur_gen);
        let (raw_pos, dur, buf_frac, pcm_underruns, pcm_lock_misses, pcm_missing_pages, has_buf, cur_speed) =
            if let Some(ref b) = s.buffer
                && (buf_matches_current || m.state != PlayState::Loading)
            {
                (
                    self.atomics.playhead() / b.sample_rate as f64,
                    b.duration_secs(),
                    b.buffered_fraction(),
                    b.underruns.load(Ordering::Relaxed),
                    b.lock_misses.load(Ordering::Relaxed),
                    b.missing_pages.load(Ordering::Relaxed),
                    true,
                    clamp_speed(s.dsp_cfg.speed),
                )
            } else {
                let expected = m
                    .queue_state
                    .current_track()
                    .map(|t| t.duration_ms() as f64 / 1000.0)
                    .unwrap_or(0.0);
                (
                    m.pending_restore_pos_secs.unwrap_or(0.0),
                    expected,
                    0.0,
                    0,
                    0,
                    0,
                    false,
                    1.0,
                )
            };
        let dsp = s.dsp_cfg.clone();
        let output_device = s.desired_device.clone();
        drop(s);

        let is_seeking = self.atomics.seeking.load(Ordering::Acquire);
        let is_buffering = self.atomics.buffering.load(Ordering::Acquire);
        let output_latency_secs = if has_buf
            && m.state == PlayState::Playing
            && self.atomics.is_playing.load(Ordering::Relaxed)
            && !is_seeking
            && !is_buffering
        {
            (self.atomics.output_latency_micros.load(Ordering::Relaxed) as f64 / 1_000_000.0)
                .clamp(0.0, 0.35)
                * cur_speed
        } else {
            0.0
        };
        let pos = (raw_pos - output_latency_secs).max(0.0);

        let dev_st = self.device_watch_rx.borrow().clone();
        let state = match m.state {
            PlayState::Playing if is_seeking => PlayState::Seeking,
            PlayState::Playing if is_buffering => PlayState::Buffering,
            state => state,
        };
        let playback_stage = match state {
            PlayState::Stopped | PlayState::Finished => PlaybackStage::Idle,
            PlayState::Paused => PlaybackStage::Paused,
            PlayState::Error => PlaybackStage::Error,
            PlayState::Loading | PlayState::Buffering | PlayState::Seeking => {
                if matches!(
                    dev_st.health,
                    AudioDeviceHealth::NoOutputDevice | AudioDeviceHealth::StreamError(_)
                ) {
                    PlaybackStage::WaitingAudioDevice
                } else if has_buf && buf_frac > 0.005 {
                    PlaybackStage::DecodingAudio
                } else {
                    PlaybackStage::WaitingNetwork
                }
            }
            PlayState::Playing => {
                if matches!(
                    dev_st.health,
                    AudioDeviceHealth::NoOutputDevice | AudioDeviceHealth::StreamError(_)
                ) {
                    PlaybackStage::WaitingAudioDevice
                } else {
                    PlaybackStage::Playing
                }
            }
        };
        PlaybackSnapshot {
            state,
            current_track: m.queue_state.current_track().cloned(),
            position_secs: pos,
            output_latency_secs,
            duration_secs: dur,
            buffered_fraction: buf_frac,
            volume: self.atomics.volume(),
            muted: self.atomics.muted.load(Ordering::Relaxed),
            shuffle: m.queue_state.shuffle,
            repeat: m.repeat,
            queue: m.queue_state.tracks_arc(),
            queue_sources: m.queue_state.sources_arc(),
            queue_origin: m.queue_state.default_source().map(str::to_owned),
            queue_index: m.queue_state.current_index(),
            spectrum: self.atomics.read_spectrum(),
            sub_bass_energy: self.atomics.read_sub_bass(),
            kick_energy: self.atomics.read_kick_energy(),
            mid_energy: self.atomics.read_mid_energy(),
            high_energy: self.atomics.read_high_energy(),
            rms_energy: self.atomics.read_rms_energy(),
            dsp,
            auto_radio: m.auto_radio,
            personal_wave: m.personal_wave,
            wave_loading: m.radio_loading && m.personal_wave,
            wave_filter: m.wave_filter,
            unavailable_track_ids: Arc::clone(&m.unavailable_tracks),
            output_device,
            actual_output_device: dev_st.actual_device,
            output_is_fallback: dev_st.is_fallback,
            device_health: dev_st.health,
            playback_stage,
            pcm_underruns,
            pcm_lock_misses,
            pcm_missing_pages,
            consecutive_errors: m.consecutive_failures,
            download_progress: self.download_prog.lock().clone(),
            crossfade_progress: f32::from_bits(
                self.atomics.crossfade_live_progress_bits.load(Ordering::Relaxed),
            )
            .clamp(0.0, 1.0),
            crossfade_target_track_id: self
                .atomics
                .crossfade_live_target_id
                .load(Ordering::Relaxed),
            crossfade_secs: f32::from_bits(
                self.atomics.crossfade_bits.load(Ordering::Relaxed),
            )
            .max(0.0),
            error: m.error.clone(),
        }
    }
}

/// 4-point Catmull-Rom cubic interpolation for crisp resampling & Slowed/Nightcore playback.
#[inline(always)]
fn catmull_rom(y0: f32, y1: f32, y2: f32, y3: f32, t: f32) -> f32 {
    let t2 = t * t;
    let t3 = t2 * t;
    0.5 * ((2.0 * y1)
        + (-y0 + y2) * t
        + (2.0 * y0 - 5.0 * y1 + 4.0 * y2 - y3) * t2
        + (-y0 + 3.0 * y1 - 3.0 * y2 + y3) * t3)
}

#[inline(always)]
fn sample_mono_from_snap(snap: &crate::streamer::PcmPageSnapshot, idx: usize) -> Option<f32> {
    let off = (idx % crate::streamer::CHUNK_FRAMES) * 2;
    let c = snap.get(&(idx / crate::streamer::CHUNK_FRAMES))?;
    (off + 1 < c.len()).then(|| 0.5 * (c[off] + c[off + 1]))
}

#[inline(always)]
fn sample_cubic_from_snap(
    snap: &crate::streamer::PcmPageSnapshot,
    pos: f64,
) -> Option<(f32, f32)> {
    if pos < 0.0 || !pos.is_finite() {
        return None;
    }
    let idx = pos.floor() as usize;
    let frac = (pos - idx as f64) as f32;
    let fetch = |f_idx: usize| -> Option<(f32, f32)> {
        let off = (f_idx % crate::streamer::CHUNK_FRAMES) * 2;
        let c = snap.get(&(f_idx / crate::streamer::CHUNK_FRAMES))?;
        (off + 1 < c.len()).then(|| (c[off], c[off + 1]))
    };
    let p1 = fetch(idx)?;
    let p2 = fetch(idx + 1).unwrap_or(p1);
    let p0 = if idx > 0 {
        fetch(idx - 1).unwrap_or(p1)
    } else {
        p1
    };
    let p3 = fetch(idx + 2).unwrap_or(p2);
    Some((
        catmull_rom(p0.0, p1.0, p2.0, p3.0, frac),
        catmull_rom(p0.1, p1.1, p2.1, p3.1, frac),
    ))
}

const MAX_STREAM_RECOVERY_RETRIES: u8 = 2;

fn stream_recovery_backoff(attempt: u8, is_transient: bool) -> Duration {
    if is_transient {
        match attempt {
            1 => Duration::from_millis(600),
            _ => Duration::from_millis(1_500),
        }
    } else {
        match attempt {
            1 => Duration::from_millis(400),
            _ => Duration::from_millis(1_000),
        }
    }
}

/// Detects transient network, CDN, rate-limit, and chunk-stall errors that should trigger
/// short-backoff retries (preserving position) rather than skipping or blacklisting a track.
/// Computes a compact audio feature profile (`crest_factor`, `bass_ratio`,
/// `spectral_centroid_hz`, `energy`) by sampling up to 12 evenly spaced 2048-sample windows.
fn compute_track_audio_profile(
    buffer: &crate::streamer::TrackAudioBuffer,
    lufs: f32,
    true_peak_db: f32,
) -> Option<rc_core::TrackAudioProfile> {
    use rustfft::FftPlanner;
    use rustfft::num_complex::Complex;

    const WIN: usize = 2048;
    let total = buffer.total_frames();
    let sr = buffer.sample_rate.max(8_000) as f32;
    if total < WIN * 2 {
        return None;
    }
    let mut planner = FftPlanner::<f32>::new();
    let fft = planner.plan_fft_forward(WIN);
    let mut scratch = vec![Complex::new(0.0f32, 0.0f32); WIN];

    let max_windows = 12usize;
    let step = ((total - WIN) / max_windows).max(WIN);
    let mut win_count = 0usize;
    let mut rms_sum = 0.0f32;
    let mut max_abs = 0.0f32;
    let mut bass_ratio_sum = 0.0f32;
    let mut centroid_sum = 0.0f32;

    let mut start = WIN / 2;
    while start + WIN <= total && win_count < max_windows {
        if !buffer.has_frame(start) || !buffer.has_frame(start + WIN - 1) {
            start += step;
            continue;
        }
        let mut sq = 0.0f32;
        let mut valid = true;
        for (i, slot) in scratch.iter_mut().enumerate().take(WIN) {
            let Some((l, r)) = buffer.read_frame(start + i) else {
                valid = false;
                break;
            };
            let mono = 0.5 * (l + r);
            if mono.abs() > max_abs {
                max_abs = mono.abs();
            }
            sq += mono * mono;
            let hann = 0.5 * (1.0 - (2.0 * std::f32::consts::PI * i as f32 / (WIN as f32)).cos());
            *slot = Complex::new(mono * hann, 0.0);
        }
        if !valid {
            start += step;
            continue;
        }
        let rms = (sq / WIN as f32).sqrt();
        if rms < 0.005 {
            start += step;
            continue;
        }
        rms_sum += rms;
        fft.process(&mut scratch);

        let nyq_bins = WIN / 2;
        let bin_hz = sr / WIN as f32;
        let mut total_mag = 0.0f32;
        let mut bass_mag = 0.0f32;
        let mut weighted_hz = 0.0f32;
        for (k, c) in scratch.iter().take(nyq_bins).enumerate().skip(1) {
            let hz = k as f32 * bin_hz;
            let mag = (c.re * c.re + c.im * c.im).sqrt();
            total_mag += mag;
            weighted_hz += hz * mag;
            if hz <= 160.0 {
                bass_mag += mag;
            }
        }
        if total_mag > 1e-6 {
            bass_ratio_sum += (bass_mag / total_mag).clamp(0.0, 1.0);
            centroid_sum += (weighted_hz / total_mag).clamp(50.0, 16_000.0);
            win_count += 1;
        }
        start += step;
    }

    if win_count == 0 {
        return None;
    }
    let avg_rms = (rms_sum / win_count as f32).max(1e-5);
    let crest_factor = (20.0 * (max_abs.max(avg_rms) / avg_rms).log10()).clamp(0.0, 40.0);
    let bass_ratio = (bass_ratio_sum / win_count as f32).clamp(0.0, 1.0);
    let centroid = (centroid_sum / win_count as f32).clamp(50.0, 16_000.0);
    // Composite energy combines loudness (-22..-6 LUFS), compression (low crest), and brightness.
    let lufs_norm = ((lufs + 22.0) / 16.0).clamp(0.0, 1.0);
    let dyn_norm = (1.0 - (crest_factor - 6.0) / 14.0).clamp(0.0, 1.0);
    let energy = (0.55 * lufs_norm + 0.25 * dyn_norm + 0.20 * bass_ratio).clamp(0.0, 1.0);

    let mut p = rc_core::TrackAudioProfile {
        integrated_lufs: lufs,
        true_peak_db,
        crest_factor,
        bass_ratio,
        spectral_centroid_hz: centroid,
        energy,
    };
    p.sanitize();
    Some(p)
}

fn is_transient_stream_error(err: &str) -> bool {
    let low = err.to_lowercase();
    if crate::queue::is_permanent_unavailable_error(&low) {
        return false;
    }
    low.contains("transient")
        || low.contains("таймаут")
        || low.contains("превышено время")
        || low.contains("timeout")
        || low.contains("timed out")
        || low.contains("dns")
        || low.contains("прокси")
        || low.contains("proxy")
        || low.contains("proxy error")
        || low.contains("connection reset")
        || low.contains("tls/tcp reset")
        || low.contains("(10054)")
        || low.contains("connection refused")
        || low.contains("tcp refused")
        || low.contains("tcp error")
        || low.contains("connection aborted")
        || low.contains("network is unreachable")
        || low.contains("network error")
        || low.contains("network (")
        || low.contains("нет соединения")
        || low.contains("broken pipe")
        || low.contains("unexpected eof")
        || low.contains("early eof")
        || low.contains("tls eof")
        || low.contains("tls timeout")
        || low.contains("tls handshake")
        || low.contains("route budget timeout")
        || low.contains("rebuffer")
        || low.contains("rate limit")
        || low.contains("http 429")
        || low.contains("429")
        || low.contains("http 500")
        || low.contains("http 502")
        || low.contains("http 503")
        || low.contains("http 504")
        || low.contains("http 520")
        || low.contains("http 521")
        || low.contains("http 522")
        || low.contains("http 523")
        || low.contains("http 524")
        || low.contains("empty segment body")
        || low.contains("incomplete hls pcm")
        || low.contains("decode_task")
}

#[inline]
fn clamp_speed(speed: f32) -> f64 {
    if speed.is_finite() {
        speed.clamp(0.50, 1.50) as f64
    } else {
        1.0
    }
}

fn pick_output_device(desired_name: Option<&str>) -> Option<(cpal::Device, bool)> {
    let host = cpal::default_host();
    if let Some(want) = desired_name
        && let Ok(devs) = host.output_devices()
    {
        for d in devs {
            if d.name().ok().as_deref() == Some(want) {
                return Some((d, false));
            }
        }
        return host.default_output_device().map(|d| (d, true));
    }
    host.default_output_device().map(|d| (d, false))
}

/// Registers the calling CPAL audio callback thread with Windows MMCSS (`"Pro Audio"`)
/// once per thread so wireless USB/Bluetooth headsets (e.g. Logitech G435) are not starved
/// by UI/background scheduling spikes.
#[cfg(target_os = "windows")]
#[inline]
fn ensure_pro_audio_thread_priority() {
    thread_local! {
        static MMCSS_REGISTERED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }
    MMCSS_REGISTERED.with(|flag| {
        if !flag.get() {
            flag.set(true);
            #[link(name = "avrt")]
            unsafe extern "system" {
                fn AvSetMmThreadCharacteristicsW(
                    task_name: *const u16,
                    task_index: *mut u32,
                ) -> isize;
            }
            // "Pro Audio\0" UTF-16
            const TASK: [u16; 10] = [
                b'P' as u16,
                b'r' as u16,
                b'o' as u16,
                b' ' as u16,
                b'A' as u16,
                b'u' as u16,
                b'd' as u16,
                b'i' as u16,
                b'o' as u16,
                0,
            ];
            let mut task_idx: u32 = 0;
            unsafe {
                let _ = AvSetMmThreadCharacteristicsW(TASK.as_ptr(), &mut task_idx);
            }
        }
    });
}

#[cfg(not(target_os = "windows"))]
#[inline]
fn ensure_pro_audio_thread_priority() {}

/// Real-time CPAL output supervisor with automatic device hot-swap recovery (Bluetooth / USB DAC switch).
fn spawn_cpal_output_thread(
    atomics: Arc<AtomicAudioParams>,
    shared: Arc<Mutex<SharedBuffers>>,
    alive: Arc<AtomicBool>,
    device_watch_tx: tokio::sync::watch::Sender<AudioDeviceStatus>,
) {
    let _ = std::thread::Builder::new()
        .name("rc-audio-output".to_string())
        .spawn(move || {
            let mut default_buffer_device: Option<String> = None;
            let mut disconnect_seq: u64 = 0;
            let mut had_active_device = false;
            while alive.load(Ordering::Relaxed) {
                let desired = shared.lock().desired_device.clone();
                let Some((device, is_fallback)) = pick_output_device(desired.as_deref()) else {
                    if had_active_device {
                        disconnect_seq = disconnect_seq.saturating_add(1);
                        had_active_device = false;
                    }
                    let _ = device_watch_tx.send(AudioDeviceStatus {
                        actual_device: None,
                        desired_device: desired,
                        is_fallback: false,
                        health: AudioDeviceHealth::NoOutputDevice,
                        disconnected_event_seq: disconnect_seq,
                    });
                    std::thread::sleep(Duration::from_millis(800));
                    continue;
                };
                let active_dev_name = device.name().ok();
                let Ok(supported) = device.default_output_config() else {
                    let _ = device_watch_tx.send(AudioDeviceStatus {
                        actual_device: active_dev_name,
                        desired_device: desired,
                        is_fallback,
                        health: AudioDeviceHealth::StreamError(
                            rc_net::loc(
                                "Could not get audio output configuration",
                                "Не удалось получить конфигурацию аудиовыхода",
                            )
                            .into(),
                        ),
                        disconnected_event_seq: disconnect_seq,
                    });
                    std::thread::sleep(Duration::from_millis(800));
                    continue;
                };

                let out_channels = supported.channels() as usize;
                let out_sr = supported.sample_rate().0;
                if out_channels == 0 || out_sr == 0 {
                    let _ = device_watch_tx.send(AudioDeviceStatus {
                        actual_device: active_dev_name,
                        desired_device: desired,
                        is_fallback,
                        health: AudioDeviceHealth::StreamError(
                            rc_net::loc(
                                "Audio device reported invalid parameters (0 channels / 0 Hz)",
                                "Аудиоустройство сообщило некорректные параметры (0 каналов / 0 Гц)",
                            )
                            .into(),
                        ),
                        disconnected_event_seq: disconnect_seq,
                    });
                    std::thread::sleep(Duration::from_millis(800));
                    continue;
                }
                let device_key = active_dev_name.clone().unwrap_or_default();
                let fixed_buffer = default_buffer_device.as_deref() != Some(device_key.as_str());
                let initial_cfg = shared.lock().dsp_cfg.clone();
                let mut dsp = DspProcessor::new(out_sr, initial_cfg);
                let mut wsola = WsolaStretcher::new(out_sr);
                let (mut cached_buf, mut cached_buf_gen, mut cached_buf_track_id) = {
                    let s = shared.lock();
                    (s.buffer.clone(), s.buffer_gen, s.buffer_track_id)
                };
                let mut mix_next: Option<(u64, Arc<TrackAudioBuffer>)> = None;
                let mut current_speed: f64 = clamp_speed(dsp.config.speed);
                let mut preserve_pitch: bool = dsp.config.preserve_pitch;
                let mut prev_use_wsola = preserve_pitch && (current_speed - 1.0).abs() > 0.01;

                let stream_broken = Arc::new(AtomicBool::new(false));
                let broken_cb = stream_broken.clone();
                let atomics_cb = atomics.clone();
                let shared_cb = shared.clone();

                atomics.device_dirty.store(false, Ordering::Release);

                // WASAPI may stop delivering callbacks without reporting a device error.
                let heartbeat = Arc::new(AtomicU64::new(0));
                let callback_heartbeat = heartbeat.clone();
                let mut silent_frames = 0usize;
                let mut playback_generation = u64::MAX;
                let mut micro_fade = 0.0f32;
                let mut pause_fade = 0.0f32;
                let mut smoothed_gain = 0.0f32;
                let mut last_out_l = 0.0f32;
                let mut last_out_r = 0.0f32;
                let mut was_playing = false;
                let mut spec_quiet = true;
                let micro_fade_step = 1.0 / (out_sr as f32 * 0.008).max(1.0);
                let mut mixed_micros = 0u64;
                let mut smoothed_latency_us = 0.0_f64;
                let render = move |data: &mut [f32], hw_latency_us: u64| {
                    ensure_pro_audio_thread_priority();
                    callback_heartbeat.fetch_add(1, Ordering::Relaxed);
                    // Lock-free hot path: try_lock only when updating buffer pointer or DSP config!
                    let stamped = atomics_cb.playhead_frames_bits.load(Ordering::Acquire);
                    let generation = stamped >> 44;
                    if playback_generation != generation {
                        playback_generation = generation;
                        micro_fade = 0.0;
                        pause_fade = 0.0;
                        last_out_l = 0.0;
                        last_out_r = 0.0;
                        dsp.reset_state();
                        wsola.reset();
                        silent_frames = 0;
                        mixed_micros = 0;
                        smoothed_latency_us = 0.0;
                    }
                    if let Some(mut st) = shared_cb.try_lock() {
                        let need_swap = match (&cached_buf, &st.buffer) {
                            (Some(a), Some(b)) => !Arc::ptr_eq(a, b),
                            (None, None) => false,
                            _ => true,
                        };
                        if need_swap && st.retired_buffer.is_none() {
                            let next = st.buffer.clone();
                            cached_buf_gen = st.buffer_gen;
                            cached_buf_track_id = st.buffer_track_id;
                            st.retired_buffer = std::mem::replace(&mut cached_buf, next);
                            dsp.reset_state();
                            wsola.reset();
                            micro_fade = 0.0;
                            pause_fade = 0.0;
                            last_out_l = 0.0;
                            last_out_r = 0.0;
                        }
                        let next_changed = match (&mix_next, &st.mix_next) {
                            (Some((_, a)), Some((_, b))) => !Arc::ptr_eq(a, b),
                            (None, None) => false,
                            _ => true,
                        };
                        if next_changed && st.retired_mix.is_none() {
                            let next = st.mix_next.clone();
                            st.retired_mix = std::mem::replace(&mut mix_next, next);
                            mixed_micros = 0;
                        }
                        if atomics_cb.dsp_dirty.swap(false, Ordering::AcqRel) {
                            let cfg = st.dsp_cfg.clone();
                            let next_speed = clamp_speed(cfg.speed);
                            let next_preserve = cfg.preserve_pitch;
                            let next_use_wsola = next_preserve && (next_speed - 1.0).abs() > 0.01;
                            if next_preserve != preserve_pitch || next_use_wsola != prev_use_wsola {
                                wsola.reset();
                            }
                            current_speed = next_speed;
                            preserve_pitch = next_preserve;
                            prev_use_wsola = next_use_wsola;
                            let eff_xfade = if cfg.sweet_fades {
                                cfg.crossfade_secs.max(4.5)
                            } else {
                                cfg.crossfade_secs
                            };
                            atomics_cb.crossfade_bits.store(
                                eff_xfade.clamp(0.0, 12.0).to_bits(),
                                Ordering::Relaxed,
                            );
                            atomics_cb
                                .skip_silence
                                .store(cfg.skip_silence || cfg.sweet_fades, Ordering::Relaxed);
                            dsp.apply_config(cfg);
                        }
                    }

                    let gm = atomics_cb.game_mode.load(Ordering::Relaxed);
                    let spec_on = !gm && atomics_cb.spectrum_active.load(Ordering::Relaxed);
                    dsp.fft_enabled = spec_on;
                    dsp.set_track_loudness(atomics_cb.track_lufs());

                    let vol = atomics_cb.volume();
                    let muted = atomics_cb.muted.load(Ordering::Relaxed);
                    let gain = if muted { 0.0 } else { vol * vol };

                    let is_playing = atomics_cb.is_playing.load(Ordering::Relaxed);
                    if !is_playing || cached_buf.is_none() {
                        if was_playing {
                            was_playing = false;
                            micro_fade = 0.0;
                        }
                        if pause_fade > 1e-5 {
                            for frame in data.chunks_mut(out_channels) {
                                pause_fade = (pause_fade - micro_fade_step).max(0.0);
                                let fl = last_out_l * pause_fade;
                                let fr = last_out_r * pause_fade;
                                if out_channels == 1 {
                                    frame[0] = 0.5 * (fl + fr);
                                } else {
                                    frame[0] = fl;
                                    frame[1] = fr;
                                    for extra in &mut frame[2..] {
                                        *extra = 0.0;
                                    }
                                }
                            }
                            if pause_fade <= 1e-5 {
                                pause_fade = 0.0;
                                last_out_l = 0.0;
                                last_out_r = 0.0;
                            }
                        } else {
                            data.fill(0.0);
                        }
                        if spec_on && !spec_quiet {
                            let mut any_nonzero = false;
                            for v in &mut dsp.spectrum {
                                *v *= 0.86;
                                if *v < 1e-4 {
                                    *v = 0.0;
                                } else {
                                    any_nonzero = true;
                                }
                            }
                            let mut decay_flush = |x: &mut f32| {
                                *x *= 0.86;
                                if *x < 1e-4 {
                                    *x = 0.0;
                                } else {
                                    any_nonzero = true;
                                }
                            };
                            decay_flush(&mut dsp.sub_bass_energy);
                            decay_flush(&mut dsp.kick_energy);
                            decay_flush(&mut dsp.mid_energy);
                            decay_flush(&mut dsp.high_energy);
                            decay_flush(&mut dsp.rms_energy);
                            atomics_cb.write_spectrum(&dsp.spectrum);
                            atomics_cb.write_sub_bass(dsp.sub_bass_energy);
                            atomics_cb.write_kick_energy(dsp.kick_energy);
                            atomics_cb.write_mid_energy(dsp.mid_energy);
                            atomics_cb.write_high_energy(dsp.high_energy);
                            atomics_cb.write_rms_energy(dsp.rms_energy);
                            if !any_nonzero {
                                spec_quiet = true;
                            }
                        }
                        atomics_cb.output_latency_micros.store(0, Ordering::Relaxed);
                        return;
                    }
                    spec_quiet = false;

                    if !was_playing {
                        was_playing = true;
                        micro_fade = 0.0;
                        pause_fade = 1.0;
                        smoothed_gain = gain;
                    }

                    let active_gen = atomics_cb.active_load_gen.load(Ordering::Acquire);
                    // Stale deck guard: never render audio or emit EOF/TrackEnded for a previous track's buffer.
                    if cached_buf_gen != Some(active_gen) {
                        data.fill(0.0);
                        return;
                    }
                    let Some(ref buf_arc) = cached_buf else {
                        data.fill(0.0);
                        return;
                    };
                    if buf_arc.cancelled.load(Ordering::Acquire) {
                        data.fill(0.0);
                        return;
                    }

                    // Snapshot resident PCM pages ONCE for the entire realtime block (zero per-frame locks!).
                    let page_snap = buf_arc.try_snapshot_pages();
                    let next_page_snap = mix_next
                        .as_ref()
                        .and_then(|(_, next)| next.try_snapshot_pages());

                    let in_sr = buf_arc.sample_rate as f64;
                    let pitch_step = in_sr / out_sr as f64;
                    let step = pitch_step * current_speed;
                    let use_wsola = preserve_pitch && (current_speed - 1.0).abs() > 0.01;
                    let fully_loaded = buf_arc.fully_loaded.load(Ordering::Acquire);
                    let known_total = buf_arc.total_frames();
                    let mut pos = AtomicAudioParams::position(stamped);
                    let mut finished_now = false;
                    let mut live_xfade_prog = 0.0_f32;
                    let mut live_xfade_target = 0u64;

                    let loop_a = f64::from_bits(atomics_cb.loop_a_bits.load(Ordering::Relaxed));
                    let loop_b = f64::from_bits(atomics_cb.loop_b_bits.load(Ordering::Relaxed));
                    let has_ab = loop_a.is_finite() && loop_b.is_finite() && loop_b > loop_a + 0.2;
                    let cb_load_gen = cached_buf_gen.unwrap_or(0);
                    let cb_track_id = cached_buf_track_id.unwrap_or(0);
                    let xfade = f32::from_bits(atomics_cb.crossfade_bits.load(Ordering::Relaxed)) as f64;
                    let skip_sil = atomics_cb.skip_silence.load(Ordering::Relaxed);
                    let mut rendered_frames = 0u64;

                    for frame in data.chunks_mut(out_channels) {
                        if has_ab && (pos / in_sr) >= loop_b {
                            pos = loop_a * in_sr;
                            wsola.reset();
                        }
                        let idx = pos.floor() as usize;
                        let (mut raw_l, mut raw_r) = if use_wsola {
                            if let Some(ref snap) = page_snap
                                && sample_mono_from_snap(snap, idx).is_some()
                                && let Some((l, r)) = wsola.process_frame(
                                    pos,
                                    pitch_step,
                                    known_total,
                                    |p| sample_cubic_from_snap(snap, p),
                                    |i| sample_mono_from_snap(snap, i),
                                )
                            {
                                rendered_frames += 1;
                                if skip_sil && l.abs() < 0.004 && r.abs() < 0.004 {
                                    silent_frames += 1;
                                    let pos_s = pos / in_sr;
                                    if pos_s < 12.0 {
                                        pos += step * 4.0;
                                        wsola.reset();
                                        (0.0, 0.0)
                                    } else if fully_loaded
                                        && known_total > 0
                                        && ((known_total as f64 - pos) / in_sr) < 10.0
                                        && silent_frames > (out_sr as usize / 2)
                                    {
                                        finished_now = true;
                                        (0.0, 0.0)
                                    } else {
                                        pos += step;
                                        (l, r)
                                    }
                                } else {
                                    silent_frames = 0;
                                    pos += step;
                                    (l, r)
                                }
                            } else if fully_loaded && known_total > 0 && idx + 1 >= known_total {
                                finished_now = true;
                                (0.0, 0.0)
                            } else {
                                (0.0, 0.0)
                            }
                        } else if let Some(ref snap) = page_snap
                            && let Some((l, r)) = if (step - 1.0).abs() < 1e-6
                                && (pos - idx as f64).abs() < 1e-4
                            {
                                buf_arc.read_frame_from(snap, idx)
                            } else {
                                buf_arc.read_cubic_window_from(snap, idx).map(|win| {
                                    let frac = (pos - idx as f64) as f32;
                                    (
                                        catmull_rom(win[0].0, win[1].0, win[2].0, win[3].0, frac),
                                        catmull_rom(win[0].1, win[1].1, win[2].1, win[3].1, frac),
                                    )
                                })
                            }
                        {
                            rendered_frames += 1;
                            if skip_sil && l.abs() < 0.004 && r.abs() < 0.004 {
                                silent_frames += 1;
                                let pos_s = pos / in_sr;
                                if pos_s < 12.0 {
                                    pos += step * 4.0;
                                    // Mute fast-forwarded leading silence instead of playing quiet intros at 4x pitch.
                                    (0.0, 0.0)
                                } else if fully_loaded
                                    && known_total > 0
                                    && ((known_total as f64 - pos) / in_sr) < 10.0
                                    && silent_frames > (out_sr as usize / 2)
                                {
                                    finished_now = true;
                                    (0.0, 0.0)
                                } else {
                                    pos += step;
                                    (l, r)
                                }
                            } else {
                                silent_frames = 0;
                                pos += step;
                                (l, r)
                            }
                        } else if fully_loaded && known_total > 0 && idx + 1 >= known_total {
                            finished_now = true;
                            (0.0, 0.0)
                        } else {
                            // Still buffering target chunk (e.g. mid-seek on HLS) — output silence cleanly
                            (0.0, 0.0)
                        };

                        if fully_loaded
                            && xfade > 0.25
                            && !has_ab
                            && idx < known_total
                            && let Some((next_tid, next)) = mix_next.as_ref()
                            && !next.cancelled.load(Ordering::Acquire)
                            && let Some(ref n_snap) = next_page_snap
                        {
                            let smart_mix = atomics_cb.smart_mix.load(Ordering::Relaxed);
                            let eff_end = if smart_mix {
                                let out_ms = buf_arc.smart_mix_outro_ms.load(Ordering::Relaxed);
                                if out_ms != u32::MAX && out_ms > 0 {
                                    ((out_ms as f64 / 1000.0) * in_sr)
                                        .round()
                                        .min(known_total as f64) as usize
                                } else {
                                    known_total
                                }
                            } else {
                                known_total
                            };
                            let next_intro_s = if smart_mix {
                                let in_ms = next.smart_mix_intro_ms.load(Ordering::Relaxed);
                                if in_ms != u32::MAX && in_ms > 0 {
                                    (in_ms as f64) / 1000.0
                                } else {
                                    0.0
                                }
                            } else {
                                0.0
                            };
                            let end_secs = eff_end as f64 / in_sr;
                            let next_avail_secs = (next.duration_secs() - next_intro_s).max(1.0);
                            let overlap = xfade
                                .min(end_secs / 2.0)
                                .min(next_avail_secs / 2.0);
                            let remaining = (eff_end as f64 - idx as f64) / in_sr;
                            let begun = overlap - remaining;
                            if begun > 0.0 && (mixed_micros > 0 || begun < 0.1) {
                                let next_secs = next_intro_s + begun;
                                let next_pos = next_secs * f64::from(next.sample_rate);
                                if let Some(window) =
                                    next.read_cubic_window_from(n_snap, next_pos as usize)
                                {
                                    let frac = next_pos.fract() as f32;
                                    let l = catmull_rom(
                                        window[0].0,
                                        window[1].0,
                                        window[2].0,
                                        window[3].0,
                                        frac,
                                    );
                                    let r = catmull_rom(
                                        window[0].1,
                                        window[1].1,
                                        window[2].1,
                                        window[3].1,
                                        frac,
                                    );
                                    let mix_p = (begun / overlap).clamp(0.0, 1.0) as f32;
                                    let mix = crossfade_gains(mix_p);
                                    live_xfade_prog = mix_p;
                                    live_xfade_target = *next_tid;
                                    raw_l = raw_l * mix.0 + l * mix.1;
                                    raw_r = raw_r * mix.0 + r * mix.1;
                                    mixed_micros = ((next_secs + current_speed / f64::from(out_sr))
                                        * 1_000_000.0)
                                        as u64;
                                }
                                if smart_mix && eff_end < known_total && begun >= overlap {
                                    finished_now = true;
                                }
                            }
                        }

                        micro_fade = (micro_fade + micro_fade_step).min(1.0);
                        pause_fade = 1.0;
                        smoothed_gain +=
                            (gain - smoothed_gain).clamp(-micro_fade_step, micro_fade_step);
                        let (fl, fr) =
                            dsp.process_with_gain(raw_l, raw_r, smoothed_gain * micro_fade);
                        last_out_l = fl;
                        last_out_r = fr;

                        if out_channels == 1 {
                            frame[0] = 0.5 * (fl + fr);
                        } else {
                            frame[0] = fl;
                            frame[1] = fr;
                            for extra in &mut frame[2..] {
                                *extra = 0.0;
                            }
                        }
                    }

                    if use_wsola {
                        buf_arc.request_seek_frame(pos.floor().max(0.0) as usize);
                    }

                    // Retire both Arc page snapshots off the realtime thread without allocating.
                    let retire_snap = |snap: crate::streamer::PcmPageSnapshot,
                                       st: &mut SharedBuffers| {
                        if let Some(slot) = st.retired_pages.iter_mut().find(|s| s.is_none()) {
                            *slot = Some(snap);
                        }
                    };
                    let need_retire_cur = page_snap
                        .as_ref()
                        .is_some_and(|s| Arc::strong_count(s) == 1);
                    let need_retire_next = next_page_snap
                        .as_ref()
                        .is_some_and(|s| Arc::strong_count(s) == 1);
                    if (need_retire_cur || need_retire_next)
                        && let Some(mut st) = shared_cb.try_lock()
                    {
                        if let Some(snap) = page_snap
                            && Arc::strong_count(&snap) == 1
                        {
                            retire_snap(snap, &mut st);
                        }
                        if let Some(snap) = next_page_snap
                            && Arc::strong_count(&snap) == 1
                        {
                            retire_snap(snap, &mut st);
                        }
                    }

                    if rendered_frames == 0 && !finished_now && !fully_loaded {
                        buf_arc.underruns.fetch_add(1, Ordering::Relaxed);
                    }

                    let updated = AtomicAudioParams::encode_position(stamped, pos);
                    let advanced = atomics_cb
                        .playhead_frames_bits
                        .compare_exchange(stamped, updated, Ordering::AcqRel, Ordering::Acquire)
                        .is_ok();
                    if advanced {
                        atomics_cb
                            .buffering
                            .store(rendered_frames == 0 && !finished_now, Ordering::Release);
                        if rendered_frames > 0 {
                            atomics_cb.seeking.store(false, Ordering::Release);
                            // Effective lead between callback-end playhead and acoustic output:
                            // backend playback-minus-callback latency + half of the rendered block.
                            let block_us = rendered_frames * 1_000_000 / u64::from(out_sr);
                            let sample_lat_us =
                                hw_latency_us.saturating_add(block_us / 2).min(350_000) as f64;
                            if smoothed_latency_us <= 0.0 {
                                smoothed_latency_us = sample_lat_us;
                            } else {
                                smoothed_latency_us += (sample_lat_us - smoothed_latency_us) * 0.2;
                            }
                            atomics_cb.output_latency_micros.store(
                                smoothed_latency_us.round() as u64,
                                Ordering::Relaxed,
                            );
                        }
                        atomics_cb.rendered_micros.fetch_add(
                            rendered_frames * 1_000_000 / u64::from(out_sr),
                            Ordering::Relaxed,
                        );
                    }
                    if finished_now && advanced {
                        atomics_cb
                            .crossfade_live_progress_bits
                            .store(0f32.to_bits(), Ordering::Relaxed);
                        atomics_cb
                            .crossfade_live_target_id
                            .store(0, Ordering::Relaxed);
                        if cached_buf_gen == Some(atomics_cb.active_load_gen.load(Ordering::Acquire))
                        {
                            atomics_cb
                                .finished_load_gen
                                .store(cb_load_gen, Ordering::Release);
                            atomics_cb
                                .finished_track_id
                                .store(cb_track_id, Ordering::Release);
                            atomics_cb.finished_mix_track.store(
                                mix_next.as_ref().map_or(0, |(id, _)| *id),
                                Ordering::Release,
                            );
                            atomics_cb
                                .finished_mix_micros
                                .store(mixed_micros, Ordering::Release);
                            atomics_cb
                                .finished_playhead
                                .store(updated, Ordering::Release);
                            atomics_cb.wake_event_loop();
                        }
                    }
                    if !finished_now && advanced {
                        atomics_cb
                            .crossfade_live_progress_bits
                            .store(live_xfade_prog.to_bits(), Ordering::Relaxed);
                        atomics_cb
                            .crossfade_live_target_id
                            .store(live_xfade_target, Ordering::Relaxed);
                    }
                    if !spec_on {
                        atomics_cb.clear_spectrum();
                    } else {
                        atomics_cb.write_spectrum(&dsp.spectrum);
                        atomics_cb.write_sub_bass(dsp.sub_bass_energy);
                        atomics_cb.write_kick_energy(dsp.kick_energy);
                        atomics_cb.write_mid_energy(dsp.mid_energy);
                        atomics_cb.write_high_energy(dsp.high_energy);
                        atomics_cb.write_rms_energy(dsp.rms_energy);
                    }
                };
                let on_error = move |err| {
                    tracing::warn!("CPAL audio stream error (will hot-swap): {err}");
                    broken_cb.store(true, Ordering::Release);
                };
                let format = supported.sample_format();
                let mut cfg: cpal::StreamConfig = supported.into();
                if fixed_buffer {
                    // 80 ms aligned to 10 ms WASAPI periods prevents crackle/underrun on
                    // wireless USB/Bluetooth headsets (e.g. Logitech G435) during scheduling spikes.
                    cfg.buffer_size = cpal::BufferSize::Fixed(out_sr * 80 / 1000);
                }
                let stream_res = match format {
                    cpal::SampleFormat::F32 => {
                        let mut render = render;
                        device.build_output_stream(
                            &cfg,
                            move |data, info| render(data, callback_latency_us(info)),
                            on_error,
                            None,
                        )
                    }
                    cpal::SampleFormat::I16 => {
                        converted_output::<i16>(&device, &cfg, render, on_error)
                    }
                    cpal::SampleFormat::U16 => {
                        converted_output::<u16>(&device, &cfg, render, on_error)
                    }
                    cpal::SampleFormat::I32 => {
                        converted_output::<i32>(&device, &cfg, render, on_error)
                    }
                    cpal::SampleFormat::U32 => {
                        converted_output::<u32>(&device, &cfg, render, on_error)
                    }
                    cpal::SampleFormat::F64 => {
                        converted_output::<f64>(&device, &cfg, render, on_error)
                    }
                    _ => Err(cpal::BuildStreamError::StreamConfigNotSupported),
                };

                let Ok(stream) = stream_res else {
                    if fixed_buffer {
                        default_buffer_device = Some(device_key);
                        continue;
                    }
                    let _ = device_watch_tx.send(AudioDeviceStatus {
                        actual_device: active_dev_name,
                        desired_device: desired,
                        is_fallback,
                        health: AudioDeviceHealth::StreamError(
                            rc_net::loc(
                                "Failed to create WASAPI audio stream",
                                "Не удалось создать аудиопоток WASAPI",
                            )
                            .into(),
                        ),
                        disconnected_event_seq: disconnect_seq,
                    });
                    std::thread::sleep(Duration::from_millis(800));
                    continue;
                };
                if stream.play().is_err() {
                    if fixed_buffer {
                        default_buffer_device = Some(device_key);
                        continue;
                    }
                    let _ = device_watch_tx.send(AudioDeviceStatus {
                        actual_device: active_dev_name,
                        desired_device: desired,
                        is_fallback,
                        health: AudioDeviceHealth::StreamError(
                            rc_net::loc(
                                "Failed to start playback on audio device",
                                "Не удалось запустить воспроизведение на устройстве",
                            )
                            .into(),
                        ),
                        disconnected_event_seq: disconnect_seq,
                    });
                    std::thread::sleep(Duration::from_millis(800));
                    continue;
                }

                had_active_device = true;
                let _ = device_watch_tx.send(AudioDeviceStatus {
                    actual_device: active_dev_name.clone(),
                    desired_device: desired.clone(),
                    is_fallback,
                    health: if is_fallback {
                        AudioDeviceHealth::FallbackToDefault
                    } else {
                        AudioDeviceHealth::Ready
                    },
                    disconnected_event_seq: disconnect_seq,
                });

                let mut last_default_check = Instant::now();
                let mut last_callback = Instant::now();
                let mut previous_heartbeat = 0;
                while alive.load(Ordering::Relaxed) {
                    let retired = {
                        let mut buffers = shared.lock();
                        let retired_pages = std::mem::take(&mut buffers.retired_pages);
                        (
                            buffers.retired_buffer.take(),
                            buffers.retired_mix.take(),
                            retired_pages,
                        )
                    };
                    drop(retired);
                    let beat = heartbeat.load(Ordering::Relaxed);
                    if beat != previous_heartbeat || !atomics.is_playing.load(Ordering::Acquire) {
                        previous_heartbeat = beat;
                        last_callback = Instant::now();
                    } else if last_callback.elapsed() > Duration::from_secs(3) {
                        tracing::warn!("No output callbacks for three seconds, reopening the device");
                        if fixed_buffer { default_buffer_device = Some(device_key.clone()); }
                        break;
                    }
                    if stream_broken.load(Ordering::Acquire) {
                        disconnect_seq = disconnect_seq.saturating_add(1);
                        let _ = device_watch_tx.send(AudioDeviceStatus {
                            actual_device: active_dev_name.clone(),
                            desired_device: desired.clone(),
                            is_fallback,
                            health: AudioDeviceHealth::StreamError(
                                rc_net::loc(
                                    "Audio device disconnected",
                                    "Аудиоустройство отключилось",
                                )
                                .into(),
                            ),
                            disconnected_event_seq: disconnect_seq,
                        });
                        atomics.wake_event_loop();
                        break;
                    }
                    if atomics.device_dirty.load(Ordering::Acquire) {
                        break;
                    }
                    let playing_now = atomics.is_playing.load(Ordering::Relaxed);
                    let dev_check_interval = if playing_now {
                        Duration::from_millis(2500)
                    } else {
                        Duration::from_millis(4000)
                    };
                    if last_default_check.elapsed() >= dev_check_interval {
                        last_default_check = Instant::now();
                        if let Some(ref want) = desired {
                            // If running on fallback because preferred headphones were unplugged,
                            // check periodically if the preferred device has come back!
                            if is_fallback
                                && cpal::default_host()
                                    .output_devices()
                                    .ok()
                                    .is_some_and(|mut devs| {
                                        devs.any(|d| d.name().ok().as_deref() == Some(want.as_str()))
                                    })
                            {
                                tracing::info!(
                                    "Preferred audio device '{want}' returned -> rebuilding CPAL stream"
                                );
                                break;
                            }
                        } else {
                            // When using system default device, detect Windows default output hot-swap (e.g. Bluetooth)
                            let cur_default = cpal::default_host()
                                .default_output_device()
                                .and_then(|d| d.name().ok());
                            if cur_default != active_dev_name && cur_default.is_some() {
                                tracing::info!(
                                    "Detected Windows output device switch -> rebuilding CPAL stream"
                                );
                                break;
                            }
                        }
                    }
                    std::thread::sleep(Duration::from_millis(if playing_now { 40 } else { 250 }));
                }
                drop(stream);
            }
        });
}

fn crossfade_gains(progress: f32) -> (f32, f32) {
    let theta = progress.clamp(0.0, 1.0) * std::f32::consts::FRAC_PI_2;
    let (incoming, outgoing) = theta.sin_cos();
    (outgoing.clamp(0.0, 1.0), incoming.clamp(0.0, 1.0))
}

fn callback_latency_us(info: &cpal::OutputCallbackInfo) -> u64 {
    let ts = info.timestamp();
    ts.playback
        .duration_since(&ts.callback)
        .map(|d| (d.as_micros() as u64).min(350_000))
        .unwrap_or(0)
}

fn converted_output<T>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    mut render: impl FnMut(&mut [f32], u64) + Send + 'static,
    on_error: impl FnMut(cpal::StreamError) + Send + 'static,
) -> Result<cpal::Stream, cpal::BuildStreamError>
where
    T: cpal::SizedSample + cpal::FromSample<f32>,
{
    let frames = match config.buffer_size {
        cpal::BufferSize::Fixed(frames) => frames.clamp(1024, 8192) as usize,
        cpal::BufferSize::Default => 2048,
    };
    let mut scratch = vec![0.0; usize::from(config.channels) * frames];
    device.build_output_stream(
        config,
        move |data: &mut [T], info| {
            let hw_latency_us = callback_latency_us(info);
            for chunk in data.chunks_mut(scratch.len()) {
                let rendered = &mut scratch[..chunk.len()];
                render(rendered, hw_latency_us);
                for (out, sample) in chunk.iter_mut().zip(rendered) {
                    *out = T::from_sample(*sample);
                }
            }
        },
        on_error,
        None,
    )
}

/// Optional ListenBrainz single-track scrobble (`POST https://api.listenbrainz.org/1/submit-listens`).
async fn submit_listenbrainz_scrobble(
    net: &Arc<rc_net::NetClient>,
    token: &str,
    track: &Track,
) -> anyhow::Result<()> {
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let payload = serde_json::json!({
        "listen_type": "single",
        "payload": [{
            "listened_at": ts,
            "track_metadata": {
                "artist_name": track.user.display_name(),
                "track_name": track.title,
                "additional_info": {
                    "media_player": "Nimbus",
                    "origin_url": track.permalink_url.as_deref().unwrap_or("https://soundcloud.com")
                }
            }
        }]
    });
    let body = bytes::Bytes::from(serde_json::to_vec(&payload)?);
    let auth_hdr = format!("Token {token}");
    let _ = net
        .request(
            http::Method::POST,
            "https://api.listenbrainz.org/1/submit-listens",
            &[
                ("Authorization", auth_hdr.as_str()),
                ("Content-Type", "application/json"),
            ],
            Some(body),
        )
        .await?;
    Ok(())
}

#[cfg(test)]
mod batch_download_tests {
    use super::BatchDownloadProgress;

    #[test]
    fn cancellation_finishes_current_track_and_skips_next() {
        let mut p = BatchDownloadProgress::start(3);
        assert!(p.begin_track("first".into()));
        assert!(p.started_at.is_some());
        p.request_cancel();
        p.record_result(true);
        assert!(!p.begin_track("second".into()));
        assert!(p.finish());
        assert!(!p.active);
        assert_eq!(p.completed, 1);
        assert!(!p.cancel_requested);
    }

    #[test]
    fn failed_track_is_counted_and_next_track_can_start() {
        let mut p = BatchDownloadProgress::start(2);
        assert!(p.begin_track("first".into()));
        p.record_result(false);
        assert_eq!(p.last_failed.as_deref(), Some("first"));
        assert_eq!(p.failed, 1);
        assert!(p.begin_track("second".into()));
        p.record_result(true);
        p.request_cancel();
        assert!(!p.finish());
        assert_eq!(p.completed, 2);
        assert!(p.started_at.is_none());
        let fresh = BatchDownloadProgress::start(1);
        assert_eq!(fresh.failed, 0);
        assert!(fresh.last_failed.is_none());
    }
}
#[test]
fn callback_cannot_overwrite_a_seek_to_the_same_position() {
    let audio = AtomicAudioParams::new(0.5, false);
    audio.set_playhead(100.0);
    let reading = audio.playhead_frames_bits.load(Ordering::Acquire);
    audio.set_playhead(100.0);
    let advanced = AtomicAudioParams::encode_position(reading, 105.0);
    assert!(
        audio
            .playhead_frames_bits
            .compare_exchange(reading, advanced, Ordering::AcqRel, Ordering::Acquire,)
            .is_err()
    );
    assert_eq!(audio.playhead(), 100.0);
}

#[test]
fn hidden_window_background_loop_advances_once_and_handles_repeat_and_sleep() {
    use std::sync::atomic::AtomicUsize;

    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let tick = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!(
        "nimbus-hidden-bg-loop-{}-{tick}",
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
    let api = rc_core::SoundCloudApi::new(net, storage);
    let engine = AudioEngine::new(rt.handle().clone(), api, DspConfig::default(), false);
    let wakes = Arc::new(AtomicUsize::new(0));
    let wakes_c = wakes.clone();
    engine.set_ui_waker(Arc::new(move || {
        wakes_c.fetch_add(1, Ordering::SeqCst);
    }));

    // Seed two local-like tracks so advance_next doesn't hit network
    let make_track = |id: u64, title: &str| Track {
        id,
        title: title.to_string(),
        duration: 60_000,
        local_path: Some(root.join(format!("missing_{id}.mp3")).to_string_lossy().into_owned()),
        ..Default::default()
    };
    let expected_finish_gen = {
        let mut m = engine.meta.write();
        m.queue_state = crate::queue::QueueState::new(
            vec![make_track(1, "Track 1"), make_track(2, "Track 2")],
            1,
            true,
        );
        // Fisher-Yates shuffle pins starting track (Track 2) at index 0, Track 1 at index 1.
        assert_eq!(m.queue_state.current_index(), 0);
        assert_eq!(m.queue_state.current_track().map(|t| t.id), Some(2));
        m.repeat = RepeatMode::Off;
        m.auto_radio = false;
        m.auto_skip_errors = false;
        m.state = PlayState::Playing;
        engine.load_generation()
    };

    // Wait briefly for the background event thread to register itself
    std::thread::sleep(Duration::from_millis(60));

    // Simulate CPAL signaling track finish while NO UI frames are ever rendered!
    let cur_bits = engine.atomics.playhead_frames_bits.load(Ordering::Acquire);
    engine
        .atomics
        .finished_load_gen
        .store(expected_finish_gen, Ordering::Release);
    engine
        .atomics
        .finished_playhead
        .store(cur_bits, Ordering::Release);
    engine.atomics.wake_event_loop();

    let deadline = Instant::now() + Duration::from_secs(2);
    while (engine.meta.read().queue_state.current_index() == 0 || wakes.load(Ordering::SeqCst) == 0)
        && Instant::now() < deadline
    {
        std::thread::sleep(Duration::from_millis(20));
    }
    // Shuffle must advance from pinned index 0 (Track 2) to index 1 (Track 1) even with repeat disabled.
    assert_eq!(engine.meta.read().queue_state.current_index(), 1);
    assert_eq!(
        engine.meta.read().queue_state.current_track().map(|t| t.id),
        Some(1)
    );
    assert!(
        wakes.load(Ordering::SeqCst) >= 1,
        "UI waker must be notified on background advance"
    );
    std::thread::sleep(Duration::from_millis(160));
    assert_eq!(
        engine.meta.read().queue_state.current_index(),
        1,
        "must advance exactly once"
    );
    assert!(!engine.meta.read().queue_state.has_unplayed_shuffle_track());

    // Verify enqueue_radio_batch preserves exact API order [10, 11, 12] and rejects stale generation
    let gen_before = engine.radio_generation();
    assert!(engine.enqueue_radio_batch(
        gen_before,
        vec![make_track(10, "R1"), make_track(11, "R2"), make_track(12, "R3")]
    ));
    let ids: Vec<u64> = engine
        .meta
        .read()
        .queue_state
        .tracks_slice()
        .iter()
        .map(|t| t.id)
        .collect();
    assert_eq!(ids, vec![2, 1, 10, 11, 12]);
    assert!(
        !engine.enqueue_radio_batch(gen_before + 99, vec![make_track(20, "Stale")]),
        "stale radio generation must be ignored"
    );

    // Stop background threads cleanly
    engine._audio_thread_alive.store(false, Ordering::Release);
    engine.atomics.wake_event_loop();
    drop(engine);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn stress_100_rapid_track_switches_clear_ab_loop_and_preserve_session() {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let tick = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!(
        "nimbus-switch100-{}-{tick}",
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
    let engine = AudioEngine::new(rt.handle().clone(), api, DspConfig::default(), false);

    let tracks: Vec<Track> = (1..=101u64)
        .map(|id| Track {
            id,
            title: format!("Switch Track {id}"),
            duration: 180_000,
            ..Default::default()
        })
        .collect();

    engine.play_queue(tracks, 0);
    // Activate A-B loop on track #1
    engine.set_loop_a(Some(10.0));
    engine.set_loop_b(Some(25.0));
    assert_eq!(engine.ab_loop(), (Some(10.0), Some(25.0)));

    let t0 = Instant::now();
    for idx in 1..=100usize {
        engine.jump_to_queue_index(idx);
    }
    let switch_ms = t0.elapsed().as_secs_f64() * 1000.0;

    let snap = engine.snapshot();
    assert_eq!(snap.current_track.as_ref().map(|t| t.id), Some(101));
    assert_eq!(engine.meta.read().queue_state.current_index(), 100);
    assert_eq!(
        engine.ab_loop(),
        (None, None),
        "A-B loop must auto-clear on track switch"
    );
    assert!(
        snap.position_secs < 1.0,
        "new track must not inherit stale playhead position"
    );
    println!("[BENCH_SWITCH_100] elapsed_ms={switch_ms:.2}");

    engine._audio_thread_alive.store(false, Ordering::Release);
    engine.atomics.wake_event_loop();
    drop(engine);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn crossfade_gains_equal_power_conservation() {
    let (out0, in0) = crossfade_gains(0.0);
    assert!((out0 - 1.0).abs() < 1e-6 && in0.abs() < 1e-6);

    let (out1, in1) = crossfade_gains(1.0);
    assert!(out1.abs() < 1e-6 && (in1 - 1.0).abs() < 1e-6);

    let (out_mid, in_mid) = crossfade_gains(0.5);
    let half_sqrt = std::f32::consts::FRAC_1_SQRT_2;
    assert!((out_mid - half_sqrt).abs() < 1e-6 && (in_mid - half_sqrt).abs() < 1e-6);

    for step in 0..=100 {
        let t = step as f32 / 100.0;
        let (out_g, in_g) = crossfade_gains(t);
        let energy = out_g * out_g + in_g * in_g;
        assert!(
            (energy - 1.0).abs() < 1e-5,
            "t={t}: expected equal-power sum 1.0, got {energy}"
        );
        assert!((0.0..=1.0).contains(&out_g) && (0.0..=1.0).contains(&in_g));
    }

    // Out-of-range inputs clamp cleanly
    assert_eq!(crossfade_gains(-0.5), (1.0, 0.0));
    assert_eq!(crossfade_gains(1.5), (0.0, 1.0));
}

#[test]
fn speed_clamp_matches_spec_and_guards_non_finite() {
    assert_eq!(clamp_speed(0.1), 0.50);
    assert_eq!(clamp_speed(0.50), 0.50);
    assert_eq!(clamp_speed(0.85), 0.85_f32 as f64);
    assert_eq!(clamp_speed(1.50), 1.50);
    assert_eq!(clamp_speed(2.5), 1.50);
    assert_eq!(clamp_speed(f32::NAN), 1.0);
    assert_eq!(clamp_speed(f32::INFINITY), 1.0);
}

#[test]
fn seek_clears_stale_mix_state_and_bumps_generation() {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let tick = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!(
        "nimbus-seek-mix-reset-{}-{tick}",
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
    let engine = AudioEngine::new(rt.handle().clone(), api, DspConfig::default(), false);

    let buf_cur = TrackAudioBuffer::new(48_000, 60.0).unwrap();
    let buf_next = TrackAudioBuffer::new(48_000, 60.0).unwrap();
    {
        let mut s = engine.shared.lock();
        s.buffer = Some(buf_cur);
        s.buffer_track_id = Some(1);
        s.mix_next = Some((2, buf_next));
    }
    engine.atomics.finished_mix_micros.store(123_456, Ordering::Release);
    engine.atomics.finished_mix_track.store(2, Ordering::Release);
    engine.atomics.finished_playhead.store(999, Ordering::Release);
    let gen_before = engine.atomics.playhead_frames_bits.load(Ordering::Acquire) >> 44;

    engine.seek_seconds(12.5);

    assert!(engine.shared.lock().mix_next.is_none(), "seek must clear mix_next");
    assert_eq!(engine.atomics.finished_mix_micros.load(Ordering::Acquire), 0);
    assert_eq!(engine.atomics.finished_mix_track.load(Ordering::Acquire), 0);
    assert_eq!(engine.atomics.finished_playhead.load(Ordering::Acquire), u64::MAX);
    let gen_after = engine.atomics.playhead_frames_bits.load(Ordering::Acquire) >> 44;
    assert_ne!(gen_before, gen_after, "seek must bump playback_generation for micro-fade/DSP reset");

    engine._audio_thread_alive.store(false, Ordering::Release);
    engine.atomics.wake_event_loop();
    drop(engine);
    let _ = std::fs::remove_dir_all(&root);
}

#[cfg(test)]
mod regression_tests {
    use super::*;

    fn setup_test_engine(prefix: &str) -> (tokio::runtime::Runtime, Arc<AudioEngine>, PathBuf) {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let tick = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "nimbus-{prefix}-{}-{tick}",
            std::process::id()
        ));
        std::fs::create_dir_all(&root).unwrap();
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
        let engine = AudioEngine::new(rt.handle().clone(), api, DspConfig::default(), false);
        (rt, engine, root)
    }

    fn teardown_test_engine(engine: Arc<AudioEngine>, root: PathBuf) {
        engine._audio_thread_alive.store(false, Ordering::Release);
        engine.atomics.wake_event_loop();
        drop(engine);
        let _ = std::fs::remove_dir_all(&root);
    }

    fn write_test_wav(path: &std::path::Path, sample_rate: u32, secs: f64) {
        let frames = (sample_rate as f64 * secs).round() as usize;
        let data_len = (frames * 4) as u32;
        let mut out = Vec::with_capacity(44 + data_len as usize);
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&(36 + data_len).to_le_bytes());
        out.extend_from_slice(b"WAVEfmt ");
        out.extend_from_slice(&16u32.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&2u16.to_le_bytes());
        out.extend_from_slice(&sample_rate.to_le_bytes());
        out.extend_from_slice(&(sample_rate * 4).to_le_bytes());
        out.extend_from_slice(&4u16.to_le_bytes());
        out.extend_from_slice(&16u16.to_le_bytes());
        out.extend_from_slice(b"data");
        out.extend_from_slice(&data_len.to_le_bytes());
        let sample = (0.2_f32 * 32767.0) as i16;
        for _ in 0..frames {
            out.extend_from_slice(&sample.to_le_bytes());
            out.extend_from_slice(&sample.to_le_bytes());
        }
        std::fs::write(path, out).unwrap();
    }

    #[test]
    fn shuffle_snapshot_updates_immediately_and_unshuffle_restores_order() {
        let (_rt, engine, root) = setup_test_engine("shuffle-snap");
        let tracks: Vec<Track> = (1..=12)
            .map(|id| Track {
                id,
                title: format!("T{id}"),
                duration: 120_000,
                local_path: Some(root.join(format!("none_{id}.mp3")).to_string_lossy().into_owned()),
                ..Default::default()
            })
            .collect();
        let original_ids: Vec<u64> = tracks.iter().map(|t| t.id).collect();
        engine.meta.write().queue_state = crate::queue::QueueState::new(tracks, 3, false);

        let before = engine.snapshot();
        assert!(!before.shuffle);
        assert_eq!(before.queue_index, 3);
        assert_eq!(before.current_track.as_ref().map(|t| t.id), Some(4));

        engine.toggle_shuffle();
        let after = engine.snapshot();
        assert!(after.shuffle);
        assert_eq!(after.queue_index, 0, "current track must be pinned at index 0");
        assert_eq!(after.current_track.as_ref().map(|t| t.id), Some(4));
        let shuffled_ids: Vec<u64> = after.queue.iter().map(|t| t.id).collect();
        assert_ne!(shuffled_ids, original_ids, "snapshot queue must immediately reflect shuffled order");

        // Unshuffle restores original order while keeping current track selected.
        engine.toggle_shuffle();
        let restored = engine.snapshot();
        assert!(!restored.shuffle);
        let restored_ids: Vec<u64> = restored.queue.iter().map(|t| t.id).collect();
        assert_eq!(restored_ids, original_ids);
        assert_eq!(restored.current_track.as_ref().map(|t| t.id), Some(4));
        assert_eq!(restored.queue_index, 3);

        teardown_test_engine(engine, root);
    }

    #[test]
    fn stale_load_generation_cannot_overwrite_newer_track() {
        let (_rt, engine, root) = setup_test_engine("stale-gen");
        let wav_a = root.join("track_a.wav");
        let wav_b = root.join("track_b.wav");
        write_test_wav(&wav_a, 8000, 0.25);
        write_test_wav(&wav_b, 8000, 0.25);

        let track_a = Track {
            id: 101,
            title: "Track A".into(),
            duration: 1_000,
            local_path: Some(wav_a.to_string_lossy().into_owned()),
            ..Default::default()
        };
        let track_b = Track {
            id: 202,
            title: "Track B".into(),
            duration: 1_000,
            local_path: Some(wav_b.to_string_lossy().into_owned()),
            ..Default::default()
        };

        let gen_old = engine.load_generation();
        engine.play_queue(vec![track_a.clone(), track_b], 1);
        let gen_new = engine.load_generation();
        assert!(gen_new > gen_old, "play_queue must bump load_generation");

        // Attempt to start stale load for Track A using the old generation token.
        engine.start_loading_track_for_gen(track_a, None, gen_old, None);

        // Wait for Track B to finish loading.
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            let s = engine.shared.lock();
            if s.buffer_track_id == Some(202) && s.buffer_gen == Some(gen_new) {
                break;
            }
            drop(s);
            std::thread::sleep(Duration::from_millis(20));
        }

        let snap = engine.snapshot();
        assert_eq!(snap.current_track.as_ref().map(|t| t.id), Some(202));
        assert_eq!(engine.shared.lock().buffer_track_id, Some(202));
        assert_eq!(engine.shared.lock().buffer_gen, Some(gen_new));

        // Verify a stale finished_playhead carrying the old generation CANNOT auto-advance Track B.
        let cur_bits = engine.atomics.playhead_frames_bits.load(Ordering::Acquire);
        engine.atomics.finished_load_gen.store(gen_old, Ordering::Release);
        engine.atomics.finished_playhead.store(cur_bits, Ordering::Release);
        engine.poll_events();
        assert_eq!(engine.snapshot().current_track.as_ref().map(|t| t.id), Some(202));

        // Verify a stale finished_track_id carrying the CURRENT generation CANNOT auto-advance Track B.
        engine.atomics.finished_load_gen.store(gen_new, Ordering::Release);
        engine.atomics.finished_track_id.store(101, Ordering::Release);
        engine.atomics.finished_playhead.store(cur_bits, Ordering::Release);
        engine.poll_events();
        assert_eq!(engine.snapshot().current_track.as_ref().map(|t| t.id), Some(202));

        teardown_test_engine(engine, root);
    }

    #[test]
    fn transient_error_classifier_distinguishes_retriable_from_permanent() {
        for err in [
            "HLS: поток остановлен после повторов (transient segment[5]: HTTP 503)",
            "segment[2]: HTTP 429 (rate limited)",
            "segment[4]: HTTP 502",
            "segment[1]: network (connection_reset)",
            "segment[3]: empty segment body",
            "Таймаут запуска трека. Проверь сеть и аудиовыход.",
            "decode[6]: Incomplete HLS PCM batch",
        ] {
            assert!(is_transient_stream_error(err), "expected transient: {err}");
        }
        for err in [
            "manifest: HTTP 404 (not found)",
            "manifest: HTTP 403 (expired/forbidden)",
            "geo-blocked in your region",
            "Локальный аудиофайл не найден",
            "Audio start failed: нет доступных потоков",
        ] {
            assert!(!is_transient_stream_error(err), "expected permanent/non-transient: {err}");
        }
    }

    #[test]
    fn unavailable_tracks_auto_skip_and_stop_without_infinite_loop() {
        let (_rt, engine, root) = setup_test_engine("unavail-skip");
        let good_wav = root.join("good.wav");
        write_test_wav(&good_wav, 8000, 0.25);

        let tracks = vec![
            Track {
                id: 1,
                title: "Missing 1".into(),
                duration: 1_000,
                local_path: Some(root.join("missing_1.wav").to_string_lossy().into_owned()),
                ..Default::default()
            },
            Track {
                id: 2,
                title: "Missing 2".into(),
                duration: 1_000,
                local_path: Some(root.join("missing_2.wav").to_string_lossy().into_owned()),
                ..Default::default()
            },
            Track {
                id: 3,
                title: "Good Track".into(),
                duration: 1_000,
                local_path: Some(good_wav.to_string_lossy().into_owned()),
                ..Default::default()
            },
        ];

        engine.play_queue(tracks, 0);

        let deadline = Instant::now() + Duration::from_secs(4);
        while Instant::now() < deadline {
            let snap = engine.snapshot();
            if snap.current_track.as_ref().map(|t| t.id) == Some(3)
                && snap.state == PlayState::Playing
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }

        let snap = engine.snapshot();
        assert_eq!(snap.current_track.as_ref().map(|t| t.id), Some(3));
        assert!(snap.is_track_unavailable(1), "track 1 must be marked unavailable");
        assert!(snap.is_track_unavailable(2), "track 2 must be marked unavailable");
        assert!(!snap.is_track_unavailable(3), "playable track 3 must NOT be unavailable");

        // Now queue ONLY missing tracks with repeat=All -> must terminate cleanly in Error state.
        let all_bad = vec![
            Track {
                id: 11,
                title: "Bad 11".into(),
                duration: 1_000,
                local_path: Some(root.join("bad_11.wav").to_string_lossy().into_owned()),
                ..Default::default()
            },
            Track {
                id: 12,
                title: "Bad 12".into(),
                duration: 1_000,
                local_path: Some(root.join("bad_12.wav").to_string_lossy().into_owned()),
                ..Default::default()
            },
        ];
        engine.meta.write().repeat = RepeatMode::All;
        engine.play_queue(all_bad, 0);

        let deadline2 = Instant::now() + Duration::from_secs(4);
        while Instant::now() < deadline2 {
            if engine.snapshot().state == PlayState::Error {
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        let end_snap = engine.snapshot();
        assert_eq!(end_snap.state, PlayState::Error);
        assert!(end_snap.is_track_unavailable(11));
        assert!(end_snap.is_track_unavailable(12));

        // Manual retry succeeds once the file exists -> clears unavailable flag!
        write_test_wav(&root.join("bad_12.wav"), 8000, 0.25);
        engine.retry_current_track();
        let deadline3 = Instant::now() + Duration::from_secs(4);
        while Instant::now() < deadline3 {
            let s = engine.snapshot();
            if s.state == PlayState::Playing && !s.is_track_unavailable(12) {
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        let retry_snap = engine.snapshot();
        assert_eq!(retry_snap.state, PlayState::Playing);
        assert!(!retry_snap.is_track_unavailable(12), "manual retry success must clear unavailable flag");

        teardown_test_engine(engine, root);
    }

    #[test]
    fn jam_guest_lock_blocks_local_playback_and_allows_jam_sync() {
        let (_rt, engine, root) = setup_test_engine("jam-guest-lock");
        let wav_jam = root.join("jam_track.wav");
        let wav_local = root.join("local_track.wav");
        write_test_wav(&wav_jam, 8000, 1.0);
        write_test_wav(&wav_local, 8000, 1.0);

        let jam_track = Track {
            id: 1001,
            title: "Jam Track".into(),
            duration: 1_000,
            local_path: Some(wav_jam.to_string_lossy().into_owned()),
            ..Default::default()
        };
        let local_track = Track {
            id: 2002,
            title: "Local Track".into(),
            duration: 1_000,
            local_path: Some(wav_local.to_string_lossy().into_owned()),
            ..Default::default()
        };

        engine.set_jam_guest_locked(true);
        assert!(engine.is_jam_guest_locked());

        // Local queue / track switching / wave must be ignored while guest-locked.
        engine.play_queue(vec![local_track.clone()], 0);
        assert_eq!(engine.snapshot().current_track.as_ref().map(|t| t.id), None);
        engine.play_single(local_track.clone());
        assert_eq!(engine.snapshot().current_track.as_ref().map(|t| t.id), None);
        engine.play_at_offset(vec![local_track.clone()], 0, 0.25);
        assert_eq!(engine.snapshot().current_track.as_ref().map(|t| t.id), None);
        engine.start_personal_wave(Some(local_track.id));
        assert!(!engine.snapshot().personal_wave);

        // Authoritative Jam sync load must succeed even while locked.
        engine.load_track_for_jam(jam_track.clone(), 0.0, true);
        let deadline = Instant::now() + Duration::from_secs(4);
        while Instant::now() < deadline {
            let s = engine.snapshot();
            if s.current_track.as_ref().map(|t| t.id) == Some(jam_track.id)
                && s.state == PlayState::Playing
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let jam_snap = engine.snapshot();
        assert_eq!(jam_snap.current_track.as_ref().map(|t| t.id), Some(jam_track.id));
        assert_eq!(jam_snap.state, PlayState::Playing);

        // Local play/pause/seek/next/prev/play_queue/enqueue must all be ignored over the Jam track.
        engine.play_queue(vec![local_track.clone()], 0);
        assert_eq!(engine.snapshot().current_track.as_ref().map(|t| t.id), Some(jam_track.id));
        engine.enqueue_next(local_track.clone());
        assert_eq!(engine.snapshot().queue.len(), 1);
        engine.pause();
        assert_eq!(engine.snapshot().state, PlayState::Playing);
        engine.toggle_play_pause();
        assert_eq!(engine.snapshot().state, PlayState::Playing);
        engine.seek_seconds(0.8);
        assert!(engine.snapshot().position_secs < 0.7);
        engine.next_track();
        engine.prev_track();
        assert_eq!(engine.snapshot().current_track.as_ref().map(|t| t.id), Some(jam_track.id));

        // Remote Jam pause / play / seek and local volume/mute must still work.
        engine.jam_remote_pause();
        assert_eq!(engine.snapshot().state, PlayState::Paused);
        engine.jam_remote_seek_seconds(0.5);
        assert!((engine.snapshot().position_secs - 0.5).abs() < 0.15);
        engine.jam_remote_play();
        assert!(engine.snapshot().state.is_active());
        assert_eq!(engine.meta.read().state, PlayState::Playing);
        assert!(engine.atomics.is_playing.load(Ordering::Acquire));

        engine.set_volume(0.35);
        assert!((engine.snapshot().volume - 0.35).abs() < 0.01);
        engine.toggle_mute();
        assert!(engine.snapshot().muted);

        teardown_test_engine(engine, root);
    }

    #[test]
    fn restored_session_exposes_position_and_accepts_seek_before_play() {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let tick = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "nimbus-restore-pos-{}-{tick}",
            std::process::id()
        ));
        std::fs::create_dir_all(&root).unwrap();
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
        let tr = Track {
            id: 777,
            title: "Restored Track".to_string(),
            duration: 180_000,
            ..Default::default()
        };
        let session = PersistedSession {
            volume: 0.72,
            muted: false,
            shuffle: false,
            repeat: RepeatMode::Off,
            queue: vec![tr.clone()],
            queue_index: 0,
            position_secs: 66.5,
        };
        storage.set_json("playback_session_v1", &session).unwrap();

        let net = rc_net::NetClient::new(rc_net::NetConfig {
            mode: rc_net::NetMode::Direct,
            use_doh: false,
            use_cf_edge_pool: false,
            ..Default::default()
        });
        let api = SoundCloudApi::new(net, storage);
        let engine = AudioEngine::new(rt.handle().clone(), api, DspConfig::default(), false);

        // Immediately on cold start (Paused, no buffer yet), snapshot must report saved pos & duration.
        let s0 = engine.snapshot();
        assert_eq!(s0.state, PlayState::Paused);
        assert_eq!(s0.current_track.as_ref().map(|t| t.id), Some(777));
        assert!((s0.position_secs - 66.5).abs() < 0.01, "expected 66.5, got {}", s0.position_secs);
        assert!((s0.duration_secs - 180.0).abs() < 0.01, "expected 180.0, got {}", s0.duration_secs);

        // Manual seek via fraction BEFORE Play must update snapshot and pending_restore_pos_secs.
        engine.seek_fraction(0.5);
        let s1 = engine.snapshot();
        assert!((s1.position_secs - 90.0).abs() < 0.5, "expected ~90.0, got {}", s1.position_secs);
        assert_eq!(engine.meta.read().pending_restore_pos_secs.map(|v| v.round()), Some(90.0));

        // Direct seek_seconds BEFORE Play clamps safely to duration.
        engine.seek_seconds(999.0);
        let s2 = engine.snapshot();
        assert!((s2.position_secs - 179.9).abs() < 0.2, "expected clamped ~179.9, got {}", s2.position_secs);

        // Re-seeking back and ensuring persistence updates playback_session_v1.
        engine.seek_seconds(42.0);
        engine.flush_playback_storage();
        let saved: PersistedSession = engine.api.storage().get_json("playback_session_v1").unwrap();
        assert!((saved.position_secs - 42.0).abs() < 0.1, "expected saved 42.0, got {}", saved.position_secs);

        teardown_test_engine(engine, root);
    }
}
