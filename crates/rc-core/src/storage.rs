use crate::dpapi;
use crate::models::{OfflineTrackEntry, Track};
use anyhow::{Context, Result};
use parking_lot::Mutex;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde::de::DeserializeOwned;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

const SECRET_JSON_PREFIX: &[u8] = b"Nimbus.DPAPI\0";
const LEGACY_SECRET_JSON_PREFIX: &[u8] = b"Rustsound.DPAPI\0";
const CURRENT_SCHEMA_VERSION: u32 = 2;

/// Quick toggle presets for anti-garbage filtering across search, feed, and library.
pub const PRESET_BLOCK_TAGS: &[&str] = &[
    "sped up",
    "speed up",
    "slowed",
    "reverb",
    "bass boosted",
    "bass boost",
    "remix",
    "nightcore",
    "8d",
    "type beat",
    "mashup",
    "tiktok",
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HiddenChannel {
    pub user_id: u64,
    pub username: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AllowedTrack {
    pub track_id: u64,
    pub label: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContentBlocklist {
    pub hidden_channels: Vec<HiddenChannel>,
    pub blocked_tags: Vec<String>,
    #[serde(default)]
    pub whole_word_only: bool,
    #[serde(default)]
    pub allowed_tracks: Vec<AllowedTrack>,
}

const BLOCKLIST_WHOLE_WORD_KEY: &str = "blocklist_whole_word_v1";
const BLOCKLIST_ALLOWED_TRACKS_KEY: &str = "blocklist_allowed_tracks_v1";

pub fn normalize_block_tag(tag: &str) -> String {
    tag.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

fn contains_tag_token(haystack_low: &str, needle_low: &str, whole_word_only: bool) -> bool {
    if needle_low.is_empty() || haystack_low.is_empty() {
        return false;
    }
    let check_boundaries =
        whole_word_only || (needle_low.chars().count() <= 3 && !needle_low.contains(' '));
    if check_boundaries {
        // Avoid false positives for short tags like "8d" inside unrelated words/IDs,
        // and for all tags/phrases when whole-word mode is enabled.
        let mut start = 0usize;
        while let Some(rel) = haystack_low[start..].find(needle_low) {
            let pos = start + rel;
            let end = pos + needle_low.len();
            let before_ok = haystack_low[..pos]
                .chars()
                .next_back()
                .is_none_or(|c| !c.is_alphanumeric());
            let after_ok = haystack_low[end..]
                .chars()
                .next()
                .is_none_or(|c| !c.is_alphanumeric());
            if before_ok && after_ok {
                return true;
            }
            if let Some(ch) = haystack_low[pos..].chars().next() {
                start = pos + ch.len_utf8();
            } else {
                break;
            }
        }
        return false;
    }
    haystack_low.contains(needle_low)
}

impl ContentBlocklist {
    pub fn is_empty(&self) -> bool {
        self.hidden_channels.is_empty() && self.blocked_tags.is_empty()
    }

    pub fn is_track_allowed(&self, track_id: u64) -> bool {
        track_id != 0 && self.allowed_tracks.iter().any(|t| t.track_id == track_id)
    }

    pub fn is_track_blocked(&self, track: &Track) -> bool {
        if self.is_empty() || self.is_track_allowed(track.id) {
            return false;
        }
        if track.user.id != 0
            && self
                .hidden_channels
                .iter()
                .any(|c| c.user_id == track.user.id)
        {
            return true;
        }
        if !self.blocked_tags.is_empty() {
            let title_low = track.title.to_lowercase();
            let tags_low = track
                .tag_list
                .as_deref()
                .map(str::to_lowercase)
                .unwrap_or_default();
            let genre_low = track
                .genre
                .as_deref()
                .map(str::to_lowercase)
                .unwrap_or_default();
            let user_low = track.user.username.to_lowercase();
            let ww = self.whole_word_only;
            for raw in &self.blocked_tags {
                let needle = normalize_block_tag(raw);
                if contains_tag_token(&title_low, &needle, ww)
                    || contains_tag_token(&tags_low, &needle, ww)
                    || contains_tag_token(&genre_low, &needle, ww)
                    || contains_tag_token(&user_low, &needle, ww)
                {
                    return true;
                }
            }
        }
        false
    }
}

/// Structured SQLite/storage error distinguishing missing keys, corrupt data, and SQLite failures.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StorageError {
    Sql(String),
    CorruptJson {
        key: String,
        backup_key: Option<String>,
        detail: String,
    },
    Io(String),
}

impl std::fmt::Display for StorageError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Sql(e) => write!(f, "SQLite error: {e}"),
            Self::CorruptJson {
                key,
                backup_key,
                detail,
            } => {
                if let Some(bak) = backup_key {
                    if rc_net::is_russian() {
                        write!(
                            f,
                            "Повреждённые данные '{key}' (исходные байты сохранены в '{bak}'): {detail}"
                        )
                    } else {
                        write!(
                            f,
                            "Corrupted data '{key}' (original bytes saved to '{bak}'): {detail}"
                        )
                    }
                } else if rc_net::is_russian() {
                    write!(f, "Повреждённые данные '{key}': {detail}")
                } else {
                    write!(f, "Corrupted data '{key}': {detail}")
                }
            }
            Self::Io(e) => write!(f, "I/O error: {e}"),
        }
    }
}

impl std::error::Error for StorageError {}

/// Per-category disk usage snapshot for Settings cache breakdown.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CacheBreakdown {
    pub artwork_bytes: u64,
    pub waveform_bytes: u64,
    pub audio_bytes: u64,
    pub wallpapers_bytes: u64,
    pub offline_bytes: u64,
    pub db_bytes: u64,
}

impl CacheBreakdown {
    pub fn media_total(&self) -> u64 {
        self.artwork_bytes
            .saturating_add(self.waveform_bytes)
            .saturating_add(self.audio_bytes)
    }

    pub fn grand_total(&self) -> u64 {
        self.media_total()
            .saturating_add(self.wallpapers_bytes)
            .saturating_add(self.offline_bytes)
            .saturating_add(self.db_bytes)
    }
}

/// Actual result of a bulk file operation (e.g., cache cleanup) never hiding locked/skipped files.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FileOperationReport {
    pub deleted_files: usize,
    pub skipped_files: usize,
    pub freed_bytes: u64,
    pub errors: Vec<String>,
}

impl FileOperationReport {
    pub fn is_complete(&self) -> bool {
        self.skipped_files == 0 && self.errors.is_empty()
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct TrackLoudness {
    pub integrated_lufs: f32,
    pub true_peak_db: f32,
}

/// Compact local audio feature vector computed once per played track via `rustfft` + RMS.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct TrackAudioProfile {
    pub integrated_lufs: f32,
    pub true_peak_db: f32,
    /// Peak-to-RMS dynamics in dB (higher = dynamic/soft, lower = loud/compressed).
    pub crest_factor: f32,
    /// Share of low-end energy (< 160 Hz) in `0.0..=1.0`.
    pub bass_ratio: f32,
    /// Average spectral brightness in Hz.
    pub spectral_centroid_hz: f32,
    /// Composite energy score in `0.0..=1.0`.
    pub energy: f32,
}

impl TrackAudioProfile {
    pub fn sanitize(&mut self) {
        let f = |v: f32, def: f32, lo: f32, hi: f32| {
            if v.is_finite() { v.clamp(lo, hi) } else { def }
        };
        self.integrated_lufs = f(self.integrated_lufs, -14.0, -60.0, 6.0);
        self.true_peak_db = f(self.true_peak_db, -1.0, -60.0, 6.0);
        self.crest_factor = f(self.crest_factor, 10.0, 0.0, 40.0);
        self.bass_ratio = f(self.bass_ratio, 0.35, 0.0, 1.0);
        self.spectral_centroid_hz = f(self.spectral_centroid_hz, 1600.0, 50.0, 16000.0);
        self.energy = f(self.energy, 0.5, 0.0, 1.0);
    }
}

/// Zero-shot CLAP mood similarity scores in `-1.0..=1.0` computed from track audio (no slang rules).
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct MoodScores {
    #[serde(default)]
    pub sad: f32,
    #[serde(default)]
    pub calm: f32,
    #[serde(default)]
    pub happy: f32,
    #[serde(default)]
    pub energetic: f32,
    #[serde(default)]
    pub aggressive: f32,
}

impl MoodScores {
    pub fn score_for(&self, mood_tag: &str) -> f32 {
        match mood_tag {
            "sad" => self.sad,
            "calm" => self.calm,
            "happy" => self.happy,
            "energetic" => self.energetic,
            "aggressive" => self.aggressive,
            _ => 0.0,
        }
    }

    pub fn sanitize(&mut self) {
        let f = |v: f32| if v.is_finite() { v.clamp(-1.0, 1.0) } else { 0.0 };
        self.sad = f(self.sad);
        self.calm = f(self.calm);
        self.happy = f(self.happy);
        self.energetic = f(self.energetic);
        self.aggressive = f(self.aggressive);
    }
}

/// Baseline SoundCloud engagement snapshot cached in SQLite to measure real growth deltas
/// between Freshmen wave runs instead of relying only on single-point heuristics.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TrackGrowthSnapshot {
    pub track_id: u64,
    pub user_id: u64,
    pub plays: u64,
    pub followers: u64,
    pub likes: u64,
    pub captured_at: i64,
}

/// Locally cached INT8-quantized CLAP track embedding (~512 bytes) + mood scores (TinyML style).
#[derive(Debug, Clone, PartialEq)]
pub struct CachedTrackEmbedding {
    pub model: String,
    pub mood_scores: MoodScores,
    pub qvec: Vec<i8>,
    pub updated_at: i64,
}

pub fn mood_storage_tag(mood: crate::WaveMood) -> Option<&'static str> {
    match mood {
        crate::WaveMood::Any => None,
        crate::WaveMood::Energetic => Some("energetic"),
        crate::WaveMood::Aggressive => Some("aggressive"),
        crate::WaveMood::Happy => Some("happy"),
        crate::WaveMood::Calm => Some("calm"),
        crate::WaveMood::Sad => Some("sad"),
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum SocialKind {
    Like = 0,
    Follow = 1,
    Repost = 2,
}

/// Пути хранения данных Nimbus (автоматически поддерживает `portable.flag` рядом с `nimbus.exe`).
#[derive(Debug, Clone)]
pub struct AppPaths {
    pub root: PathBuf,
    pub is_portable: bool,
    pub db_path: PathBuf,
    pub artwork_cache: PathBuf,
    pub waveform_cache: PathBuf,
    pub audio_cache: PathBuf,
    pub downloads_dir: PathBuf,
    pub themes_dir: PathBuf,
}

impl AppPaths {
    pub fn detect() -> Result<Self> {
        let exe_dir = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.to_path_buf()))
            .unwrap_or_else(|| PathBuf::from("."));

        let is_portable = exe_dir.join("portable.flag").exists();
        let root = if is_portable {
            exe_dir.join("data")
        } else {
            let base = dirs::config_dir().unwrap_or(exe_dir);
            let new_root = base.join("Nimbus");
            let legacy_roots = [base.join("Rustsound"), base.join("RustCloud")];
            if !new_root.exists() {
                for legacy_root in legacy_roots {
                    if legacy_root.exists() {
                        std::fs::rename(&legacy_root, &new_root).with_context(|| {
                            if rc_net::is_russian() {
                                format!(
                                    "Не удалось перенести папку данных {}. Повтори запуск после закрытия старой версии.",
                                    legacy_root.display()
                                )
                            } else {
                                format!(
                                    "Failed to migrate data folder {}. Retry after closing the older version.",
                                    legacy_root.display()
                                )
                            }
                        })?;
                        break;
                    }
                }
            }
            new_root
        };

        let db_path = root.join("nimbus.db");
        let legacy_db_rustsound = root.join("rustsound.db");
        let legacy_db_rustcloud = root.join("rustcloud.db");
        if !db_path.try_exists()? && legacy_db_rustsound.try_exists()? {
            migrate_legacy_database(&legacy_db_rustsound, &db_path)?;
        } else if !db_path.try_exists()? && legacy_db_rustcloud.try_exists()? {
            migrate_legacy_database(&legacy_db_rustcloud, &db_path)?;
        } else if !db_path.try_exists()?
            && !legacy_db_rustsound.try_exists()?
            && !legacy_db_rustcloud.try_exists()?
            && (root.join("rustsound.db-wal").try_exists()?
                || root.join("rustcloud.db-wal").try_exists()?)
        {
            if rc_net::is_russian() {
                anyhow::bail!(
                    "В {} остался журнал старой базы. Создай копию папки перед восстановлением.",
                    root.display()
                );
            } else {
                anyhow::bail!(
                    "Legacy database journal remains in {}. Back up the folder before recovery.",
                    root.display()
                );
            }
        }

        let paths = Self {
            db_path,
            artwork_cache: root.join("cache").join("artwork"),
            waveform_cache: root.join("cache").join("waveforms"),
            audio_cache: root.join("cache").join("audio"),
            downloads_dir: root.join("downloads"),
            themes_dir: root.join("themes"),
            root,
            is_portable,
        };

        std::fs::create_dir_all(&paths.artwork_cache)?;
        std::fs::create_dir_all(&paths.waveform_cache)?;
        std::fs::create_dir_all(&paths.audio_cache)?;
        std::fs::create_dir_all(&paths.downloads_dir)?;
        std::fs::create_dir_all(&paths.themes_dir)?;

        Ok(paths)
    }
}

