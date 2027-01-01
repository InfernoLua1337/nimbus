use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Профиль пользователя SoundCloud.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UserProfile {
    #[serde(default)]
    pub id: u64,
    #[serde(default)]
    pub username: String,
    #[serde(default)]
    pub full_name: Option<String>,
    #[serde(default)]
    pub permalink_url: Option<String>,
    #[serde(default)]
    pub avatar_url: Option<String>,
    #[serde(default)]
    pub followers_count: u64,
    #[serde(default)]
    pub followings_count: u64,
    #[serde(default)]
    pub track_count: u64,
    #[serde(default)]
    pub likes_count: u64,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub city: Option<String>,
    #[serde(default)]
    pub country_code: Option<String>,
    #[serde(default)]
    pub verified: bool,
}

impl UserProfile {
    pub fn avatar_hq(&self) -> Option<String> {
        self.avatar_url
            .as_deref()
            .map(|u| u.replace("-large.", "-t500x500."))
    }

    pub fn display_name(&self) -> &str {
        if !self.username.is_empty() {
            &self.username
        } else {
            self.full_name.as_deref().unwrap_or("SoundCloud User")
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TranscodingFormat {
    #[serde(default)]
    pub protocol: String,
    #[serde(default)]
    pub mime_type: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Transcoding {
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub preset: String,
    #[serde(default)]
    pub duration: u64,
    #[serde(default)]
    pub snipped: bool,
    #[serde(default)]
    pub format: TranscodingFormat,
    #[serde(default)]
    pub quality: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MediaInfo {
    #[serde(default)]
    pub transcodings: Vec<Transcoding>,
}

/// Метаданные издателя/трека SoundCloud (`publisher_metadata`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PublisherMetadata {
    #[serde(default)]
    pub artist: Option<String>,
    #[serde(default)]
    pub writer_composer: Option<String>,
    #[serde(default)]
    pub album_title: Option<String>,
    #[serde(default)]
    pub release_title: Option<String>,
    #[serde(default)]
    pub contains_music: Option<bool>,
}

/// Трек SoundCloud.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Track {
    #[serde(default)]
    pub id: u64,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub user: UserProfile,
    #[serde(default)]
    pub artwork_url: Option<String>,
    #[serde(default)]
    pub waveform_url: Option<String>,
    #[serde(default)]
    pub duration: u64,
    #[serde(default)]
    pub full_duration: Option<u64>,
    #[serde(default)]
    pub playback_count: Option<u64>,
    #[serde(default)]
    pub likes_count: Option<u64>,
    #[serde(default)]
    pub reposts_count: Option<u64>,
    #[serde(default)]
    pub comment_count: Option<u64>,
    #[serde(default)]
    pub genre: Option<String>,
    #[serde(default)]
    pub tag_list: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub permalink: Option<String>,
    #[serde(default)]
    pub permalink_url: Option<String>,
    #[serde(default)]
    pub publisher_metadata: Option<PublisherMetadata>,
    #[serde(default)]
    pub created_at: Option<String>,
    #[serde(default)]
    pub policy: Option<String>,
    #[serde(default)]
    pub monetization_model: Option<String>,
    #[serde(default)]
    pub track_authorization: Option<String>,
    #[serde(default)]
    pub media: Option<MediaInfo>,
    /// Optional local filesystem path when this track comes from a user's PC music folder.
    #[serde(default)]
    pub local_path: Option<String>,
}

impl Track {
    pub fn is_local(&self) -> bool {
        self.local_path.as_deref().is_some_and(|p| !p.is_empty())
    }

    fn raw_artwork_url(&self) -> Option<&str> {
        self.artwork_url
            .as_deref()
            .filter(|s| !s.is_empty() && !s.contains("default_avatar"))
            .or_else(|| {
                self.user
                    .avatar_url
                    .as_deref()
                    .filter(|s| !s.is_empty() && !s.contains("default_avatar"))
            })
    }

    pub fn best_artwork_url(&self) -> Option<String> {
        let base = self.raw_artwork_url()?;
        Some(base.replace("-large.", "-t500x500."))
    }

    pub fn small_artwork_url(&self) -> Option<String> {
        let base = self.raw_artwork_url()?;
        Some(base.replace("-large.", "-t300x300."))
    }

    pub fn duration_ms(&self) -> u64 {
        self.duration
    }

    pub fn is_snip(&self) -> bool {
        self.policy.as_deref() == Some("SNIP")
            || self
                .media
                .as_ref()
                .map(|m| !m.transcodings.is_empty() && m.transcodings.iter().all(|t| t.snipped))
                .unwrap_or(false)
    }

    pub fn is_geo_blocked(&self) -> bool {
        self.policy.as_deref() == Some("BLOCK")
    }

    /// Возвращает упорядоченный по качеству список рабочих аудиопотоков (без DRM и битых ABR `mpegurl`):
    /// В обычном режиме: 1) HQ / AAC 256k, 2) AAC 160k, 3) Progressive MP3 128k, 4) HLS MP3 128k, 5) прочие AAC/Opus.
    /// В режиме экономии трафика (`data_saver`): 1) Opus 64k, 2) Ogg/низкобитрейтный AAC, 3) MP3 128k, 4) AAC 160k+.
    pub fn ordered_transcodings_for_mode(&self, data_saver: bool) -> Vec<&Transcoding> {
        let Some(ref m) = self.media else {
            return Vec::new();
        };
        let mut pool: Vec<&Transcoding> = m
            .transcodings
            .iter()
            .filter(|t| {
                !t.url.is_empty()
                    && !t.format.protocol.contains("encrypted")
                    && !t.preset.contains("drm")
                    && !t.format.mime_type.contains("mpegurl")
                    && t.preset != "abr_sq"
            })
            .collect();

        if pool.is_empty() {
            pool = m
                .transcodings
                .iter()
                .filter(|t| !t.url.is_empty() && !t.format.protocol.contains("encrypted"))
                .collect();
        }

        pool.sort_by_key(|t| {
            let mime = t.format.mime_type.as_str();
            let preset = t.preset.as_str();
            let quality = t.quality.as_deref().unwrap_or("");
            let is_mp3 = mime == "audio/mpeg" || preset.starts_with("mp3");
            let is_aac = mime.contains("mp4a") || mime.contains("aac") || preset.starts_with("aac");
            let is_opus = mime.contains("opus") || preset.starts_with("opus");
            let is_ogg = mime.contains("ogg");
            let is_prog = t.format.protocol == "progressive";
            let is_hls = t.format.protocol == "hls";
            let is_hq = quality.eq_ignore_ascii_case("hq") || preset.contains("256");
            let is_aac_160 = is_aac && preset.contains("160");

            let priority = if data_saver {
                if is_opus {
                    0
                } else if is_ogg {
                    1
                } else if is_aac && !is_hq && !is_aac_160 {
                    2
                } else if is_prog && is_mp3 {
                    3
                } else if is_hls && is_mp3 {
                    4
                } else if is_aac_160 {
                    5
                } else if is_hq {
                    6
                } else {
                    7
                }
            } else if is_hq && is_aac {
                0
            } else if is_hls && is_aac_160 {
                1
            } else if is_aac_160 {
                2
            } else if is_prog && is_mp3 {
                3
            } else if is_hls && is_mp3 {
                4
            } else if is_hls && is_aac {
                5
            } else if is_prog {
                6
            } else if is_hls && is_opus {
                7
            } else if is_hls {
                8
            } else {
                9
            };
            (t.snipped, priority)
        });
        pool
    }

    pub fn ordered_transcodings(&self) -> Vec<&Transcoding> {
        self.ordered_transcodings_for_mode(false)
    }

    pub fn best_transcoding(&self) -> Option<&Transcoding> {
        self.ordered_transcodings().into_iter().next()
    }
}

fn deserialize_playlist_id<'de, D>(deserializer: D) -> Result<u64, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let val = serde_json::Value::deserialize(deserializer)?;
    if let Some(n) = val.as_u64() {
        return Ok(n);
    }
    if let Some(s) = val.as_str() {
        if let Ok(n) = s.parse::<u64>() {
            return Ok(n);
        }
        if let Some(tail) = s.rsplit(':').next().and_then(|t| t.parse::<u64>().ok())
            && tail != 0
        {
            return Ok(tail);
        }
        // Stable non-zero FNV-1a hash for string URN system playlists
        let mut h: u64 = 0xcbf29ce484222325;
        for b in s.as_bytes() {
            h ^= *b as u64;
            h = h.wrapping_mul(0x100000001b3);
        }
        return Ok(h.max(1));
    }
    Ok(0)
}

/// Плейлист или альбом SoundCloud.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Playlist {
    #[serde(default, deserialize_with = "deserialize_playlist_id")]
    pub id: u64,
    #[serde(default)]
    pub urn: Option<String>,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub user: UserProfile,
    #[serde(default)]
    pub artwork_url: Option<String>,
    #[serde(default)]
    pub calculated_artwork_url: Option<String>,
    #[serde(default)]
    pub track_count: u64,
    #[serde(default)]
    pub duration: u64,
    #[serde(default)]
    pub is_album: bool,
    #[serde(default)]
    pub set_type: Option<String>,
    #[serde(default)]
    pub permalink_url: Option<String>,
    #[serde(default)]
    pub tracks: Vec<Track>,
}

impl Playlist {
    /// True when SoundCloud marks this collection as an album, EP, single, or compilation.
    #[inline]
    pub fn is_album_or_release(&self) -> bool {
        self.is_album
            || matches!(
                self.set_type
                    .as_deref()
                    .map(|s| s.trim().to_ascii_lowercase())
                    .as_deref(),
                Some("album" | "ep" | "single" | "compilation")
            )
    }