fn migrate_legacy_database(source: &Path, target: &Path) -> Result<()> {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_nanos();
    let stage = target.with_file_name(format!(".migration-{}-{stamp}", std::process::id()));
    std::fs::create_dir(&stage)?;
    let snapshot = stage.join("snapshot.db");
    let result = (|| {
        let old = Connection::open_with_flags(source, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        old.execute(
            "VACUUM INTO ?1",
            [snapshot.to_str().context(rc_net::loc(
                "Invalid database backup path",
                "Некорректный путь к копии БД",
            ))?],
        )?;
        drop(old);
        std::fs::OpenOptions::new()
            .write(true)
            .open(&snapshot)?
            .sync_all()?;
        std::fs::rename(&snapshot, target)?;
        Ok::<_, anyhow::Error>(())
    })();
    let _ = std::fs::remove_file(&snapshot);
    let _ = std::fs::remove_dir(&stage);
    result.with_context(|| {
        if rc_net::is_russian() {
            format!(
                "Не удалось перенести базу. Исходная копия: {}",
                source.display()
            )
        } else {
            format!(
                "Failed to migrate database. Original copy: {}",
                source.display()
            )
        }
    })
}

/// Потокобезопасное локальное хранилище SQLite + файловые кэши.
pub struct Storage {
    paths: AppPaths,
    conn: Mutex<Connection>,
    offline_io: Mutex<()>,
}

impl Storage {
    pub fn open() -> Result<Arc<Self>> {
        let paths = AppPaths::detect()?;
        Self::open_at(paths)
    }

    pub fn open_at(paths: AppPaths) -> Result<Arc<Self>> {
        let conn = Connection::open(&paths.db_path)
            .with_context(|| format!("Не удалось открыть БД {:?}", paths.db_path))?;
        conn.execute_batch(
            "
            PRAGMA busy_timeout = 5000;
            PRAGMA journal_mode = WAL;
            PRAGMA synchronous = NORMAL;
            PRAGMA temp_store = MEMORY;

            CREATE TABLE IF NOT EXISTS kv (
                key TEXT PRIMARY KEY,
                val BLOB NOT NULL
            );

            CREATE TABLE IF NOT EXISTS offline_tracks (
                track_id INTEGER PRIMARY KEY,
                file_path TEXT NOT NULL,
                file_size INTEGER NOT NULL,
                track_json TEXT NOT NULL,
                saved_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS search_history (
                query TEXT PRIMARY KEY,
                used_at INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS social_ids_by_account (
                account_id INTEGER NOT NULL,
                kind INTEGER NOT NULL,
                entity_id INTEGER NOT NULL,
                PRIMARY KEY (account_id, kind, entity_id)
            );
            CREATE TABLE IF NOT EXISTS liked_ids (
                track_id INTEGER PRIMARY KEY
            );

            CREATE TABLE IF NOT EXISTS followed_ids (
                user_id INTEGER PRIMARY KEY
            );

            CREATE TABLE IF NOT EXISTS reposted_ids (
                track_id INTEGER PRIMARY KEY
            );

            CREATE TABLE IF NOT EXISTS play_history (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                track_id INTEGER NOT NULL,
                title TEXT NOT NULL,
                artist TEXT NOT NULL,
                artwork_url TEXT,
                started_at INTEGER NOT NULL,
                listened_ms INTEGER NOT NULL
            );

            CREATE INDEX IF NOT EXISTS idx_play_history_started_at ON play_history(started_at);

            CREATE TABLE IF NOT EXISTS lyrics_cache (
                track_id INTEGER PRIMARY KEY,
                payload_json TEXT NOT NULL,
                cached_at INTEGER NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_lyrics_cache_cached_at ON lyrics_cache(cached_at);

            CREATE TABLE IF NOT EXISTS track_comments_cache (
                track_id INTEGER PRIMARY KEY,
                payload_json TEXT NOT NULL,
                cached_at INTEGER NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_comments_cache_cached_at ON track_comments_cache(cached_at);

            CREATE TABLE IF NOT EXISTS hidden_channels (
                user_id INTEGER PRIMARY KEY,
                username TEXT NOT NULL,
                added_at INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS blocked_tags (
                tag TEXT PRIMARY KEY,
                added_at INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS track_embeddings (
                track_id INTEGER PRIMARY KEY,
                model TEXT NOT NULL,
                mood_json TEXT NOT NULL,
                qvec BLOB NOT NULL,
                updated_at INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS track_growth_snapshots (
                track_id INTEGER PRIMARY KEY,
                user_id INTEGER NOT NULL,
                plays INTEGER NOT NULL,
                followers INTEGER NOT NULL,
                likes INTEGER NOT NULL,
                captured_at INTEGER NOT NULL
            );
            ",
        )?;

        // Automatically invalidate local embedding cache when mood calibration/fusion version bumps
        // so pre-E5 / uncalibrated scores never poison My Wave after an upgrade.
        const EMB_CACHE_VER: &str = "clap-e5-v3";
        let cur_emb_ver: Option<String> = conn
            .query_row(
                "SELECT val FROM kv WHERE key = 'emb_cache_version'",
                [],
                |row| row.get::<_, Vec<u8>>(0),
            )
            .ok()
            .and_then(|b| String::from_utf8(b).ok());
        if cur_emb_ver.as_deref() != Some(EMB_CACHE_VER) {
            let _ = conn.execute("DELETE FROM track_embeddings", []);
            let _ = conn.execute(
                "INSERT INTO kv (key, val) VALUES ('emb_cache_version', ?1)
                 ON CONFLICT(key) DO UPDATE SET val = excluded.val",
                params![EMB_CACHE_VER.as_bytes()],
            );
        }

        // Track schema format version and create a safety snapshot before upgrading an existing DB.
        let existing_ver: Option<u32> = conn
            .query_row(
                "SELECT val FROM kv WHERE key = 'storage_schema_version'",
                [],
                |row| row.get::<_, Vec<u8>>(0),
            )
            .optional()?
            .and_then(|b| serde_json::from_slice::<u32>(&b).ok());
        if let Some(old_ver) = existing_ver
            && old_ver < CURRENT_SCHEMA_VERSION
            && paths.db_path.exists()
        {
            let bak = paths
                .db_path
                .with_file_name(format!("nimbus.db.v{old_ver}.bak"));
            if !bak.exists()
                && let Some(bak_str) = bak.to_str()
            {
                let _ = conn.execute("VACUUM INTO ?1", [bak_str]);
            }
        }
        if existing_ver != Some(CURRENT_SCHEMA_VERSION)
            && let Ok(ver_bytes) = serde_json::to_vec(&CURRENT_SCHEMA_VERSION)
        {
            let _ = conn.execute(
                "INSERT INTO kv (key, val) VALUES ('storage_schema_version', ?1)
                 ON CONFLICT(key) DO UPDATE SET val = excluded.val",
                params![ver_bytes],
            );
        }

        // Prune old schema migration backups, keeping only the single newest `nimbus.db.v*.bak`.
        if let Some(parent) = paths.db_path.parent()
            && let Ok(rd) = std::fs::read_dir(parent)
        {
            let mut backups: Vec<(PathBuf, std::time::SystemTime)> = rd
                .flatten()
                .filter_map(|e| {
                    let name = e.file_name().to_string_lossy().into_owned();
                    if name.starts_with("nimbus.db.v") && name.ends_with(".bak") {
                        let mtime = e
                            .metadata()
                            .ok()
                            .and_then(|m| m.modified().ok())
                            .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
                        Some((e.path(), mtime))
                    } else {
                        None
                    }
                })
                .collect();
            if backups.len() > 1 {
                backups.sort_by_key(|(_, mtime)| std::cmp::Reverse(*mtime));
                for (old_bak, _) in backups.into_iter().skip(1) {
                    let _ = std::fs::remove_file(old_bak);
                }
            }
        }

        // Idempotent migration: tag listening source ('nimbus' vs 'soundcloud') for future server sync.
        let _ = conn.execute(
            "ALTER TABLE play_history ADD COLUMN source TEXT NOT NULL DEFAULT 'nimbus'",
            [],
        );
        let _ = conn.execute(
            "CREATE INDEX IF NOT EXISTS idx_play_history_track_time ON play_history(track_id, started_at)",
            [],
        );
        // Idempotent migration: offline-first outbox marker for uploading play_history to Nimbus Server DB.
        let _ = conn.execute("ALTER TABLE play_history ADD COLUMN synced_at INTEGER", []);
        let _ = conn.execute("ALTER TABLE play_history ADD COLUMN genre TEXT", []);
        let _ = conn.execute("ALTER TABLE play_history ADD COLUMN origin TEXT", []);
        let _ = conn.execute(
            "CREATE INDEX IF NOT EXISTS idx_play_history_unsynced ON play_history(id) WHERE synced_at IS NULL",
            [],
        );

        Ok(Arc::new(Self {
            paths,
            conn: Mutex::new(conn),
            offline_io: Mutex::new(()),
        }))
    }

    pub fn paths(&self) -> &AppPaths {
        &self.paths
    }

    /// Checkpoints and truncates the SQLite WAL file on clean shutdown to keep disk usage compact.
    pub fn checkpoint_wal_truncate(&self) {
        let conn = self.conn.lock();
        let _ = conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
    }

    pub fn install_type(&self) -> &'static str {
        if self.paths.is_portable {
            "portable"
        } else {
            "setup"
        }
    }

    pub fn set_kv_bytes(&self, key: &str, val: &[u8]) -> Result<()> {
        let conn = self.conn.lock();
        conn.execute(
            "INSERT INTO kv (key, val) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET val = excluded.val",
            params![key, val],
        )?;
        Ok(())
    }

    pub fn get_kv_bytes(&self, key: &str) -> Option<Vec<u8>> {
        let conn = self.conn.lock();
        conn.query_row("SELECT val FROM kv WHERE key = ?1", params![key], |row| {
            row.get::<_, Vec<u8>>(0)
        })
        .ok()
    }

    pub fn delete_kv(&self, key: &str) -> Result<()> {
        let conn = self.conn.lock();
        conn.execute("DELETE FROM kv WHERE key = ?1", params![key])?;
        Ok(())
    }

    pub fn set_json<T: Serialize>(&self, key: &str, value: &T) -> Result<()> {
        let bytes = serde_json::to_vec(value)?;
        self.set_kv_bytes(key, &bytes)
    }

    pub fn get_json<T: DeserializeOwned>(&self, key: &str) -> Option<T> {
        let bytes = self.get_kv_bytes(key)?;
        serde_json::from_slice(&bytes).ok()
    }

    /// Checked JSON lookup returning `Ok(None)` when key is absent, `Err(StorageError::CorruptJson)`
    /// (preserving raw bytes in a backup key!) when JSON is incompatible, and `Err(StorageError::Sql)` on DB failure.
    pub fn get_json_checked<T: DeserializeOwned>(
        &self,
        key: &str,
    ) -> std::result::Result<Option<T>, StorageError> {
        let raw_opt = {
            let conn = self.conn.lock();
            conn.query_row("SELECT val FROM kv WHERE key = ?1", params![key], |row| {
                row.get::<_, Vec<u8>>(0)
            })
            .optional()
            .map_err(|e| StorageError::Sql(e.to_string()))?
        };
        let Some(bytes) = raw_opt else {
            return Ok(None);
        };
        match serde_json::from_slice::<T>(&bytes) {
            Ok(val) => Ok(Some(val)),
            Err(err) => {
                // Keep a single backup slot per key so repeated reads never cause unbounded DB growth.
                let backup_key = format!("{key}_corrupt_backup");
                let saved = self.set_kv_bytes(&backup_key, &bytes).is_ok();
                Err(StorageError::CorruptJson {
                    key: key.to_string(),
                    backup_key: saved.then_some(backup_key),
                    detail: err.to_string(),
                })
            }
        }
    }

    pub fn set_protected_json<T: Serialize>(&self, key: &str, value: &T) -> Result<()> {
        let protected = protect_json(&serde_json::to_vec(value)?)?;
        self.set_kv_bytes(key, &protected)
    }

    /// Reads existing settings and replaces a legacy plaintext value in the same transaction.
    pub fn get_protected_json<T: DeserializeOwned>(&self, key: &str) -> Result<Option<T>> {
        let mut conn = self.conn.lock();
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let data = tx
            .query_row("SELECT val FROM kv WHERE key = ?1", [key], |row| {
                row.get::<_, Vec<u8>>(0)
            })
            .optional()?;
        let Some(data) = data else {
            return Ok(None);
        };
        let value = if let Some(cipher) = data
            .strip_prefix(SECRET_JSON_PREFIX)
            .or_else(|| data.strip_prefix(LEGACY_SECRET_JSON_PREFIX))
        {
            serde_json::from_slice(&dpapi::unprotect_bytes(cipher)?)?
        } else {
            let value = serde_json::from_slice(&data)?;
            let protected = protect_json(&data)?;
            tx.execute(
                "UPDATE kv SET val = ?1 WHERE key = ?2",
                params![protected, key],
            )?;
            value
        };
        tx.commit()?;
        Ok(Some(value))
    }

    /// Сохраняет `oauth_token` в зашифрованном виде (Windows DPAPI).
    pub fn save_oauth_token(&self, token: &str) -> Result<()> {
        let protected = dpapi::protect_bytes(token.as_bytes())?;
        self.set_kv_bytes("oauth_token_dpapi", &protected)
    }

    pub fn save_soundcloud_session(&self, token: &str, profile: &crate::UserProfile) -> Result<()> {
        self.save_session_with_refresh(token, profile, None)
    }

    pub(crate) fn save_session_with_refresh(
        &self,
        token: &str,
        profile: &crate::UserProfile,
        refresh: Option<&crate::oauth::RefreshSession>,
    ) -> Result<()> {
        let token = dpapi::protect_bytes(token.as_bytes())?;
        let refresh = refresh
            .map(|value| -> Result<Vec<u8>> { dpapi::protect_bytes(&serde_json::to_vec(value)?) })
            .transpose()?;
        let profile = serde_json::to_vec(profile)?;
        let mut conn = self.conn.lock();
        let tx = conn.transaction()?;
        tx.execute(
            "INSERT INTO kv (key, val) VALUES ('oauth_token_dpapi', ?1), ('cached_profile', ?2)
             ON CONFLICT(key) DO UPDATE SET val = excluded.val",
            params![token, profile],
        )?;
        if let Some(refresh) = refresh {
            tx.execute("INSERT INTO kv (key, val) VALUES ('oauth_refresh_dpapi', ?1) ON CONFLICT(key) DO UPDATE SET val = excluded.val", params![refresh])?;
        } else {
            tx.execute("DELETE FROM kv WHERE key = 'oauth_refresh_dpapi'", [])?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn social_ids(&self, account: u64, kind: SocialKind) -> Result<HashSet<u64>> {
        let conn = self.conn.lock();
        let mut query = conn.prepare(
            "SELECT entity_id FROM social_ids_by_account WHERE account_id = ?1 AND kind = ?2",
        )?;
        let rows = query.query_map(params![account as i64, kind as i32], |r| r.get::<_, i64>(0))?;
        Ok(rows
            .map(|id| id.map(|id| id as u64))
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn merge_social_ids(&self, account: u64, kind: SocialKind, ids: &[u64]) -> Result<()> {
        let mut conn = self.conn.lock();
        let tx = conn.transaction()?;
        {
            let mut query = tx.prepare(
                "INSERT OR IGNORE INTO social_ids_by_account (account_id, kind, entity_id) VALUES (?1, ?2, ?3)",
            )?;
            for id in ids {
                query.execute(params![account as i64, kind as i32, *id as i64])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn set_social_id(
        &self,
        account: u64,
        kind: SocialKind,
        id: u64,
        active: bool,
    ) -> Result<()> {
        if active {
            return self.merge_social_ids(account, kind, &[id]);
        }
        self.conn.lock().execute(
            "DELETE FROM social_ids_by_account WHERE account_id = ?1 AND kind = ?2 AND entity_id = ?3",
            params![account as i64, kind as i32, id as i64],
        )?;
        Ok(())
    }

    /// Загружает и расшифровывает `oauth_token` через Windows DPAPI.
    pub fn load_oauth_token(&self) -> Option<String> {
        let blob = self.get_kv_bytes("oauth_token_dpapi")?;
        let plain = dpapi::unprotect_bytes(&blob).ok()?;
        let s = String::from_utf8(plain).ok()?;
        if s.trim().is_empty() { None } else { Some(s) }
    }

    pub(crate) fn load_refresh_session(&self) -> Option<crate::oauth::RefreshSession> {
        let cipher = self.get_kv_bytes("oauth_refresh_dpapi")?;
        serde_json::from_slice(&dpapi::unprotect_bytes(&cipher).ok()?).ok()
    }

    pub fn clear_oauth_token(&self) -> Result<()> {
        self.conn.lock().execute(
            "DELETE FROM kv WHERE key IN ('oauth_token_dpapi', 'cached_profile', 'oauth_refresh_dpapi')",
            [],
        )?;
        Ok(())
    }

    pub fn save_client_id(&self, client_id: &str) -> Result<()> {
        self.set_kv_bytes("client_id", client_id.as_bytes())
    }

    pub fn load_client_id(&self) -> Option<String> {
        let b = self.get_kv_bytes("client_id")?;
        String::from_utf8(b).ok().filter(|s| s.len() >= 16)
    }

    pub fn save_app_version(&self, version: &str) -> Result<()> {
        let trimmed = version.trim();
        if trimmed.len() >= 6 && trimmed.bytes().all(|b| b.is_ascii_digit()) {
            self.set_kv_bytes("sc_app_version", trimmed.as_bytes())?;
        }
        Ok(())
    }

    pub fn load_app_version(&self) -> Option<String> {
        let b = self.get_kv_bytes("sc_app_version")?;
        String::from_utf8(b)
            .ok()
            .filter(|s| s.len() >= 6 && s.bytes().all(|b| b.is_ascii_digit()))
    }

    /// Loads persisted SoundCloud session cookies (e.g. `datadome`, `sc_anonymous_id`).
    pub fn load_session_cookies(&self) -> std::collections::HashMap<String, String> {
        self.get_protected_json::<std::collections::HashMap<String, String>>(
            "sc_session_cookies_dpapi",
        )
        .ok()
        .flatten()
        .unwrap_or_default()
    }

    /// Persists SoundCloud session cookies encrypted via Windows DPAPI.
    pub fn save_session_cookies(
        &self,
        cookies: &std::collections::HashMap<String, String>,
    ) -> Result<()> {
        if cookies.is_empty() {
            return self.delete_kv("sc_session_cookies_dpapi");
        }
        self.set_protected_json("sc_session_cookies_dpapi", cookies)
    }

    pub fn clear_session_cookies(&self) -> Result<()> {
        self.delete_kv("sc_session_cookies_dpapi")
    }

    pub fn push_search_history(&self, query: &str) -> Result<()> {
        let q = query.trim();
        if q.is_empty() {
            return Ok(());
        }
        let now = chrono::Utc::now().timestamp();
        let conn = self.conn.lock();
        conn.execute(
            "INSERT INTO search_history (query, used_at) VALUES (?1, ?2) ON CONFLICT(query) DO UPDATE SET used_at = excluded.used_at",
            params![q, now],
        )?;
        Ok(())
    }

    pub fn get_search_history(&self, limit: usize) -> Vec<String> {
        let conn = self.conn.lock();
        let mut stmt =
            match conn.prepare("SELECT query FROM search_history ORDER BY used_at DESC LIMIT ?1") {
                Ok(s) => s,
                Err(_) => return Vec::new(),
            };
        stmt.query_map(params![limit as i64], |r| r.get::<_, String>(0))
            .ok()
            .map(|rows| rows.filter_map(|r| r.ok()).collect())
            .unwrap_or_default()
    }

    pub fn replace_liked_ids(&self, ids: &[u64]) -> Result<()> {
        let mut conn = self.conn.lock();
        let tx = conn.transaction()?;
        tx.execute("DELETE FROM liked_ids", [])?;
        {
            let mut stmt = tx.prepare("INSERT OR IGNORE INTO liked_ids (track_id) VALUES (?1)")?;
            for &id in ids {
                stmt.execute(params![id as i64])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Merges newly fetched liked track IDs without deleting older pages.
    pub fn merge_liked_ids(&self, ids: &[u64]) -> Result<()> {
        let mut conn = self.conn.lock();
        let tx = conn.transaction()?;
        {
            let mut stmt = tx.prepare("INSERT OR IGNORE INTO liked_ids (track_id) VALUES (?1)")?;
            for &id in ids {
                stmt.execute(params![id as i64])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn set_followed_id(&self, user_id: u64, followed: bool) -> Result<()> {
        let conn = self.conn.lock();
        if followed {
            conn.execute(
                "INSERT OR IGNORE INTO followed_ids (user_id) VALUES (?1)",
                params![user_id as i64],
            )?;
        } else {
            conn.execute(
                "DELETE FROM followed_ids WHERE user_id = ?1",
                params![user_id as i64],
            )?;
        }
        Ok(())
    }

    pub fn merge_followed_ids(&self, ids: &[u64]) -> Result<()> {
        let mut conn = self.conn.lock();
        let tx = conn.transaction()?;
        {
            let mut stmt =
                tx.prepare("INSERT OR IGNORE INTO followed_ids (user_id) VALUES (?1)")?;
            for &id in ids {
                stmt.execute(params![id as i64])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn load_followed_ids(&self) -> HashSet<u64> {
        let conn = self.conn.lock();
        let mut stmt = match conn.prepare("SELECT user_id FROM followed_ids") {
            Ok(s) => s,
            Err(_) => return HashSet::new(),
        };
        stmt.query_map([], |r| r.get::<_, i64>(0))
            .ok()
            .map(|rows| rows.filter_map(|r| r.ok().map(|v| v as u64)).collect())
            .unwrap_or_default()
    }

    pub fn set_reposted_id(&self, track_id: u64, reposted: bool) -> Result<()> {
        let conn = self.conn.lock();
        if reposted {
            conn.execute(
                "INSERT OR IGNORE INTO reposted_ids (track_id) VALUES (?1)",
                params![track_id as i64],
            )?;
        } else {
            conn.execute(
                "DELETE FROM reposted_ids WHERE track_id = ?1",
                params![track_id as i64],
            )?;
        }
        Ok(())
    }

    pub fn load_reposted_ids(&self) -> HashSet<u64> {
        let conn = self.conn.lock();
        let mut stmt = match conn.prepare("SELECT track_id FROM reposted_ids") {
            Ok(s) => s,
            Err(_) => return HashSet::new(),
        };
        stmt.query_map([], |r| r.get::<_, i64>(0))
            .ok()
            .map(|rows| rows.filter_map(|r| r.ok().map(|v| v as u64)).collect())
            .unwrap_or_default()
    }

    pub fn set_liked_id(&self, track_id: u64, liked: bool) -> Result<()> {
        let conn = self.conn.lock();
        if liked {
            conn.execute(
                "INSERT OR IGNORE INTO liked_ids (track_id) VALUES (?1)",
                params![track_id as i64],
            )?;
        } else {
            conn.execute(
                "DELETE FROM liked_ids WHERE track_id = ?1",
                params![track_id as i64],
            )?;
        }
        Ok(())
    }

    pub fn load_liked_ids(&self) -> HashSet<u64> {
        let conn = self.conn.lock();
        let mut stmt = match conn.prepare("SELECT track_id FROM liked_ids") {
            Ok(s) => s,
            Err(_) => return HashSet::new(),
        };
        stmt.query_map([], |r| r.get::<_, i64>(0))
            .ok()
            .map(|rows| rows.filter_map(|r| r.ok().map(|v| v as u64)).collect())
            .unwrap_or_default()
    }

    pub fn hide_channel(&self, user_id: u64, username: &str) -> Result<()> {
        if user_id == 0 {
            return Ok(());
        }
        let now = chrono::Utc::now().timestamp();
        let conn = self.conn.lock();
        conn.execute(
            "INSERT INTO hidden_channels(user_id, username, added_at) VALUES(?1, ?2, ?3)
             ON CONFLICT(user_id) DO UPDATE SET username = excluded.username, added_at = excluded.added_at",
            params![user_id as i64, username.trim(), now],
        )?;
        Ok(())
    }

    pub fn unhide_channel(&self, user_id: u64) -> Result<()> {
        let conn = self.conn.lock();
        conn.execute(
            "DELETE FROM hidden_channels WHERE user_id = ?1",
            params![user_id as i64],
        )?;
        Ok(())
    }

    pub fn list_hidden_channels(&self) -> Vec<HiddenChannel> {
        let conn = self.conn.lock();
        let mut stmt = match conn.prepare(
            "SELECT user_id, username FROM hidden_channels ORDER BY added_at DESC",
        ) {
            Ok(s) => s,
            Err(_) => return Vec::new(),
        };
        stmt.query_map([], |r| {
            Ok(HiddenChannel {
                user_id: r.get::<_, i64>(0)? as u64,
                username: r.get::<_, String>(1)?,
            })
        })
        .ok()
        .map(|rows| rows.filter_map(|r| r.ok()).collect())
        .unwrap_or_default()
    }

    pub fn set_blocked_tag(&self, tag: &str, blocked: bool) -> Result<()> {
        let norm = normalize_block_tag(tag);
        if norm.is_empty() {
            return Ok(());
        }
        let conn = self.conn.lock();
        if blocked {
            let now = chrono::Utc::now().timestamp();
            conn.execute(
                "INSERT INTO blocked_tags(tag, added_at) VALUES(?1, ?2)
                 ON CONFLICT(tag) DO UPDATE SET added_at = excluded.added_at",
                params![norm, now],
            )?;
        } else {
            conn.execute("DELETE FROM blocked_tags WHERE tag = ?1", params![norm])?;
        }
        Ok(())
    }

    pub fn list_blocked_tags(&self) -> Vec<String> {
        let conn = self.conn.lock();
        let mut stmt = match conn.prepare("SELECT tag FROM blocked_tags ORDER BY added_at ASC") {
            Ok(s) => s,
            Err(_) => return Vec::new(),
        };
        stmt.query_map([], |r| r.get::<_, String>(0))
            .ok()
            .map(|rows| rows.filter_map(|r| r.ok()).collect())
            .unwrap_or_default()
    }

    pub fn get_blocklist_whole_word(&self) -> bool {
        self.get_json::<bool>(BLOCKLIST_WHOLE_WORD_KEY)
            .unwrap_or(false)
    }

    pub fn set_blocklist_whole_word(&self, enabled: bool) -> Result<()> {
        self.set_json(BLOCKLIST_WHOLE_WORD_KEY, &enabled)
    }

    pub fn list_allowed_tracks(&self) -> Vec<AllowedTrack> {
        self.get_json::<Vec<AllowedTrack>>(BLOCKLIST_ALLOWED_TRACKS_KEY)
            .unwrap_or_default()
    }

    pub fn allow_track_in_filter(&self, track_id: u64, label: &str) -> Result<()> {
        if track_id == 0 {
            return Ok(());
        }
        let mut list = self.list_allowed_tracks();
        list.retain(|t| t.track_id != track_id);
        let clean_label = if label.trim().is_empty() {
            format!("id {track_id}")
        } else {
            label.trim().to_string()
        };
        list.insert(
            0,
            AllowedTrack {
                track_id,
                label: clean_label,
            },
        );
        self.set_json(BLOCKLIST_ALLOWED_TRACKS_KEY, &list)
    }

    pub fn remove_allowed_track(&self, track_id: u64) -> Result<()> {
        let mut list = self.list_allowed_tracks();
        let before = list.len();
        list.retain(|t| t.track_id != track_id);
        if list.len() != before {
            self.set_json(BLOCKLIST_ALLOWED_TRACKS_KEY, &list)?;
        }
        Ok(())
    }

    pub fn load_blocklist(&self) -> ContentBlocklist {
        ContentBlocklist {
            hidden_channels: self.list_hidden_channels(),
            blocked_tags: self.list_blocked_tags(),
            whole_word_only: self.get_blocklist_whole_word(),
            allowed_tracks: self.list_allowed_tracks(),
        }
    }

    pub fn register_offline_track(&self, track: &Track, file_path: &Path, size: u64) -> Result<()> {
        let json = serde_json::to_string(track)?;
        let now = chrono::Local::now().format("%Y-%m-%d %H:%M").to_string();
        let conn = self.conn.lock();
        conn.execute(
            "INSERT INTO offline_tracks (track_id, file_path, file_size, track_json, saved_at)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(track_id) DO UPDATE SET
               file_path = excluded.file_path,
               file_size = excluded.file_size,
               track_json = excluded.track_json,
               saved_at = excluded.saved_at",
            params![
                track.id as i64,
                file_path.to_string_lossy().as_ref(),
                size as i64,
                json,
                now
            ],
        )?;
        Ok(())
    }

    fn indexed_offline_path(&self, track_id: u64) -> Result<Option<PathBuf>> {
        let conn = self.conn.lock();
        let path: Option<String> = conn
            .query_row(
                "SELECT file_path FROM offline_tracks WHERE track_id = ?1",
                params![track_id as i64],
                |row| row.get(0),
            )
            .optional()?;
        Ok(path.map(PathBuf::from))
    }

    pub fn get_track_loudness(&self, track_id: u64) -> Option<TrackLoudness> {
        if track_id == 0 {
            return None;
        }
        self.get_json(&format!("loudness_v1_{track_id}"))
    }

    pub fn set_track_loudness(&self, track_id: u64, loudness: TrackLoudness) -> Result<()> {
        if track_id == 0 || !loudness.integrated_lufs.is_finite() {
            return Ok(());
        }
        self.set_json(&format!("loudness_v1_{track_id}"), &loudness)
    }

    pub fn get_track_audio_profile(&self, track_id: u64) -> Option<TrackAudioProfile> {
        if track_id == 0 {
            return None;
        }
        let mut p: TrackAudioProfile = self.get_json(&format!("audio_profile_v1_{track_id}"))?;
        p.sanitize();
        Some(p)
    }

    pub fn set_track_audio_profile(&self, track_id: u64, mut profile: TrackAudioProfile) -> Result<()> {
        if track_id == 0 {
            return Ok(());
        }
        profile.sanitize();
        self.set_json(&format!("audio_profile_v1_{track_id}"), &profile)
    }

    pub fn upsert_track_embedding(
        &self,
        track_id: u64,
        model: &str,
        mut mood_scores: MoodScores,
        qvec: &[i8],
    ) -> Result<()> {
        if track_id == 0 || qvec.len() < 64 || qvec.len() > 1024 {
            return Ok(());
        }
        mood_scores.sanitize();
        let mood_json = serde_json::to_string(&mood_scores)?;
        let raw: Vec<u8> = qvec.iter().map(|&b| b as u8).collect();
        let now = chrono::Utc::now().timestamp();
        let conn = self.conn.lock();
        conn.execute(
            "INSERT INTO track_embeddings (track_id, model, mood_json, qvec, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(track_id) DO UPDATE SET
               model = excluded.model,
               mood_json = excluded.mood_json,
               qvec = excluded.qvec,
               updated_at = excluded.updated_at",
            params![track_id as i64, model, mood_json, raw, now],
        )?;
        // Cap locally cached embeddings to prevent unbounded SQLite growth.
        const MAX_TRACK_EMBEDDINGS: i64 = 4000;
        const PRUNE_TRIGGER_EMBEDDINGS: i64 = 4200;
        let count: i64 = conn
            .query_row("SELECT COUNT(*) FROM track_embeddings", [], |r| r.get(0))
            .unwrap_or(0);
        if count > PRUNE_TRIGGER_EMBEDDINGS {
            let _ = conn.execute(
                "DELETE FROM track_embeddings WHERE track_id NOT IN (
                    SELECT track_id FROM track_embeddings ORDER BY updated_at DESC LIMIT ?1
                )",
                params![MAX_TRACK_EMBEDDINGS],
            );
        }
        Ok(())
    }

    pub fn get_track_embeddings_batch(
        &self,
        ids: &[u64],
    ) -> std::collections::HashMap<u64, CachedTrackEmbedding> {
        let mut out = std::collections::HashMap::new();
        if ids.is_empty() {
            return out;
        }
        let capped: Vec<u64> = ids.iter().copied().filter(|&id| id != 0).take(150).collect();
        if capped.is_empty() {
            return out;
        }
        let placeholders = vec!["?"; capped.len()].join(",");
        let sql = format!(
            "SELECT track_id, model, mood_json, qvec, updated_at
             FROM track_embeddings WHERE track_id IN ({placeholders})"
        );
        let conn = self.conn.lock();
        let Ok(mut stmt) = conn.prepare(&sql) else {
            return out;
        };
        let params_iter = rusqlite::params_from_iter(capped.iter().map(|&id| id as i64));
        let Ok(rows) = stmt.query_map(params_iter, |row| {
            let tid: i64 = row.get(0)?;
            let model: String = row.get(1)?;
            let mood_json: String = row.get(2)?;
            let raw: Vec<u8> = row.get(3)?;
            let updated_at: i64 = row.get(4)?;
            Ok((tid as u64, model, mood_json, raw, updated_at))
        }) else {
            return out;
        };
        for row in rows.flatten() {
            let (tid, model, mood_json, raw, updated_at) = row;
            if raw.len() < 64 {
                continue;
            }
            let mut mood_scores: MoodScores =
                serde_json::from_str(&mood_json).unwrap_or_default();
            mood_scores.sanitize();
            let qvec: Vec<i8> = raw.into_iter().map(|b| b as i8).collect();
            out.insert(
                tid,
                CachedTrackEmbedding {
                    model,
                    mood_scores,
                    qvec,
                    updated_at,
                },
            );
        }
        out
    }

    /// Returns up to `limit` locally cached CLAP+E5 track embeddings (for instant offline mood pools).
    pub fn get_local_embeddings_all(&self, limit: usize) -> Vec<(u64, CachedTrackEmbedding)> {
        let mut out = Vec::new();
        let cap = limit.clamp(1, 500) as i64;
        let conn = self.conn.lock();
        let Ok(mut stmt) = conn.prepare(
            "SELECT track_id, model, mood_json, qvec, updated_at
             FROM track_embeddings
             ORDER BY updated_at DESC
             LIMIT ?",
        ) else {
            return out;
        };
        let Ok(rows) = stmt.query_map([cap], |row| {
            let tid: i64 = row.get(0)?;
            let model: String = row.get(1)?;
            let mood_json: String = row.get(2)?;
            let raw: Vec<u8> = row.get(3)?;
            let updated_at: i64 = row.get(4)?;
            Ok((tid as u64, model, mood_json, raw, updated_at))
        }) else {
            return out;
        };
        for row in rows.flatten() {
            let (tid, model, mood_json, raw, updated_at) = row;
            if raw.len() < 64 {
                continue;
            }
            let mut mood_scores: MoodScores =
                serde_json::from_str(&mood_json).unwrap_or_default();
            mood_scores.sanitize();
            let qvec: Vec<i8> = raw.into_iter().map(|b| b as i8).collect();
            out.push((
                tid,
                CachedTrackEmbedding {
                    model,
                    mood_scores,
                    qvec,
                    updated_at,
                },
            ));
        }
        out
    }

    /// Reads previously stored baseline growth snapshots for the given track IDs.
    /// Chunks queries safely below SQLite's variable limit.
    pub fn get_track_growth_snapshots_batch(
        &self,
        ids: &[u64],
    ) -> std::collections::HashMap<u64, TrackGrowthSnapshot> {
        let mut out = std::collections::HashMap::new();
        if ids.is_empty() {
            return out;
        }
        let filtered: Vec<u64> = ids.iter().copied().filter(|&id| id != 0).collect();
        if filtered.is_empty() {
            return out;
        }
        let conn = self.conn.lock();
        for chunk in filtered.chunks(400) {
            let placeholders = vec!["?"; chunk.len()].join(",");
            let sql = format!(
                "SELECT track_id, user_id, plays, followers, likes, captured_at
                 FROM track_growth_snapshots WHERE track_id IN ({placeholders})"
            );
            let Ok(mut stmt) = conn.prepare(&sql) else {
                continue;
            };
            let params_iter = rusqlite::params_from_iter(chunk.iter().map(|&id| id as i64));
            let Ok(rows) = stmt.query_map(params_iter, |row| {
                let track_id: i64 = row.get(0)?;
                let user_id: i64 = row.get(1)?;
                let plays: i64 = row.get(2)?;
                let followers: i64 = row.get(3)?;
                let likes: i64 = row.get(4)?;
                let captured_at: i64 = row.get(5)?;
                Ok(TrackGrowthSnapshot {
                    track_id: track_id.max(0) as u64,
                    user_id: user_id.max(0) as u64,
                    plays: plays.max(0) as u64,
                    followers: followers.max(0) as u64,
                    likes: likes.max(0) as u64,
                    captured_at,
                })
            }) else {
                continue;
            };
            for snap in rows.flatten() {
                out.insert(snap.track_id, snap);
            }
        }
        out
    }

    /// Inserts baseline snapshots for newly seen tracks, fills missing `0` stats without moving
    /// `captured_at`, and rolls forward baselines older than 14 days so observed growth stays recent.
    pub fn record_track_growth_snapshots_batch(
        &self,
        samples: &[TrackGrowthSnapshot],
        now_ts: i64,
    ) -> Result<()> {
        if samples.is_empty() {
            return Ok(());
        }
        const ROLL_FORWARD_SECS: i64 = 14 * 86_400;
        const MAX_SNAPSHOTS: i64 = 5_000;
        const PRUNE_TRIGGER: i64 = 5_300;

        let mut conn = self.conn.lock();
        let tx = conn.transaction()?;
        {
            let mut insert_stmt = tx.prepare(
                "INSERT INTO track_growth_snapshots (track_id, user_id, plays, followers, likes, captured_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT(track_id) DO UPDATE SET
                   user_id = CASE
                       WHEN excluded.captured_at - track_growth_snapshots.captured_at >= ?7 THEN excluded.user_id
                       WHEN track_growth_snapshots.user_id = 0 THEN excluded.user_id
                       ELSE track_growth_snapshots.user_id
                   END,
                   plays = CASE
                       WHEN excluded.captured_at - track_growth_snapshots.captured_at >= ?7 THEN excluded.plays
                       WHEN track_growth_snapshots.plays = 0 AND excluded.plays > 0 THEN excluded.plays
                       ELSE track_growth_snapshots.plays
                   END,
                   followers = CASE
                       WHEN excluded.captured_at - track_growth_snapshots.captured_at >= ?7 THEN excluded.followers
                       WHEN track_growth_snapshots.followers = 0 AND excluded.followers > 0 THEN excluded.followers
                       ELSE track_growth_snapshots.followers
                   END,
                   likes = CASE
                       WHEN excluded.captured_at - track_growth_snapshots.captured_at >= ?7 THEN excluded.likes
                       WHEN track_growth_snapshots.likes = 0 AND excluded.likes > 0 THEN excluded.likes
                       ELSE track_growth_snapshots.likes
                   END,
                   captured_at = CASE
                       WHEN excluded.captured_at - track_growth_snapshots.captured_at >= ?7 THEN excluded.captured_at
                       ELSE track_growth_snapshots.captured_at
                   END",
            )?;
            for s in samples {
                if s.track_id == 0 {
                    continue;
                }
                let ts = if s.captured_at > 0 { s.captured_at } else { now_ts };
                insert_stmt.execute(params![
                    s.track_id as i64,
                    s.user_id as i64,
                    s.plays as i64,
                    s.followers as i64,
                    s.likes as i64,
                    ts,
                    ROLL_FORWARD_SECS,
                ])?;
            }
        }
        let count: i64 = tx
            .query_row("SELECT COUNT(*) FROM track_growth_snapshots", [], |r| r.get(0))
            .unwrap_or(0);
        if count > PRUNE_TRIGGER {
            let _ = tx.execute(
                "DELETE FROM track_growth_snapshots WHERE track_id NOT IN (
                    SELECT track_id FROM track_growth_snapshots ORDER BY captured_at DESC LIMIT ?1
                )",
                params![MAX_SNAPSHOTS],
            );
        }
        tx.commit()?;
        Ok(())
    }

    /// Records contextual mood feedback (`(track_id, mood) -> delta`), clamped to `-10..=+10`.
    pub fn record_track_mood_feedback(
        &self,
        track_id: u64,
        mood_tag: &str,
        delta: i32,
    ) -> Result<()> {
        if track_id == 0 || mood_tag.is_empty() {
            return Ok(());
        }
        let key = format!("mood_fb_v1_{mood_tag}");
        let mut map: std::collections::HashMap<u64, i32> = self.get_json(&key).unwrap_or_default();
        let cur = map.get(&track_id).copied().unwrap_or(0);
        let next = (cur + delta).clamp(-10, 10);
        if next == 0 {
            map.remove(&track_id);
        } else {
            map.insert(track_id, next);
        }
        if map.len() > 2000 {
            // Drop neutral/smallest-magnitude entries first to stay bounded.
            let mut entries: Vec<(u64, i32)> = map.into_iter().collect();
            entries.sort_by_key(|&(_, v)| -v.abs());
            entries.truncate(1500);
            map = entries.into_iter().collect();
        }
        self.set_json(&key, &map)
    }

    pub fn load_mood_feedback_map(&self, mood_tag: &str) -> std::collections::HashMap<u64, i32> {
        if mood_tag.is_empty() {
            return std::collections::HashMap::new();
        }
        self.get_json(&format!("mood_fb_v1_{mood_tag}"))
            .unwrap_or_default()
    }

    pub fn get_offline_track_path(&self, track_id: u64) -> Option<PathBuf> {
        self.indexed_offline_path(track_id)
            .ok()
            .flatten()
            .filter(|path| path.is_file())
    }

    pub fn list_offline_tracks(&self) -> Vec<OfflineTrackEntry> {
        // Collect raw DB rows and release the SQLite mutex BEFORE doing filesystem stat (`Path::exists`)
        // and JSON deserialization, avoiding lock contention across UI/audio threads.
        let rows: Vec<(String, u64, String, String)> = {
            let conn = self.conn.lock();
            let mut stmt = match conn.prepare(
                "SELECT file_path, file_size, track_json, saved_at FROM offline_tracks ORDER BY saved_at DESC",
            ) {
                Ok(s) => s,
                Err(_) => return Vec::new(),
            };
            stmt.query_map([], |r| {
                let file_path: String = r.get(0)?;
                let file_size: i64 = r.get(1)?;
                let track_json: String = r.get(2)?;
                let saved_at: String = r.get(3)?;
                Ok((file_path, file_size as u64, track_json, saved_at))
            })
            .ok()
            .map(|iter| iter.filter_map(|r| r.ok()).collect())
            .unwrap_or_default()
        };

        rows.into_iter()
            .filter(|(p, _, _, _)| Path::new(p).exists())
            .filter_map(|(file_path, file_size_bytes, track_json, saved_at)| {
                let track: Track = serde_json::from_str(&track_json).ok()?;
                Some(OfflineTrackEntry {
                    track,
                    file_path,
                    file_size_bytes,
                    saved_at,
                })
            })
            .collect()
    }

    pub fn with_offline_file_lock<T>(&self, operation: impl FnOnce() -> Result<T>) -> Result<T> {
        let _guard = self.offline_io.lock();
        operation()
    }

    pub fn remove_offline_track(&self, track_id: u64) -> Result<()> {
        self.with_offline_file_lock(|| {
            if let Some(path) = self.indexed_offline_path(track_id)? {
                anyhow::ensure!(
                    path.parent() == Some(self.paths.downloads_dir.as_path()),
                    "Офлайн-файл находится вне папки загрузок"
                );
                match std::fs::remove_file(&path) {
                    Ok(()) => {}
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(error) => return Err(error).context("Не удалось удалить офлайн-файл"),
                }
            }
            self.conn.lock().execute(
                "DELETE FROM offline_tracks WHERE track_id = ?1",
                [track_id as i64],
            )?;
            Ok(())
        })
    }

    fn dir_size_safe(path: &Path) -> u64 {
        if !std::fs::symlink_metadata(path)
            .is_ok_and(|meta| meta.is_dir() && !is_link_or_reparse(&meta))
        {
            return 0;
        }
        std::fs::read_dir(path)
            .ok()
            .map(|rd| {
                rd.filter_map(|e| e.ok())
                    .map(|e| {
                        let p = e.path();
                        let Ok(meta) = std::fs::symlink_metadata(&p) else {
                            return 0;
                        };
                        if is_link_or_reparse(&meta) {
                            0
                        } else if meta.is_dir() {
                            Self::dir_size_safe(&p)
                        } else if meta.is_file() {
                            meta.len()
                        } else {
                            0
                        }
                    })
                    .sum()
            })
            .unwrap_or(0)
    }

    fn wallpapers_dir(&self) -> PathBuf {
        self.paths.themes_dir.join("wallpapers")
    }

    pub fn cache_size_bytes(&self) -> u64 {
        Self::dir_size_safe(&self.paths.artwork_cache)
            + Self::dir_size_safe(&self.paths.waveform_cache)
            + Self::dir_size_safe(&self.paths.audio_cache)
            + Self::dir_size_safe(&self.wallpapers_dir())
    }

    pub fn cache_breakdown(&self) -> CacheBreakdown {
        let mut db_bytes = 0u64;
        for path in [
            self.paths.db_path.clone(),
            self.paths.db_path.with_extension("db-wal"),
            self.paths.db_path.with_extension("db-shm"),
        ] {
            if let Ok(meta) = std::fs::symlink_metadata(&path)
                && meta.is_file()
            {
                db_bytes = db_bytes.saturating_add(meta.len());
            }
        }
        CacheBreakdown {
            artwork_bytes: Self::dir_size_safe(&self.paths.artwork_cache),
            waveform_bytes: Self::dir_size_safe(&self.paths.waveform_cache),
            audio_bytes: Self::dir_size_safe(&self.paths.audio_cache),
            wallpapers_bytes: Self::dir_size_safe(&self.wallpapers_dir()),
            offline_bytes: Self::dir_size_safe(&self.paths.downloads_dir),
            db_bytes,
        }
    }

    pub fn clear_media_cache(&self) -> Result<()> {
        let report = self.clear_media_cache_report();
        if !report.is_complete() {
            let reason = report
                .errors
                .first()
                .map(String::as_str)
                .unwrap_or(rc_net::loc("file in use", "файл занят"));
            if rc_net::is_russian() {
                anyhow::bail!(
                    "Очищено {} файлов, пропущено {} ({reason})",
                    report.deleted_files,
                    report.skipped_files,
                );
            } else {
                anyhow::bail!(
                    "Cleared {} files, skipped {} ({reason})",
                    report.deleted_files,
                    report.skipped_files,
                );
            }
        }
        Ok(())
    }

    /// Removes cached wallpaper files not listed in `keep_file_names` (e.g. active/saved themes).
    pub fn clear_unused_wallpapers_report(&self, keep_file_names: &HashSet<String>) -> FileOperationReport {
        let mut report = FileOperationReport::default();
        let dir = self.wallpapers_dir();
        if !std::fs::symlink_metadata(&dir)
            .is_ok_and(|meta| meta.is_dir() && !is_link_or_reparse(&meta))
        {
            return report;
        }
        let Ok(rd) = std::fs::read_dir(&dir) else {
            return report;
        };
        for entry in rd.flatten() {
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if !ft.is_file() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            if keep_file_names.contains(&name) {
                continue;
            }
            let path = entry.path();
            let len = entry.metadata().map(|m| m.len()).unwrap_or(0);
            match std::fs::remove_file(&path) {
                Ok(()) => {
                    report.deleted_files += 1;
                    report.freed_bytes = report.freed_bytes.saturating_add(len);
                }
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                Err(err) => {
                    report.skipped_files += 1;
                    if report.errors.len() < 8 {
                        report.errors.push(format!("{name}: {}", err.kind()));
                    }
                }
            }
        }
        report
    }

    /// Cleans media cache directories and reports exact deleted files, freed bytes, and any skipped/locked files.
    pub fn clear_media_cache_report(&self) -> FileOperationReport {
        let mut report = FileOperationReport::default();
        for dir in [
            self.paths.artwork_cache.clone(),
            self.paths.artwork_cache.join("thumbs"),
            self.paths.waveform_cache.clone(),
            self.paths.audio_cache.clone(),
        ] {
            if !std::fs::symlink_metadata(&dir)
                .is_ok_and(|meta| meta.is_dir() && !is_link_or_reparse(&meta))
            {
                continue;
            }
            match std::fs::read_dir(&dir) {
                Ok(rd) => {
                    for entry_res in rd {
                        match entry_res {
                            Ok(entry) => {
                                let path = entry.path();
                                let Ok(ft) = entry.file_type() else {
                                    report.skipped_files += 1;
                                    continue;
                                };
                                if ft.is_file() {
                                    let len = entry.metadata().map(|m| m.len()).unwrap_or(0);
                                    match std::fs::remove_file(&path) {
                                        Ok(()) => {
                                            report.deleted_files += 1;
                                            report.freed_bytes =
                                                report.freed_bytes.saturating_add(len);
                                        }
                                        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                                        Err(err) => {
                                            report.skipped_files += 1;
                                            if report.errors.len() < 8 {
                                                report.errors.push(format!(
                                                    "{}: {}",
                                                    path.file_name()
                                                        .and_then(|n| n.to_str())
                                                        .unwrap_or("file"),
                                                    err.kind()
                                                ));
                                            }
                                        }
                                    }
                                }
                            }
                            Err(err) => {
                                report.skipped_files += 1;
                                if report.errors.len() < 8 {
                                    report.errors.push(format!("dir entry: {}", err.kind()));
                                }
                            }
                        }
                    }
                }
                Err(err) => {
                    report.skipped_files += 1;
                    if report.errors.len() < 8 {
                        report.errors.push(format!("read_dir: {}", err.kind()));
                    }
                }
            }
        }
        report
    }

    /// Enforces an LRU disk cache quota across artwork, waveform, audio, and wallpaper cache directories.
    /// Any wallpaper filename present in `keep_wallpapers` is protected from eviction.
    pub fn enforce_cache_quota(&self, max_bytes: u64) -> u64 {
        self.enforce_cache_quota_with_keep(max_bytes, &HashSet::new())
    }

    pub fn enforce_cache_quota_with_keep(
        &self,
        max_bytes: u64,
        keep_wallpapers: &HashSet<String>,
    ) -> u64 {
        let mut files: Vec<(PathBuf, u64, std::time::SystemTime)> = Vec::new();
        let mut total = 0u64;
        let wp_dir = self.wallpapers_dir();
        for dir in [
            self.paths.artwork_cache.clone(),
            self.paths.artwork_cache.join("thumbs"),
            self.paths.waveform_cache.clone(),
            self.paths.audio_cache.clone(),
            wp_dir.clone(),
        ] {
            let is_wp = dir == wp_dir;
            if std::fs::symlink_metadata(&dir)
                .is_ok_and(|meta| meta.is_dir() && !is_link_or_reparse(&meta))
                && let Ok(rd) = std::fs::read_dir(dir)
            {
                for entry in rd.flatten() {
                    let path = entry.path();
                    if entry.file_type().is_ok_and(|kind| kind.is_file())
                        && let Ok(meta) = entry.metadata()
                    {
                        if is_wp
                            && let Some(name) = entry.file_name().to_str()
                            && keep_wallpapers.contains(name)
                        {
                            continue;
                        }
                        let len = meta.len();
                        total = total.saturating_add(len);
                        let mtime = meta.modified().unwrap_or(std::time::SystemTime::UNIX_EPOCH);
                        files.push((path, len, mtime));
                    }
                }
            }
        }
        if total <= max_bytes {
            return 0;
        }
        files.sort_by_key(|(_, _, mtime)| *mtime);
        let mut freed = 0u64;
        for (path, len, _) in files {
            if total <= max_bytes {
                break;
            }
            if std::fs::remove_file(&path).is_ok() {
                total = total.saturating_sub(len);
                freed = freed.saturating_add(len);
            }
        }
        freed
    }

    pub fn delete_lyrics_cache(&self, track_id: u64) -> Result<()> {
        let conn = self.conn.lock();
        conn.execute(
            "DELETE FROM lyrics_cache WHERE track_id = ?1",
            params![track_id as i64],
        )?;
        Ok(())
    }

    /// Recursively scans local PC folders for audio files (`.mp3`, `.flac`, `.wav`, `.ogg`, `.m4a`, `.aac`).
    pub fn scan_local_music_folders(&self, folders: &[String]) -> Vec<Track> {
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        for root in folders {
            let p = Path::new(root.trim());
            if p.exists() && p.is_dir() {
                collect_local_tracks_recursive(p, 0, &mut seen, &mut out);
            }
        }
        out.sort_by_key(|a| a.title.to_lowercase());
        out
    }

    pub fn delete_search_history_item(&self, query: &str) -> Result<()> {
        let conn = self.conn.lock();
        conn.execute(
            "DELETE FROM search_history WHERE query = ?1",
            params![query],
        )?;
        Ok(())
    }

    pub fn record_play(&self, track: &Track, listened_ms: u64) -> Result<()> {
        let now = chrono::Utc::now().timestamp();
        self.record_play_checkpoint(track, now, listened_ms, None)
    }

    /// Inserts or updates a listening session row keyed by `(track_id, started_at)` so periodic
    /// checkpoints update `listened_ms` in real time and mark the row dirty (`synced_at = NULL`)
    /// without duplicating plays on either the client or the server.
    pub fn record_play_checkpoint(
        &self,
        track: &Track,
        started_at: i64,
        listened_ms: u64,
        origin: Option<&str>,
    ) -> Result<()> {
        if listened_ms < 1_000 || track.id == 0 {
            return Ok(());
        }
        let ts = if started_at > 0 {
            started_at
        } else {
            chrono::Utc::now().timestamp()
        };
        let clean_origin = origin
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.chars().take(64).collect::<String>());
        let clean_genre = track
            .genre
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let conn = self.conn.lock();
        let existing_id: Option<(i64, i64)> = conn
            .query_row(
                "SELECT id, listened_ms FROM play_history
                 WHERE track_id = ?1 AND started_at = ?2 AND source = 'nimbus'
                 LIMIT 1",
                params![track.id as i64, ts],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        if let Some((row_id, prev_ms)) = existing_id {
            if (listened_ms as i64) > prev_ms {
                conn.execute(
                    "UPDATE play_history
                     SET listened_ms = ?2,
                         origin = COALESCE(?3, origin),
                         synced_at = NULL
                     WHERE id = ?1",
                    params![row_id, listened_ms as i64, clean_origin.as_deref()],
                )?;
            }
            return Ok(());
        }
        conn.execute(
            "INSERT INTO play_history (track_id, title, artist, artwork_url, started_at, listened_ms, genre, origin)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                track.id as i64,
                track.title,
                track.user.display_name(),
                track.best_artwork_url(),
                ts,
                listened_ms as i64,
                clean_genre,
                clean_origin.as_deref(),
            ],
        )?;
        Ok(())
    }

    /// Merges remote SoundCloud `/me/play-history/tracks` events into local `play_history`.
    /// Deduplicates by `(track_id, started_at ±90s)` so Nimbus-logged plays (with exact `listened_ms`)
    /// are never doubled. Returns the number of newly persisted events.
    pub fn merge_remote_plays(&self, events: &[crate::stats::RemotePlayEvent]) -> Result<usize> {
        if events.is_empty() {
            return Ok(0);
        }
        let mut conn = self.conn.lock();
        let tx = conn.transaction()?;
        let mut inserted = 0usize;
        {
            let mut check_stmt = tx.prepare(
                "SELECT 1 FROM play_history WHERE track_id = ?1 AND started_at BETWEEN ?2 AND ?3 LIMIT 1",
            )?;
            let mut insert_stmt = tx.prepare(
                "INSERT INTO play_history (track_id, title, artist, artwork_url, started_at, listened_ms, source)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            )?;
            for ev in events {
                let tid = ev.track.id;
                if tid == 0 || ev.played_at <= 0 || ev.track.title.trim().is_empty() {
                    continue;
                }
                let exists = check_stmt
                    .exists(params![tid as i64, ev.played_at - 90, ev.played_at + 90])
                    .unwrap_or(false);
                if exists {
                    continue;
                }
                let est_ms = ev.track.duration_ms().clamp(15_000, 210_000);
                insert_stmt.execute(params![
                    tid as i64,
                    ev.track.title,
                    ev.track.user.display_name(),
                    ev.track.best_artwork_url(),
                    ev.played_at,
                    est_ms as i64,
                    crate::stats::PlaySource::SoundCloud.as_str(),
                ])?;
                inserted += 1;
            }
        }
        tx.commit()?;
        Ok(inserted)
    }

    /// Returns up to `limit` local play history rows that have not yet been uploaded to Nimbus Server DB.
    /// Rows are ordered oldest-first so resumable batch sync drains chronologically.
    pub fn list_unsynced_play_records(
        &self,
        limit: usize,
    ) -> Vec<(i64, crate::stats::SyncPlayRecord)> {
        let cap = limit.clamp(1, 500) as i64;
        let conn = self.conn.lock();
        let mut stmt = match conn.prepare(
            "SELECT id, track_id, title, artist, artwork_url, started_at, listened_ms, source, genre, origin
             FROM play_history
             WHERE synced_at IS NULL
             ORDER BY id ASC
             LIMIT ?1",
        ) {
            Ok(s) => s,
            Err(_) => return Vec::new(),
        };
        stmt.query_map(params![cap], |r| {
            let src_s: String = r.get(7).unwrap_or_else(|_| "nimbus".to_string());
            let source = if src_s == "soundcloud" {
                crate::stats::PlaySource::SoundCloud
            } else {
                crate::stats::PlaySource::Nimbus
            };
            Ok((
                r.get::<_, i64>(0)?,
                crate::stats::SyncPlayRecord {
                    track_id: r.get::<_, i64>(1)? as u64,
                    title: r.get(2)?,
                    artist: r.get(3)?,
                    artwork_url: r.get(4)?,
                    genre: r.get(8).ok().flatten(),
                    origin: r.get(9).ok().flatten(),
                    started_at: r.get(5)?,
                    listened_ms: r.get::<_, i64>(6)? as u64,
                    source,
                },
            ))
        })
        .ok()
        .map(|rows| rows.filter_map(|r| r.ok()).collect())
        .unwrap_or_default()
    }

    /// Marks the given local `play_history` row IDs as successfully synced to Nimbus Server DB.
    pub fn mark_play_records_synced(&self, row_ids: &[i64]) -> Result<usize> {
        if row_ids.is_empty() {
            return Ok(0);
        }
        let now = chrono::Utc::now().timestamp();
        let mut conn = self.conn.lock();
        let tx = conn.transaction()?;
        let mut updated = 0usize;
        {
            let mut stmt = tx.prepare(
                "UPDATE play_history SET synced_at = ?2 WHERE id = ?1 AND synced_at IS NULL",
            )?;
            for &id in row_ids {
                updated += stmt.execute(params![id, now])?;
            }
        }
        tx.commit()?;
        Ok(updated)
    }

    /// Exports all stored plays in canonical `SyncPlayRecord` format ready to upload to a Nimbus server DB.
    pub fn list_sync_play_records(&self) -> Vec<crate::stats::SyncPlayRecord> {
        let conn = self.conn.lock();
        let mut stmt = match conn.prepare(
            "SELECT track_id, title, artist, artwork_url, started_at, listened_ms, source, genre, origin
             FROM play_history ORDER BY started_at DESC",
        ) {
            Ok(s) => s,
            Err(_) => return Vec::new(),
        };
        stmt.query_map([], |r| {
            let src_s: String = r.get(6).unwrap_or_else(|_| "nimbus".to_string());
            let source = if src_s == "soundcloud" {
                crate::stats::PlaySource::SoundCloud
            } else {
                crate::stats::PlaySource::Nimbus
            };
            Ok(crate::stats::SyncPlayRecord {
                track_id: r.get::<_, i64>(0)? as u64,
                title: r.get(1)?,
                artist: r.get(2)?,
                artwork_url: r.get(3)?,
                genre: r.get(7).ok().flatten(),
                origin: r.get(8).ok().flatten(),
                started_at: r.get(4)?,
                listened_ms: r.get::<_, i64>(5)? as u64,
                source,
            })
        })
        .ok()
        .map(|rows| rows.filter_map(|r| r.ok()).collect())
        .unwrap_or_default()
    }

    pub fn list_play_history(&self) -> Vec<crate::stats::PlayHistoryRow> {
        let conn = self.conn.lock();
        let mut stmt = match conn.prepare(
            "SELECT track_id, title, artist, artwork_url, started_at, listened_ms
             FROM play_history ORDER BY started_at DESC",
        ) {
            Ok(s) => s,
            Err(_) => return Vec::new(),
        };
        stmt.query_map([], |r| {
            Ok(crate::stats::PlayHistoryRow {
                track_id: r.get::<_, i64>(0)? as u64,
                title: r.get(1)?,
                artist: r.get(2)?,
                artwork_url: r.get(3)?,
                started_at: r.get(4)?,
                listened_ms: r.get::<_, i64>(5)? as u64,
            })
        })
        .ok()
        .map(|rows| rows.filter_map(|r| r.ok()).collect())
        .unwrap_or_default()
    }

    /// Bounded recent play history query (uses `idx_play_history_started_at` without scanning all rows).
    pub fn list_play_history_recent(&self, limit: usize) -> Vec<crate::stats::PlayHistoryRow> {
        if limit == 0 {
            return Vec::new();
        }
        let conn = self.conn.lock();
        let mut stmt = match conn.prepare(
            "SELECT track_id, title, artist, artwork_url, started_at, listened_ms
             FROM play_history ORDER BY started_at DESC LIMIT ?1",
        ) {
            Ok(s) => s,
            Err(_) => return Vec::new(),
        };
        stmt.query_map(params![limit as i64], |r| {
            Ok(crate::stats::PlayHistoryRow {
                track_id: r.get::<_, i64>(0)? as u64,
                title: r.get(1)?,
                artist: r.get(2)?,
                artwork_url: r.get(3)?,
                started_at: r.get(4)?,
                listened_ms: r.get::<_, i64>(5)? as u64,
            })
        })
        .ok()
        .map(|rows| rows.filter_map(|r| r.ok()).collect())
        .unwrap_or_default()
    }

    pub fn get_lyrics_cache(&self, track_id: u64) -> Option<String> {
        self.get_lyrics_cache_entry(track_id).map(|(p, _)| p)
    }

    /// Loads and deserializes cached `TrackLyrics` for `track_id` with its persisted sync offset applied.
    pub fn load_cached_lyrics(&self, track_id: u64) -> Option<crate::lyrics::TrackLyrics> {
        let raw = self.get_lyrics_cache(track_id)?;
        let mut parsed: crate::lyrics::TrackLyrics = serde_json::from_str(&raw).ok()?;
        let off_ms = self.get_lyrics_offset_ms(track_id);
        if off_ms != 0 {
            parsed.offset_secs = off_ms as f64 / 1000.0;
        }
        Some(parsed)
    }

    pub fn get_lyrics_cache_entry(&self, track_id: u64) -> Option<(String, i64)> {
        let conn = self.conn.lock();
        conn.query_row(
            "SELECT payload_json, cached_at FROM lyrics_cache WHERE track_id = ?1",
            params![track_id as i64],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .ok()
    }

    /// Returns the persisted per-track lyrics sync offset in milliseconds (`0` if unset).
    pub fn get_lyrics_offset_ms(&self, track_id: u64) -> i64 {
        if track_id == 0 {
            return 0;
        }
        self.get_json::<i64>(&format!("lyrics_offset_ms:{track_id}"))
            .unwrap_or(0)
    }

    /// Persists the per-track lyrics sync offset in milliseconds (removes the key when `offset_ms == 0`).
    pub fn set_lyrics_offset_ms(&self, track_id: u64, offset_ms: i64) -> Result<()> {
        if track_id == 0 {
            return Ok(());
        }
        let key = format!("lyrics_offset_ms:{track_id}");
        if offset_ms == 0 {
            self.delete_kv(&key)
        } else {
            self.set_json(&key, &offset_ms)
        }
    }

    pub fn set_lyrics_cache(&self, track_id: u64, payload_json: &str) -> Result<()> {
        let now = chrono::Utc::now().timestamp();
        let mut conn = self.conn.lock();
        let tx = conn.transaction()?;
        tx.execute(
            "INSERT INTO lyrics_cache (track_id, payload_json, cached_at)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(track_id) DO UPDATE SET payload_json = excluded.payload_json, cached_at = excluded.cached_at",
            params![track_id as i64, payload_json, now],
        )?;
        // Cap cache at 500 entries to keep disk usage tiny
        tx.execute(
            "DELETE FROM lyrics_cache WHERE track_id NOT IN (
                 SELECT track_id FROM lyrics_cache ORDER BY cached_at DESC LIMIT 500
             )",
            [],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn get_comments_cache(&self, track_id: u64, max_age_secs: i64) -> Option<String> {
        let now = chrono::Utc::now().timestamp();
        let conn = self.conn.lock();
        let (payload, cached_at): (String, i64) = conn
            .query_row(
                "SELECT payload_json, cached_at FROM track_comments_cache WHERE track_id = ?1",
                params![track_id as i64],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .ok()?;
        if now.saturating_sub(cached_at) <= max_age_secs {
            Some(payload)
        } else {
            None
        }
    }

    pub fn set_comments_cache(&self, track_id: u64, payload_json: &str) -> Result<()> {
        let now = chrono::Utc::now().timestamp();
        let mut conn = self.conn.lock();
        let tx = conn.transaction()?;
        tx.execute(
            "INSERT INTO track_comments_cache (track_id, payload_json, cached_at)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(track_id) DO UPDATE SET payload_json = excluded.payload_json, cached_at = excluded.cached_at",
            params![track_id as i64, payload_json, now],
        )?;
        // Cap cache at 500 most recent entries
        tx.execute(
            "DELETE FROM track_comments_cache WHERE track_id NOT IN (
                 SELECT track_id FROM track_comments_cache ORDER BY cached_at DESC LIMIT 500
             )",
            [],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn invalidate_comments_cache(&self, track_id: u64) -> Result<()> {
        let conn = self.conn.lock();
        conn.execute(
            "DELETE FROM track_comments_cache WHERE track_id = ?1",
            params![track_id as i64],
        )?;
        Ok(())
    }

    pub fn load_local_playlists(&self) -> Vec<crate::portable_lists::LocalPlaylist> {
        self.load_local_playlists_checked().unwrap_or_default()
    }

    /// Checked local playlist load: distinguishes absent key (`Ok(vec![])`), corrupt JSON (`Err(StorageError::CorruptJson)`
    /// with automatic raw-byte backup!), and SQLite I/O failure (`Err(StorageError::Sql)`).
    pub fn load_local_playlists_checked(
        &self,
    ) -> std::result::Result<Vec<crate::portable_lists::LocalPlaylist>, StorageError> {
        Ok(self
            .get_json_checked::<Vec<crate::portable_lists::LocalPlaylist>>("local_playlists_v1")?
            .unwrap_or_default())
    }

    pub fn save_local_playlists(
        &self,
        lists: &[crate::portable_lists::LocalPlaylist],
    ) -> Result<()> {
        self.set_json("local_playlists_v1", &lists)
    }
}

fn protect_json(json: &[u8]) -> Result<Vec<u8>> {
    let mut blob = SECRET_JSON_PREFIX.to_vec();
    blob.extend(dpapi::protect_bytes(json)?);
    Ok(blob)
}

fn is_link_or_reparse(meta: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    meta.file_type().is_symlink()
}

fn collect_local_tracks_recursive(
    dir: &Path,
    depth: usize,
    seen: &mut HashSet<String>,
    out: &mut Vec<Track>,
) {
    if depth > 6 {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in rd.flatten() {
        let path = entry.path();
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if is_link_or_reparse(&meta) {
            continue;
        }
        if meta.is_dir() {
            collect_local_tracks_recursive(&path, depth + 1, seen, out);
            continue;
        }
        if !meta.is_file() {
            continue;
        }
        let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
            continue;
        };
        let ext_l = ext.to_ascii_lowercase();
        if !matches!(
            ext_l.as_str(),
            "mp3" | "flac" | "wav" | "ogg" | "m4a" | "aac" | "opus"
        ) {
            continue;
        }
        let full_str = path.to_string_lossy().to_string();
        if !seen.insert(full_str.clone()) {
            continue;
        }
        let stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("Local Track")
            .trim();
        let (artist, title) = if let Some((a, t)) = stem
            .split_once(" - ")
            .or_else(|| stem.split_once(" — "))
            .or_else(|| stem.split_once(" – "))
        {
            (a.trim().to_string(), t.trim().to_string())
        } else {
            ("Local PC".to_string(), stem.to_string())
        };
        let id = local_path_track_id(&full_str);
        out.push(Track {
            id,
            title,
            user: crate::models::UserProfile {
                id: 0,
                username: artist,
                ..Default::default()
            },
            duration: local_audio_duration_ms(&path, &ext_l).unwrap_or_default(),
            genre: Some(format!("Local {}", ext_l.to_ascii_uppercase())),
            local_path: Some(full_str),
            ..Default::default()
        });
    }
}

fn local_audio_duration_ms(path: &Path, extension: &str) -> Option<u64> {
    use symphonia::core::formats::{TrackType, probe::Hint};
    use symphonia::core::io::MediaSourceStream;
    let file = std::fs::File::open(path).ok()?;
    let source = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    hint.with_extension(extension);
    let format = symphonia::default::get_probe()
        .probe(&hint, source, Default::default(), Default::default())
        .ok()?;
    let track = format.default_track(TrackType::Audio)?;
    let duration = track.time_base?.calc_duration(track.duration?)?;
    u64::try_from(duration.as_millis()).ok()
}

fn local_path_track_id(path: &str) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for &b in path.as_bytes() {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    0x8000_0000_0000_0000 | (hash & 0x7FFF_FFFF_FFFF_FFFF)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_paths(name: &str) -> AppPaths {
        let time = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "nimbus-test-{name}-{}-{time}",
            std::process::id()
        ));
        std::fs::create_dir(&root).unwrap();
        AppPaths {
            db_path: root.join("nimbus.db"),
            is_portable: true,
            artwork_cache: root.join("artwork"),
            waveform_cache: root.join("waveforms"),
            audio_cache: root.join("audio"),
            downloads_dir: root.join("downloads"),
            themes_dir: root.join("themes"),
            root,
        }
    }

    #[test]
    fn failed_offline_removal_preserves_database_record() {
        let paths = test_paths("offline-removal");
        let target = paths.downloads_dir.join("not-a-file.mp3");
        std::fs::create_dir_all(&target).unwrap();
        let storage = Storage::open_at(paths.clone()).unwrap();
        let track = Track {
            id: 42,
            ..Default::default()
        };
        storage.register_offline_track(&track, &target, 0).unwrap();
        assert!(storage.remove_offline_track(42).is_err());
        assert_eq!(storage.indexed_offline_path(42).unwrap(), Some(target));
        drop(storage);
        std::fs::remove_dir_all(paths.root).unwrap();
    }

    #[test]
    fn quota_evicts_oldest_cache_entry_across_directories() {
        let paths = test_paths("quota");
        for dir in [
            &paths.artwork_cache,
            &paths.waveform_cache,
            &paths.audio_cache,
        ] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let old = paths.artwork_cache.join("old.jpg");
        let recent = paths.waveform_cache.join("recent.json");
        std::fs::write(&old, b"old!").unwrap();
        std::fs::write(&recent, b"new!").unwrap();
        let old_time = std::time::SystemTime::now() - std::time::Duration::from_secs(120);
        std::fs::OpenOptions::new()
            .write(true)
            .open(&old)
            .unwrap()
            .set_modified(old_time)
            .unwrap();
        let storage = Storage::open_at(paths.clone()).unwrap();
        assert_eq!(storage.enforce_cache_quota(4), 4);
        assert!(!old.exists());
        assert!(recent.exists());
        drop(storage);
        std::fs::remove_dir_all(paths.root).unwrap();
    }

    #[test]
    fn legacy_snapshot_includes_uncheckpointed_records() {
        let paths = test_paths("wal");
        let old_path = paths.root.join("rustcloud.db");
        let old = Connection::open(&old_path).unwrap();
        old.execute_batch(
            "PRAGMA journal_mode=WAL; PRAGMA wal_autocheckpoint=0;
            CREATE TABLE demo(value TEXT); INSERT INTO demo VALUES ('stored in WAL');",
        )
        .unwrap();
        assert!(paths.root.join("rustcloud.db-wal").exists());
        migrate_legacy_database(&old_path, &paths.db_path).unwrap();
        let snapshot = Connection::open(&paths.db_path).unwrap();
        let value: String = snapshot
            .query_row("SELECT value FROM demo", [], |row| row.get(0))
            .unwrap();
        assert_eq!(value, "stored in WAL");
        assert!(old_path.exists());
        drop((snapshot, old));
        std::fs::remove_dir_all(paths.root).unwrap();
    }

    #[test]
    fn legacy_credentials_migrate_and_social_rows_remain_account_scoped() {
        let paths = test_paths("credentials");
        let storage = Storage::open_at(paths.clone()).unwrap();
        storage.set_json("legacy", &"fixture-secret").unwrap();
        assert_eq!(
            storage
                .get_protected_json::<String>("legacy")
                .unwrap()
                .as_deref(),
            Some("fixture-secret")
        );
        let saved = storage.get_kv_bytes("legacy").unwrap();
        assert!(saved.starts_with(SECRET_JSON_PREFIX));
        assert!(!saved.windows(14).any(|chunk| chunk == b"fixture-secret"));
        storage.set_social_id(1, SocialKind::Like, 8, true).unwrap();
        storage
            .set_social_id(2, SocialKind::Follow, 8, true)
            .unwrap();
        assert_eq!(
            storage.social_ids(1, SocialKind::Like).unwrap(),
            HashSet::from([8])
        );
        assert!(storage.social_ids(2, SocialKind::Like).unwrap().is_empty());
        drop(storage);
        std::fs::remove_dir_all(paths.root).unwrap();
    }

    #[test]
    fn list_offline_tracks_filters_deleted_files_and_preserves_existing() {
        let paths = test_paths("list-offline");
        std::fs::create_dir_all(&paths.downloads_dir).unwrap();
        let storage = Storage::open_at(paths.clone()).unwrap();

        let kept_file = paths.downloads_dir.join("kept.mp3");
        let missing_file = paths.downloads_dir.join("missing.mp3");
        std::fs::write(&kept_file, b"audio-bytes").unwrap();

        let t1 = Track {
            id: 101,
            title: "Kept".into(),
            ..Default::default()
        };
        let t2 = Track {
            id: 102,
            title: "Missing".into(),
            ..Default::default()
        };
        storage.register_offline_track(&t1, &kept_file, 11).unwrap();
        storage
            .register_offline_track(&t2, &missing_file, 99)
            .unwrap();

        let listed = storage.list_offline_tracks();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].track.id, 101);
        assert_eq!(listed[0].file_size_bytes, 11);

        drop(storage);
        std::fs::remove_dir_all(paths.root).unwrap();
    }

    #[test]
    fn corrupt_local_playlists_json_is_preserved_in_backup_and_returns_error() {
        let paths = test_paths("corrupt-playlists");
        std::fs::create_dir_all(&paths.root).unwrap();
        let storage = Storage::open_at(paths.clone()).unwrap();
        // Absent key -> Ok(empty)
        assert!(storage.load_local_playlists_checked().unwrap().is_empty());

        // Inject incompatible/corrupt JSON bytes
        let corrupt_raw = br#"{"broken_schema": [1, 2, 3]}"#;
        storage.set_kv_bytes("local_playlists_v1", corrupt_raw).unwrap();

        let err = storage
            .load_local_playlists_checked()
            .expect_err("corrupt JSON must return StorageError::CorruptJson instead of empty list");
        match err {
            StorageError::CorruptJson {
                key,
                backup_key: Some(bak),
                ..
            } => {
                assert_eq!(key, "local_playlists_v1");
                assert_eq!(
                    storage.get_kv_bytes(&bak).as_deref(),
                    Some(corrupt_raw.as_slice()),
                    "original corrupt bytes must be preserved in backup key"
                );
            }
            other => panic!("unexpected error variant: {other:?}"),
        }

        drop(storage);
        std::fs::remove_dir_all(paths.root).unwrap();
    }

    #[test]
    fn clear_media_cache_report_tracks_deleted_and_locked_files() {
        let paths = test_paths("partial-cache-clear");
        std::fs::create_dir_all(&paths.artwork_cache).unwrap();
        let storage = Storage::open_at(paths.clone()).unwrap();

        let free_file = paths.artwork_cache.join("free.jpg");
        let locked_file = paths.artwork_cache.join("locked.jpg");
        std::fs::write(&free_file, vec![7u8; 512]).unwrap();
        std::fs::write(&locked_file, vec![9u8; 1024]).unwrap();

        #[cfg(windows)]
        let _lock = {
            use std::os::windows::fs::OpenOptionsExt;
            std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .share_mode(0)
                .open(&locked_file)
                .unwrap()
        };

        let rep = storage.clear_media_cache_report();
        #[cfg(windows)]
        {
            assert_eq!(rep.deleted_files, 1);
            assert_eq!(rep.freed_bytes, 512);
            assert_eq!(rep.skipped_files, 1);
            assert!(!rep.is_complete(), "partial cleanup must NOT claim complete success");
            drop(_lock);
        }
        #[cfg(not(windows))]
        {
            assert_eq!(rep.deleted_files, 2);
            assert_eq!(rep.freed_bytes, 1536);
            assert_eq!(rep.skipped_files, 0);
            assert!(rep.is_complete());
        }

        drop(storage);
        std::fs::remove_dir_all(paths.root).unwrap();
    }

    #[test]
    fn track_comments_cache_roundtrip_ttl_invalidation_and_cap() {
        let paths = test_paths("comments-cache");
        let storage = Storage::open_at(paths.clone()).unwrap();

        assert!(storage.get_comments_cache(10, 86_400).is_none());
        storage.set_comments_cache(10, r#"[{"id":1}]"#).unwrap();
        assert_eq!(
            storage.get_comments_cache(10, 86_400).as_deref(),
            Some(r#"[{"id":1}]"#)
        );

        // Upsert replaces payload
        storage.set_comments_cache(10, r#"[{"id":2}]"#).unwrap();
        assert_eq!(
            storage.get_comments_cache(10, 86_400).as_deref(),
            Some(r#"[{"id":2}]"#)
        );

        // Expired TTL returns None
        {
            let conn = storage.conn.lock();
            conn.execute(
                "UPDATE track_comments_cache SET cached_at = ?1 WHERE track_id = 10",
                params![chrono::Utc::now().timestamp() - 90_000],
            )
            .unwrap();
        }
        assert!(storage.get_comments_cache(10, 86_400).is_none());

        // Refresh & invalidate
        storage.set_comments_cache(10, r#"[{"id":3}]"#).unwrap();
        assert!(storage.get_comments_cache(10, 86_400).is_some());
        storage.invalidate_comments_cache(10).unwrap();
        assert!(storage.get_comments_cache(10, 86_400).is_none());

        drop(storage);
        std::fs::remove_dir_all(paths.root).unwrap();
    }

    #[test]
    fn lyrics_offset_ms_get_set_and_reset() {
        let paths = test_paths("lyrics-offset");
        let storage = Storage::open_at(paths.clone()).unwrap();

        assert_eq!(storage.get_lyrics_offset_ms(12345), 0);
        storage.set_lyrics_offset_ms(12345, -750).unwrap();
        assert_eq!(storage.get_lyrics_offset_ms(12345), -750);
        storage.set_lyrics_offset_ms(12345, 1200).unwrap();
        assert_eq!(storage.get_lyrics_offset_ms(12345), 1200);
        storage.set_lyrics_offset_ms(12345, 0).unwrap();
        assert_eq!(storage.get_lyrics_offset_ms(12345), 0);
        assert!(storage.get_kv_bytes("lyrics_offset_ms:12345").is_none());

        drop(storage);
        std::fs::remove_dir_all(paths.root).unwrap();
    }

    #[test]
    fn session_cookies_and_app_version_persist_via_dpapi() {
        let paths = test_paths("session-cookies");
        let storage = Storage::open_at(paths.clone()).unwrap();

        assert!(storage.load_session_cookies().is_empty());
        let mut cookies = std::collections::HashMap::new();
        cookies.insert("datadome".to_string(), "dd_token_fixture_123".to_string());
        cookies.insert("sc_anonymous_id".to_string(), "999-888-777".to_string());
        storage.save_session_cookies(&cookies).unwrap();

        let raw = storage.get_kv_bytes("sc_session_cookies_dpapi").unwrap();
        assert!(raw.starts_with(SECRET_JSON_PREFIX));
        assert!(!raw.windows(16).any(|w| w == b"dd_token_fixture"));

        let loaded = storage.load_session_cookies();
        assert_eq!(
            loaded.get("datadome").map(String::as_str),
            Some("dd_token_fixture_123")
        );
        assert_eq!(
            loaded.get("sc_anonymous_id").map(String::as_str),
            Some("999-888-777")
        );

        storage.save_app_version("1748952100").unwrap();
        assert_eq!(storage.load_app_version().as_deref(), Some("1748952100"));
        storage.save_app_version("invalid").unwrap();
        assert_eq!(storage.load_app_version().as_deref(), Some("1748952100"));

        drop(storage);
        std::fs::remove_dir_all(paths.root).unwrap();
    }

    #[test]
    fn blocklist_persists_hidden_channels_and_respects_short_tag_boundaries() {
        let stamp = chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0);
        let root = std::env::temp_dir().join(format!("nimbus-blocklist-test-{stamp}"));
        std::fs::create_dir_all(&root).unwrap();
        let paths = AppPaths {
            root: root.clone(),
            is_portable: true,
            db_path: root.join("db.sqlite"),
            artwork_cache: root.join("art"),
            waveform_cache: root.join("wave"),
            downloads_dir: root.join("dl"),
            audio_cache: root.join("audio"),
            themes_dir: root.join("themes"),
        };
        let storage = Storage::open_at(paths.clone()).unwrap();
        storage.hide_channel(42, "Spam Channel").unwrap();
        storage.set_blocked_tag("8D", true).unwrap();
        storage.set_blocked_tag("sped up", true).unwrap();

        let bl = storage.load_blocklist();
        assert_eq!(bl.hidden_channels.len(), 1);
        assert_eq!(bl.blocked_tags, vec!["8d".to_string(), "sped up".to_string()]);

        let mut tr = Track {
            id: 1,
            title: "Track (18d edition)".into(),
            ..Default::default()
        };
        tr.user.id = 99;
        assert!(!bl.is_track_blocked(&tr), "short tag '8d' must not match '18d'");

        tr.title = "Track [8D Audio]".into();
        assert!(bl.is_track_blocked(&tr));

        tr.title = "Normal Song".into();
        tr.tag_list = Some("trap sped up tiktok".into());
        assert!(bl.is_track_blocked(&tr));

        tr.tag_list = None;
        tr.user.id = 42;
        assert!(bl.is_track_blocked(&tr));

        storage.unhide_channel(42).unwrap();
        storage.set_blocked_tag("8d", false).unwrap();
        let bl2 = storage.load_blocklist();
        assert!(bl2.hidden_channels.is_empty());
        assert_eq!(bl2.blocked_tags, vec!["sped up".to_string()]);
        assert!(!bl2.whole_word_only);
        assert!(bl2.allowed_tracks.is_empty());

        // Whole-word mode prevents substring matches on longer custom tags (>= 4 chars).
        storage.set_blocked_tag("love", true).unwrap();
        let mut tr_word = Track {
            id: 2,
            title: "Beloved Song".into(),
            ..Default::default()
        };
        tr_word.user.id = 100;
        assert!(
            storage.load_blocklist().is_track_blocked(&tr_word),
            "substring mode should block 'Beloved' by 'love'"
        );

        storage.set_blocklist_whole_word(true).unwrap();
        let bl3 = storage.load_blocklist();
        assert!(bl3.whole_word_only);
        assert!(
            !bl3.is_track_blocked(&tr_word),
            "whole-word mode must not block 'Beloved' by 'love'"
        );

        let mut tr_exact = Track {
            id: 3,
            title: "My Love (demo)".into(),
            ..Default::default()
        };
        tr_exact.user.id = 101;
        assert!(bl3.is_track_blocked(&tr_exact));

        // Multi-word phrase respects boundaries in whole-word mode too.
        let mut tr_phrase_partial = Track {
            id: 4,
            title: "Rasped Up Beats".into(),
            ..Default::default()
        };
        tr_phrase_partial.user.id = 102;
        assert!(!bl3.is_track_blocked(&tr_phrase_partial));
        let mut tr_phrase_exact = Track {
            id: 5,
            title: "Night (Sped Up)".into(),
            ..Default::default()
        };
        tr_phrase_exact.user.id = 103;
        assert!(bl3.is_track_blocked(&tr_phrase_exact));

        // Per-track whitelist overrides both blocked tags and hidden channels.
        storage.hide_channel(101, "Spammer").unwrap();
        storage.allow_track_in_filter(3, "Artist - My Love (demo)").unwrap();
        let bl4 = storage.load_blocklist();
        assert_eq!(bl4.allowed_tracks.len(), 1);
        assert_eq!(bl4.allowed_tracks[0].track_id, 3);
        assert!(!bl4.is_track_blocked(&tr_exact));

        storage.remove_allowed_track(3).unwrap();
        let bl5 = storage.load_blocklist();
        assert!(bl5.allowed_tracks.is_empty());
        assert!(bl5.is_track_blocked(&tr_exact));

        // Legacy JSON payload without new fields deserializes cleanly.
        let legacy: ContentBlocklist =
            serde_json::from_str(r#"{"hidden_channels":[],"blocked_tags":["remix"]}"#).unwrap();
        assert!(!legacy.whole_word_only);
        assert!(legacy.allowed_tracks.is_empty());

        drop(storage);
        let _ = std::fs::remove_dir_all(paths.root);
    }

    #[test]
    fn play_history_sync_outbox_tracks_and_marks_uploaded_rows() {
        let paths = test_paths("play-outbox");
        let storage = Storage::open_at(paths.clone()).unwrap();

        let mut tr = Track {
            id: 777,
            title: "Sync Me".into(),
            ..Default::default()
        };
        tr.user.username = "Artist".into();
        storage.record_play(&tr, 45_000).unwrap();

        let pending = storage.list_unsynced_play_records(50);
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].1.track_id, 777);
        assert_eq!(pending[0].1.listened_ms, 45_000);
        assert_eq!(pending[0].1.source, crate::stats::PlaySource::Nimbus);

        let ids: Vec<i64> = pending.iter().map(|(id, _)| *id).collect();
        assert_eq!(storage.mark_play_records_synced(&ids).unwrap(), 1);
        assert!(storage.list_unsynced_play_records(50).is_empty());
        // History stays available locally for offline stats/UI even after syncing.
        assert_eq!(storage.list_play_history().len(), 1);

        drop(storage);
        let _ = std::fs::remove_dir_all(paths.root);
    }

    #[test]
    fn track_growth_snapshots_keep_baseline_fill_zeros_and_roll_forward() {
        let paths = test_paths("growth-snapshots");
        let storage = Storage::open_at(paths.clone()).unwrap();
        let t0 = 1_800_000_000i64;

        // Initial insert (track 1 has missing followers = 0).
        storage
            .record_track_growth_snapshots_batch(
                &[TrackGrowthSnapshot {
                    track_id: 1,
                    user_id: 10,
                    plays: 1_000,
                    followers: 0,
                    likes: 50,
                    captured_at: t0,
                }],
                t0,
            )
            .unwrap();

        // 2 days later: fill missing followers = 800, do NOT overwrite plays/likes or captured_at!
        storage
            .record_track_growth_snapshots_batch(
                &[TrackGrowthSnapshot {
                    track_id: 1,
                    user_id: 10,
                    plays: 2_500,
                    followers: 800,
                    likes: 120,
                    captured_at: t0 + 2 * 86_400,
                }],
                t0 + 2 * 86_400,
            )
            .unwrap();

        let mid = storage.get_track_growth_snapshots_batch(&[1]);
        let s_mid = mid.get(&1).expect("snapshot stored");
        assert_eq!(s_mid.plays, 1_000, "baseline plays must be preserved < 14d");
        assert_eq!(s_mid.likes, 50, "baseline likes must be preserved < 14d");
        assert_eq!(s_mid.followers, 800, "missing 0 followers should backfill");
        assert_eq!(s_mid.captured_at, t0, "captured_at must stay anchored < 14d");

        // 15 days later: roll baseline forward to latest numbers.
        let t_roll = t0 + 15 * 86_400;
        storage
            .record_track_growth_snapshots_batch(
                &[TrackGrowthSnapshot {
                    track_id: 1,
                    user_id: 10,
                    plays: 9_000,
                    followers: 1_300,
                    likes: 520,
                    captured_at: t_roll,
                }],
                t_roll,
            )
            .unwrap();

        let rolled = storage.get_track_growth_snapshots_batch(&[1]);
        let s_roll = rolled.get(&1).expect("snapshot rolled");
        assert_eq!(s_roll.plays, 9_000);
        assert_eq!(s_roll.followers, 1_300);
        assert_eq!(s_roll.likes, 520);
        assert_eq!(s_roll.captured_at, t_roll);

        drop(storage);
        let _ = std::fs::remove_dir_all(paths.root);
    }
}