    pub fn release_kind_ru(&self) -> &'static str {
        match self
            .set_type
            .as_deref()
            .map(|s| s.trim().to_ascii_lowercase())
            .as_deref()
        {
            Some("ep") => "EP",
            Some("single") => "Сингл",
            Some("compilation") => "Сборник",
            Some("album") => "Альбом",
            _ if self.is_album => "Альбом",
            _ => "Плейлист",
        }
    }

    pub fn release_kind_en(&self) -> &'static str {
        match self
            .set_type
            .as_deref()
            .map(|s| s.trim().to_ascii_lowercase())
            .as_deref()
        {
            Some("ep") => "EP",
            Some("single") => "Single",
            Some("compilation") => "Compilation",
            Some("album") => "Album",
            _ if self.is_album => "Album",
            _ => "Playlist",
        }
    }
    fn raw_artwork_url(&self) -> Option<&str> {
        self.artwork_url
            .as_deref()
            .filter(|s| !s.is_empty())
            .or_else(|| {
                self.calculated_artwork_url
                    .as_deref()
                    .filter(|s| !s.is_empty())
            })
            .or_else(|| {
                self.tracks.iter().find_map(|track| {
                    track.artwork_url.as_deref().filter(|url| !url.is_empty())
                })
            })
            .or_else(|| {
                self.user
                    .avatar_url
                    .as_deref()
                    .filter(|s| !s.is_empty() && !s.contains("default_avatar"))
            })
    }

    pub fn best_artwork_url(&self) -> Option<String> {
        let base = self.raw_artwork_url()?;
        Some(base.replace("-large.", "-t500x500."))
    }

    pub fn small_artwork_url(&self) -> Option<String> {
        let base = self.raw_artwork_url()?;
        Some(base.replace("-large.", "-t300x300."))
    }
}

/// Подборка/секция на главной странице SoundCloud.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct HomeShelf {
    pub title: String,
    pub subtitle: Option<String>,
    pub playlists: Vec<Playlist>,
    pub tracks: Vec<Track>,
}

/// Запись ленты подписок (Stream).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FeedItem {
    pub track: Track,
    pub is_repost: bool,
    pub actor_name: String,
    pub created_at: String,
}

/// Комментарий, привязанный к конкретной секунде звуковой волны.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrackComment {
    pub id: u64,
    pub body: String,
    pub timestamp_ms: u64,
    pub user_name: String,
    pub user_avatar: Option<String>,
    pub created_at: String,
}

/// Character setting for "My Wave" (similar to Yandex Music «Характер»).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum WaveCharacter {
    Favorite,
    #[default]
    Balanced,
    Discovery,
    Freshmen,
}

impl WaveCharacter {
    pub const ALL: [Self; 4] = [
        Self::Favorite,
        Self::Balanced,
        Self::Discovery,
        Self::Freshmen,
    ];

    pub const fn label_ru(self) -> &'static str {
        match self {
            Self::Favorite => "Любимое",
            Self::Balanced => "Смешанное",
            Self::Discovery => "Незнакомое",
            Self::Freshmen => "Фрешмены",
        }
    }

    pub const fn label_en(self) -> &'static str {
        match self {
            Self::Favorite => "Favorite",
            Self::Balanced => "Mixed",
            Self::Discovery => "Discovery",
            Self::Freshmen => "Freshmen",
        }
    }
}

/// Mood setting for "My Wave" (similar to Yandex Music «Под настроение»).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum WaveMood {
    #[default]
    Any,
    Energetic,
    Aggressive,
    Happy,
    Calm,
    Sad,
}

impl WaveMood {
    pub const ALL: [Self; 6] = [
        Self::Any,
        Self::Energetic,
        Self::Aggressive,
        Self::Happy,
        Self::Calm,
        Self::Sad,
    ];

    pub const fn label_ru(self) -> &'static str {
        match self {
            Self::Any => "Любое",
            Self::Energetic => "Бодрое",
            Self::Aggressive => "Агрессивное",
            Self::Happy => "Весёлое",
            Self::Calm => "Спокойное",
            Self::Sad => "Грустное",
        }
    }

    pub const fn label_en(self) -> &'static str {
        match self {
            Self::Any => "Any",
            Self::Energetic => "Energetic",
            Self::Aggressive => "Aggressive",
            Self::Happy => "Happy",
            Self::Calm => "Calm",
            Self::Sad => "Sad",
        }
    }

    pub fn keywords(self) -> &'static [&'static str] {
        match self {
            Self::Any => &[],
            Self::Energetic => &[
                "phonk", "drum", "dnb", "dubstep", "techno", "house", "edm", "trap", "hardstyle",
                "hyperpop", "rock", "metal", "punk", "gym", "workout", "rave", "bass", "energy",
                "electronic", "dance", "club", "fast", "bpm", "jersey", "hoodtrap", "detroit",
                "new jazz", "hypertrap", "rage", "uptempo", "breakcore", "jungle", "electro",
                "энерг", "бодр", "драйв", "танц", "клуб",
            ],
            Self::Aggressive => &[
                "rage", "opium", "drill", "phonk", "hardstyle", "metal", "punk", "trap", "dnb",
                "dubstep", "heavy", "bass", "distorted", "mosh", "banger", "aggressive", "angry",
                "raw", "industrial", "gabber", "hardcore", "riddim", "tearout", "jumpstyle", "gym",
                "workout", "dark trap", "supertrap", "hypertrap", "sigilkore", "glo", "detroit",
                "hoodtrap", "evil", "808", "crash", "destroy", "рейдж", "фонк", "дрилл", "агресс",
                "хард", "метал", "драйв", "злой", "жёстк", "жестк", "бас", "слэм", "мясо", "грязь",
            ],
            Self::Happy => &[
                "happy", "pop", "disco", "funk", "groove", "summer", "vibe", "party", "upbeat",
                "dance", "indie pop", "synthpop", "tropical", "good", "feel", "sunny", "bright",
                "pluggnb", "melodic", "весел", "весё", "лето", "летн", "поп", "позитив", "вайб",
                "туса",
            ],
            Self::Calm => &[
                "ambient", "lofi", "lo-fi", "chill", "chillwave", "study", "sleep", "jazz",
                "acoustic", "piano", "instrumental", "downtempo", "soft", "dream", "calm",
                "focus", "meditation", "soul", "cloud", "ethereal", "relax", "спокойн", "чилл",
                "чиллаут", "ночь", "атмосфер", "мягк", "эмбиент", "пианино", "акустик", "лофи",
                "нежно", "тихо",
            ],
            Self::Sad => &[
                "sad", "melanchol", "emo", "doomer", "depress", "lonely", "rain", "blues",
                "ballad", "post-punk", "postpunk", "heartbreak", "slow ballad", "slow song",
                "broken", "tears", "alone", "miss you", "hurt", "pain", "cry", "грустн",
                "тоск", "депресс", "боль", "одинок", "меланхол", "постпанк", "эмо", "дождь",
                "печал", "пусто", "скуча", "расставан", "слез", "слёз", "прости", "лирик",
                "грустил", "тяжело", "уходи",
            ],
        }
    }

    pub fn anti_keywords(self) -> &'static [&'static str] {
        match self {
            Self::Aggressive | Self::Energetic => &[
                "slowed", "reverb", "lofi", "lo-fi", "ambient", "chill", "acoustic", "piano",
                "sleep", "study", "calm", "ballad", "sad", "meditation", "downtempo", "спокойн",
                "грустн", "медляк", "чилл", "колыбельн",
            ],
            Self::Calm => &[
                "rage", "hardstyle", "gabber", "hardcore", "metal", "deathcore", "dubstep",
                "riddim", "tearout", "mosh", "aggressive", "screamo", "phonk", "drill", "rave",
                "gym", "workout", "агресс", "мясо", "слэм", "жёстк", "жестк", "дрилл", "рейдж",
                "фонк",
            ],
            Self::Sad => &[
                "party", "happy", "summer", "disco", "tropical", "rave", "gym", "workout",
                "hardstyle", "jumpstyle", "rage", "drill", "phonk", "metal", "deathcore",
                "hardcore", "aggressive", "mosh", "moshpit", "freestyle", "cypher", "banger",
                "turn up", "pop out", "twerk", "detroit", "hoodtrap", "весел", "весё", "туса",
                "праздник", "дрилл", "рейдж", "фонк", "агресс", "мясо", "слэм", "фристайл",
                "сайфер", "бэнгер", "тверк", "детройт",
            ],
            Self::Happy => &[
                "depress", "doomer", "sad", "cry", "deathcore", "black metal", "funeral",
                "грустн", "депресс", "тоск", "боль",
            ],
            Self::Any => &[],
        }
    }

    /// Short natural-language search term for targeted artist catalog mood search.
    pub const fn search_hint(self, lang: WaveLanguage) -> Option<&'static str> {
        let ru = matches!(lang, WaveLanguage::Russian);
        match self {
            Self::Any => None,
            Self::Sad => Some(if ru { "грустный" } else { "sad" }),
            Self::Calm => Some(if ru { "спокойный" } else { "chill" }),
            Self::Happy => Some(if ru { "веселый" } else { "happy" }),
            Self::Energetic => Some(if ru { "энергичный" } else { "energy" }),
            Self::Aggressive => Some(if ru { "агрессивный" } else { "rage" }),
        }
    }
}

/// Language preference filter for personal "My Wave" station (pure Unicode script detection).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum WaveLanguage {
    #[default]
    All,
    Russian,
    English,
}

impl WaveLanguage {
    pub const ALL: [Self; 3] = [Self::All, Self::Russian, Self::English];

    pub fn label_ru(self) -> &'static str {
        match self {
            Self::All => "Все",
            Self::Russian => "RU",
            Self::English => "EN",
        }
    }

    pub fn label_en(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Russian => "RU",
            Self::English => "EN",
        }
    }
}

/// Combined tuning filter for personal "My Wave" station.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct WaveFilter {
    #[serde(default)]
    pub character: WaveCharacter,
    #[serde(default)]
    pub mood: WaveMood,
    #[serde(default)]
    pub language: WaveLanguage,
}

/// Поисковая выдача.
#[derive(Debug, Clone, Default)]
pub struct SearchResults {
    pub query: String,
    pub tracks: Vec<Track>,
    pub playlists: Vec<Playlist>,
    pub artists: Vec<UserProfile>,
}

/// Страница артиста.
#[derive(Debug, Clone, Default)]
pub struct ArtistPage {
    pub profile: UserProfile,
    pub top_tracks: Vec<Track>,
    pub recent_tracks: Vec<Track>,
    pub playlists: Vec<Playlist>,
}

/// Скачанный / оффлайн-трек на диске.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OfflineTrackEntry {
    pub track: Track,
    pub file_path: String,
    pub file_size_bytes: u64,
    pub saved_at: String,
}

/// Курсорная страница API v2 (`collection` + `next_href`).
#[derive(Debug, Clone, Default)]
pub struct Paged<T> {
    pub items: Vec<T>,
    pub next_href: Option<String>,
}

/// Результат резолва прямой ссылки SoundCloud (`soundcloud.com/...` или `on.soundcloud.com/...`).
#[derive(Debug, Clone)]
#[allow(clippy::large_enum_variant)]
pub enum ResolvedEntity {
    Track(Track),
    Playlist(Playlist),
    User(UserProfile),
}

/// Тип недавней публичной активности друга в SoundCloud.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FriendActivityKind {
    Like,
    Repost,
    Upload,
}

/// Запись ленты активности друга в SoundCloud (фолбэк для друзей не в Nimbus).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FriendActivityItem {
    pub kind: FriendActivityKind,
    pub track: Track,
    #[serde(default)]
    pub created_at: Option<String>,
}

/// Социальный граф пользователя: взаимные друзья, подписки и подписчики.
#[derive(Debug, Clone, Default)]
pub struct SocialOverview {
    pub mutual_friends: Vec<UserProfile>,
    pub followings: Vec<UserProfile>,
    pub followers: Vec<UserProfile>,
}

/// Кликабельная глава / таймкод из описания микса или подкаста.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TrackChapter {
    pub time_secs: f64,
    pub label: String,
}

/// Парсит таймкоды (`00:00 Intro`, `1:14:20 Artist - Track`, `[12:34] Drop`) из описания трека.
pub fn parse_track_chapters(description: &str, max_duration_secs: f64) -> Vec<TrackChapter> {
    let mut chapters = Vec::new();
    for raw_line in description.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some((secs, label)) = extract_line_timestamp(line)
            && (max_duration_secs <= 1.0 || secs <= max_duration_secs + 5.0)
        {
            let clean = label
                .trim_matches(|c: char| {
                    c.is_whitespace()
                        || c == '-'
                        || c == '—'
                        || c == '–'
                        || c == '|'
                        || c == ':'
                        || c == ']'
                        || c == ')'
                })
                .trim()
                .to_string();
            let final_lbl = if clean.is_empty() {
                format!("Chapter {}", chapters.len() + 1)
            } else {
                clean
            };
            chapters.push(TrackChapter {
                time_secs: secs,
                label: final_lbl,
            });
        }
    }
    chapters.sort_by(|a, b| {
        a.time_secs
            .partial_cmp(&b.time_secs)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    chapters.dedup_by(|a, b| (a.time_secs - b.time_secs).abs() < 1.0);
    chapters
}

fn extract_line_timestamp(line: &str) -> Option<(f64, String)> {
    let bytes = line.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i].is_ascii_digit() {
            let start = i;
            let mut parts: Vec<u64> = Vec::new();
            let mut cur = i;
            let mut valid = true;
            loop {
                let d_start = cur;
                while cur < bytes.len() && bytes[cur].is_ascii_digit() {
                    cur += 1;
                }
                if cur == d_start || cur - d_start > 2 {
                    valid = false;
                    break;
                }
                let val: u64 = line[d_start..cur].parse().ok()?;
                parts.push(val);
                if cur < bytes.len() && bytes[cur] == b':' {
                    cur += 1;
                } else {
                    break;
                }
            }
            if valid && (parts.len() == 2 || parts.len() == 3) {
                let (h, m, s) = if parts.len() == 3 {
                    (parts[0], parts[1], parts[2])
                } else {
                    (0, parts[0], parts[1])
                };
                if m < 60 && s < 60 {
                    // Check token boundary before/after
                    let left_ok = start == 0 || !bytes[start - 1].is_ascii_alphanumeric();
                    let right_ok = cur >= bytes.len() || !bytes[cur].is_ascii_alphanumeric();
                    if left_ok && right_ok {
                        let before = line[..start].trim();
                        let after = line[cur..].trim();
                        let label = if !after.is_empty() {
                            after.to_string()
                        } else {
                            before.to_string()
                        };
                        return Some(((h * 3600 + m * 60 + s) as f64, label));
                    }
                }
            }
            i = cur.max(start + 1);
        } else {
            i += 1;
        }
    }
    None
}

/// Строгий фильтр рекламы, спонсорских карточек и промо-вставок SoundCloud API v2.
pub fn is_ad_or_promoted(item: &Value) -> bool {
    if let Some(kind) = item.get("kind").and_then(|v| v.as_str()) {
        let k = kind.to_ascii_lowercase();
        if k.contains("ad")
            || k.contains("promo")
            || k.contains("upsell")
            || k.contains("sponsor")
            || k.contains("banner")
        {
            return true;
        }
    }
    if let Some(ty) = item.get("type").and_then(|v| v.as_str()) {
        let t = ty.to_ascii_lowercase();
        if t.contains("promoted")
            || t.contains("ad-")
            || t == "ad"
            || t.contains("upsell")
            || t.contains("sponsor")
        {
            return true;
        }
    }
    if item
        .get("is_promoted")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
    {
        return true;
    }
    if item.get("promoted_by").is_some() && !item.get("promoted_by").unwrap().is_null() {
        return true;
    }
    if let Some(urn) = item.get("urn").and_then(|v| v.as_str())
        && (urn.contains(":ad:") || urn.contains(":promoted:") || urn.contains(":upsell:"))
    {
        return true;
    }
    false
}

/// Ресемплинг массива пиков волны (`wis.sndcdn.com`) до нужного числа столбиков (`0.0..=1.0`).
pub fn resample_waveform(raw_samples: &[f32], target_bars: usize) -> Vec<f32> {
    if raw_samples.is_empty() || target_bars == 0 {
        return vec![0.25; target_bars];
    }
    let max_val = raw_samples.iter().copied().fold(1.0_f32, |a, b| a.max(b));
    let mut out = Vec::with_capacity(target_bars);
    let step = raw_samples.len() as f32 / target_bars as f32;
    for i in 0..target_bars {
        let start = (i as f32 * step).floor() as usize;
        let end = (((i + 1) as f32 * step).ceil() as usize)
            .max(start + 1)
            .min(raw_samples.len());
        let mut peak = 0.0_f32;
        for &s in &raw_samples[start..end] {
            if s > peak {
                peak = s;
            }
        }
        out.push((peak / max_val).clamp(0.06, 1.0));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn ad_filter_blocks_promoted_and_allows_real_tracks() {
        let promoted = json!({
            "type": "track-promoted",
            "is_promoted": true,
            "track": { "id": 1, "title": "Buy Go+" }
        });
        let upsell = json!({
            "kind": "upsell-card",
            "urn": "soundcloud:upsell:123"
        });
        let real_track = json!({
            "type": "track",
            "kind": "track",
            "id": 999,
            "title": "DVRST - Close Eyes"
        });
        assert!(is_ad_or_promoted(&promoted));
        assert!(is_ad_or_promoted(&upsell));
        assert!(!is_ad_or_promoted(&real_track));
    }

    #[test]
    fn waveform_resampling_normalizes_peaks() {
        let bars = resample_waveform(&[0.0, 50.0, 100.0, 25.0], 2);
        assert_eq!(bars.len(), 2);
        assert!((bars[0] - 0.5).abs() < 0.01);
        assert!((bars[1] - 1.0).abs() < 0.01);
    }
}
