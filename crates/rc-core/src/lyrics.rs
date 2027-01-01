use crate::models::Track;
use crate::storage::Storage;
use rc_net::NetClient;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::Arc;

pub const LYRICS_PARSER_VERSION: u32 = 14;
pub const NEGATIVE_CACHE_TTL_SECS: i64 = 15 * 60;
/// Anticipation lead-in (seconds) so critically-damped line scrolls (~380 ms settle)
/// land squarely on the beat when the vocal arrives.
pub const LYRIC_LEAD_IN_SECS: f64 = 0.17;
const LYRICS_SCHEMA_VERSION: u32 = LYRICS_PARSER_VERSION;

/// Decides whether a cached `TrackLyrics` entry may be reused.
/// - Positive hits stay cached until `LYRICS_PARSER_VERSION` bumps or force-refresh/override.
/// - Negative ("not found") hits expire after `NEGATIVE_CACHE_TTL_SECS` (15 minutes).
pub fn should_use_cached_lyrics(
    cached: &TrackLyrics,
    cached_at_unix: i64,
    now_unix: i64,
    force_refresh: bool,
    has_custom_query: bool,
) -> bool {
    if force_refresh || has_custom_query {
        return false;
    }
    if cached.schema_version < LYRICS_PARSER_VERSION {
        return false;
    }
    if cached.found {
        return true;
    }
    let age = now_unix.saturating_sub(cached_at_unix);
    (0..NEGATIVE_CACHE_TTL_SECS).contains(&age)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum TrackVariant {
    #[default]
    Original,
    SpeedUp,
    Slowed,
    Nightcore,
    Reverb,
    Remix,
    BassBoosted,
}

impl TrackVariant {
    pub fn label_ru(self) -> &'static str {
        match self {
            Self::Original => "Оригинал",
            Self::SpeedUp => "Speed Up (ускоренная)",
            Self::Slowed => "Slowed (замедленная)",
            Self::Nightcore => "Nightcore",
            Self::Reverb => "Reverb / Эхо",
            Self::Remix => "Ремикс / Edit",
            Self::BassBoosted => "Bass Boosted",
        }
    }

    pub fn label_en(self) -> &'static str {
        match self {
            Self::Original => "Original",
            Self::SpeedUp => "Speed Up",
            Self::Slowed => "Slowed",
            Self::Nightcore => "Nightcore",
            Self::Reverb => "Reverb",
            Self::Remix => "Remix / Edit",
            Self::BassBoosted => "Bass Boosted",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct TrackIdentification {
    pub original_artist: String,
    pub original_title: String,
    pub album: Option<String>,
    pub release_year: Option<String>,
    pub original_duration_secs: Option<f64>,
    pub variant: TrackVariant,
    /// Estimated playback speed ratio vs original (`> 1.0` for Speed Up, `< 1.0` for Slowed).
    pub speed_ratio: f64,
    pub source: String,
    pub artwork_url: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LyricSectionKind {
    Intro,
    Verse,
    PreChorus,
    Chorus,
    Bridge,
    Outro,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LyricSectionHeader {
    pub label: String,
    pub kind: LyricSectionKind,
}

/// Распознаёт заголовок секции песни (`[Интро]`, `[Куплет 1]`, `[Припев]`, `[Verse]`, `[Chorus]`, `[Бридж]`, `[Аутро]`, и т.д.).
pub fn parse_section_header(raw: &str) -> Option<LyricSectionHeader> {
    let trimmed = raw.trim().trim_end_matches(':').trim();
    let inner = if let Some(s) = trimmed.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
        s.trim()
    } else if trimmed.starts_with('(') && trimmed.ends_with(')') {
        let candidate = trimmed[1..trimmed.len() - 1].trim();
        let low = candidate.to_lowercase();
        let is_known = [
            "интро", "куплет", "припев", "предприпев", "пре-припев", "постприпев", "бридж",
            "аутро", "скит", "intro", "verse", "chorus", "pre-chorus", "post-chorus", "bridge",
            "outro", "hook", "refrain", "drop", "skit",
        ]
        .iter()
        .any(|kw| low == *kw || low.starts_with(&format!("{kw} ")) || low.starts_with(&format!("{kw}:")));
        if !is_known {
            return None;
        }
        candidate
    } else {
        return None;
    };
    if inner.is_empty() || inner.chars().count() > 64 {
        return None;
    }
    let low = inner.to_lowercase();
    // Skip pure LRC metadata tags like [ar:Artist], [ti:Title], [offset:500], [length:03:20]
    if let Some((prefix, _)) = low.split_once(':')
        && matches!(
            prefix.trim(),
            "ar" | "ti" | "al" | "au" | "by" | "re" | "ve" | "length" | "offset"
        )
    {
        return None;
    }
    let kind = if low.starts_with("припев")
        || low.starts_with("chorus")
        || low.starts_with("hook")
        || low.starts_with("refrain")
        || low.starts_with("хук")
    {
        LyricSectionKind::Chorus
    } else if low.starts_with("предприпев")
        || low.starts_with("пре-припев")
        || low.starts_with("преприпев")
        || low.starts_with("pre-chorus")
        || low.starts_with("pre chorus")
        || low.starts_with("постприпев")
        || low.starts_with("пост-припев")
        || low.starts_with("post-chorus")
    {
        LyricSectionKind::PreChorus
    } else if low.starts_with("куплет") || low.starts_with("verse") || low.starts_with("part") {
        LyricSectionKind::Verse
    } else if low.starts_with("интро")
        || low.starts_with("вступление")
        || low.starts_with("intro")
    {
        LyricSectionKind::Intro
    } else if low.starts_with("бридж")
        || low.starts_with("мост")
        || low.starts_with("bridge")
        || low.starts_with("drop")
        || low.starts_with("дроп")
        || low.starts_with("интерлюдия")
        || low.starts_with("interlude")
    {
        LyricSectionKind::Bridge
    } else if low.starts_with("аутро")
        || low.starts_with("концовка")
        || low.starts_with("финал")
        || low.starts_with("кода")
        || low.starts_with("outro")
    {
        LyricSectionKind::Outro
    } else {
        LyricSectionKind::Other
    };
    Some(LyricSectionHeader {
        label: inner.to_string(),
        kind,
    })
}

/// Нормализует plain-текст: склеивает разорванные многострочные скобки `[Заголовок\nпродолжение]` в одну строку.
pub fn normalize_plain_lyrics_lines(plain: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut open_bracket: Option<String> = None;
    for raw in plain.lines() {
        let trimmed = raw.trim();
        if let Some(ref mut acc) = open_bracket {
            if !trimmed.is_empty() {
                if !acc.ends_with('[') {
                    acc.push(' ');
                }
                acc.push_str(trimmed);
            }
            if (trimmed.contains(']') || acc.chars().count() > 140)
                && let Some(done) = open_bracket.take()
            {
                out.push(done);
            }
            continue;
        }
        if trimmed.starts_with('[') && !trimmed.contains(']') && trimmed.chars().count() < 90 {
            open_bracket = Some(trimmed.to_string());
        } else {
            out.push(trimmed.to_string());
        }
    }
    if let Some(leftover) = open_bracket {
        out.push(leftover);
    }
    out
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct LyricWord {
    pub start_secs: f64,
    pub end_secs: f64,
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct LyricLine {
    pub time_secs: f64,
    #[serde(default)]
    pub end_secs: Option<f64>,
    pub text: String,
    #[serde(default)]
    pub words: Vec<LyricWord>,
    #[serde(default)]
    pub section: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum LyricCursor {
    /// Before the first vocal line enters (instrumental intro).
    BeforeFirstLine {
        next_idx: usize,
        secs_until_next: f64,
        intro_progress: f32,
    },
    /// Actively singing line `idx` with continuous per-word fill (`0.0..=1.0`).
    ActiveLine {
        idx: usize,
        line_progress: f32,
        word_fills: Vec<f32>,
    },
    /// Instrumental solo / drop / outro between vocal lines (`♪ · · ·`).
    InstrumentalBreak {
        prev_idx: usize,
        next_idx: Option<usize>,
        gap_progress: f32,
        secs_until_next: Option<f64>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LyricCandidate {
    pub title: String,
    pub artist: String,
    pub source: String,
    pub duration_secs: Option<f64>,
    pub match_badge: String,
    pub synced: Vec<LyricLine>,
    pub plain: Option<String>,
    #[serde(default = "default_one_f64")]
    pub time_scale: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrackLyrics {
    #[serde(default)]
    pub schema_version: u32,
    pub track_id: u64,
    pub synced: Vec<LyricLine>,
    pub plain: Option<String>,
    pub source: String,
    pub matched_title: Option<String>,
    pub matched_artist: Option<String>,
    pub instrumental: bool,
    pub found: bool,
    #[serde(default)]
    pub identified: Option<TrackIdentification>,
    /// Factor applied to LRC timestamps when matching speed-up / slowed uploads (`1.0` = original).
    #[serde(default = "default_one_f64")]
    pub time_scale: f64,
    /// User-adjustable sync offset in seconds (`+` = shift lyrics earlier, `-` = shift lyrics later).
    #[serde(default)]
    pub offset_secs: f64,
    /// Alternative lyric versions (5–8 candidates) user can switch between in 1 click.
    #[serde(default)]
    pub alternatives: Vec<LyricCandidate>,
    #[serde(default)]
    pub alignment_revision: u8,
}

fn default_one_f64() -> f64 {
    1.0
}

impl TrackLyrics {
    pub fn not_found(track_id: u64, identified: Option<TrackIdentification>) -> Self {
        Self {
            schema_version: LYRICS_SCHEMA_VERSION,
            track_id,
            synced: Vec::new(),
            plain: None,
            source: "Multi-Source".to_string(),
            matched_title: identified.as_ref().map(|i| i.original_title.clone()),
            matched_artist: identified.as_ref().map(|i| i.original_artist.clone()),
            instrumental: false,
            found: false,
            identified,
            time_scale: 1.0,
            offset_secs: 0.0,
            alternatives: Vec::new(),
            alignment_revision: 0,
        }
    }

    /// Switches active lyrics to alternative candidate `alt_idx` (saving the old active version back into alternatives).
    pub fn apply_alternative(&mut self, alt_idx: usize) -> bool {
        if alt_idx >= self.alternatives.len() {
            return false;
        }
        let chosen = self.alternatives.remove(alt_idx);
        if self.found {
            let prev = LyricCandidate {
                title: self.matched_title.clone().unwrap_or_default(),
                artist: self.matched_artist.clone().unwrap_or_default(),
                source: self.source.clone(),
                duration_secs: None,
                match_badge: if !self.synced.is_empty() {
                    "синхр".to_string()
                } else {
                    "без таймкодов".to_string()
                },
                synced: std::mem::take(&mut self.synced),
                plain: self.plain.take(),
                time_scale: self.time_scale,
            };
            self.alternatives.insert(0, prev);
        }
        self.synced = chosen.synced;
        self.plain = chosen.plain;
        self.source = chosen.source;
        self.matched_title = Some(chosen.title);
        self.matched_artist = Some(chosen.artist);
        self.time_scale = chosen.time_scale;
        self.offset_secs = 0.0;
        self.found = !self.synced.is_empty() || self.plain.is_some();
        self.alignment_revision = 0;
        true
    }

    #[inline]
    pub fn effective_pos(&self, position_secs: f64) -> f64 {
        (position_secs + self.offset_secs).max(0.0)
    }

    /// Computes natural end timestamp of vocal line `idx` so lyrics NEVER keep marching during
    /// long instrumental drops, guitar solos, or beat outros.
    pub fn line_effective_end(&self, idx: usize, track_duration_secs: f64) -> f64 {
        let line = &self.synced[idx];
        let start = line.time_secs;
        let next_start = self
            .synced
            .get(idx + 1)
            .map(|l| l.time_secs)
            .unwrap_or_else(|| track_duration_secs.max(start + 4.0));

        if let Some(last_w) = line.words.last()
            && last_w.end_secs > start + 0.2
        {
            return last_w.end_secs.min(next_start);
        }
        if let Some(explicit_end) = line.end_secs
            && explicit_end > start + 0.25
        {
            return explicit_end.min(next_start);
        }

        let char_count = line.text.chars().filter(|c| !c.is_whitespace()).count() as f64;
        let scale = self.time_scale.clamp(0.65, 1.45);
        // Natural max singing span for this line (short lines finish in ~2.2s, long lines up to ~6.8s)
        let natural_max = ((char_count * 0.095 + 1.25) * scale).clamp(1.75, 6.80);
        let raw_gap = (next_start - start).max(0.35);

        // If gap until next line exceeds natural singing duration by >= 2.4s, there is an instrumental break!
        if raw_gap > natural_max + 2.40 {
            start + natural_max
        } else {
            (next_start - 0.08).max(start + 0.35)
        }
    }

    pub fn playback_cursor(
        &self,
        position_secs: f64,
        track_duration_secs: f64,
    ) -> Option<LyricCursor> {
        if self.synced.is_empty() {
            return None;
        }
        // Raw acoustic position for accurate countdown numerals and genuine word-level ELRC fills;
        // slightly led position (`LYRIC_LEAD_IN_SECS`) for line switch anticipation.
        let pos_raw = self.effective_pos(position_secs) + 0.04;
        let pos_line = self.effective_pos(position_secs) + LYRIC_LEAD_IN_SECS;
        let first_start = self.synced[0].time_secs;
        if pos_line < first_start {
            let intro_prog = if first_start > 0.4 {
                (pos_raw / first_start).clamp(0.0, 1.0) as f32
            } else {
                0.0
            };
            return Some(LyricCursor::BeforeFirstLine {
                next_idx: 0,
                secs_until_next: (first_start - pos_raw).max(0.0),
                intro_progress: intro_prog,
            });
        }

        let part = self.synced.partition_point(|l| l.time_secs <= pos_line);
        let idx = part.saturating_sub(1);
        let line = &self.synced[idx];
        let start = line.time_secs;
        let eff_end = self.line_effective_end(idx, track_duration_secs);
        let next_idx = if idx + 1 < self.synced.len() {
            Some(idx + 1)
        } else {
            None
        };
        let next_start = next_idx.map(|ni| self.synced[ni].time_secs);

        // Check if vocal line has finished and we are now inside an instrumental break / outro!
        if pos_raw > eff_end + 0.25 && next_start.is_none_or(|ns| pos_line < ns) {
            match next_start {
                Some(ns) if ns - eff_end >= 2.20 => {
                    let gap_prog = ((pos_raw - eff_end) / (ns - eff_end)).clamp(0.0, 1.0) as f32;
                    return Some(LyricCursor::InstrumentalBreak {
                        prev_idx: idx,
                        next_idx: Some(idx + 1),
                        gap_progress: gap_prog,
                        secs_until_next: Some((ns - pos_raw).max(0.0)),
                    });
                }
                None if track_duration_secs - eff_end >= 3.0 => {
                    let rem = (track_duration_secs - eff_end).max(1.0);
                    let gap_prog = ((pos_raw - eff_end) / rem).clamp(0.0, 1.0) as f32;
                    return Some(LyricCursor::InstrumentalBreak {
                        prev_idx: idx,
                        next_idx: None,
                        gap_progress: gap_prog,
                        secs_until_next: None,
                    });
                }
                _ => {}
            }
        }

        let span = (eff_end - start).max(0.35);
        let line_prog = ((pos_raw - start) / span).clamp(0.0, 1.0) as f32;
        let word_fills = compute_smooth_word_fills(line, pos_raw);

        Some(LyricCursor::ActiveLine {
            idx,
            line_progress: line_prog,
            word_fills,
        })
    }

    pub fn active_line_index(&self, position_secs: f64) -> Option<usize> {
        if self.synced.is_empty() {
            return None;
        }
        let pos = self.effective_pos(position_secs) + LYRIC_LEAD_IN_SECS;
        let idx = self.synced.partition_point(|l| l.time_secs <= pos);
        if idx == 0 { None } else { Some(idx - 1) }
    }

    /// Backwards-compatible `(line_index, line_progress)` helper (returns `None` during intro/instrumental breaks).
    pub fn active_line_progress(
        &self,
        position_secs: f64,
        track_duration_secs: f64,
    ) -> Option<(usize, f32)> {
        match self.playback_cursor(position_secs, track_duration_secs)? {
            LyricCursor::ActiveLine {
                idx, line_progress, ..
            } => Some((idx, line_progress)),
            _ => None,
        }
    }
}

/// Computes `0.0..=1.0` fill per word token **only** when real enhanced word timestamps
/// (`<mm:ss.xx>` ELRC / NetEase `klyric`) are present. For line-only LRC, returns an empty `Vec`
/// so callers render clean line-level highlighting instead of fake uniform/phonetic word timings.
fn compute_smooth_word_fills(line: &LyricLine, pos: f64) -> Vec<f32> {
    if line.words.is_empty() {
        return Vec::new();
    }
    let token_count = line.text.split_whitespace().count();
    if token_count == 0 || line.words.len() != token_count {
        return Vec::new();
    }

    line.words
        .iter()
        .map(|w| {
            let dur = (w.end_secs - w.start_secs).max(0.09);
            let raw = ((pos - w.start_secs) / dur).clamp(0.0, 1.0) as f32;
            smoothstep(raw)
        })
        .collect()
}

#[inline]
fn smoothstep(x: f32) -> f32 {
    let t = x.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[derive(Debug, Clone)]
pub struct ParsedTrackQuery {
    pub artist: String,
    pub artists: Vec<String>,
    pub title: String,
    pub artist_from_title: bool,
    pub variant: TrackVariant,
    pub explicit_speed: Option<f64>,
    pub fallback_queries: Vec<(String, String)>,
}

/// Aggressively cleans noisy SoundCloud titles (`monster by skillet speed up`,
/// `3goth2002 - когда я вырасту ///hexxd ///accelerated $`, `(Official Audio)`, `[prod. ...]`)
/// into canonical `(artist, title)` plus extracted multi-artists, detected variant & explicit speed factor.
pub fn parse_and_clean_track(raw_title: &str, uploader: &str) -> ParsedTrackQuery {
    let lower_raw = raw_title.to_lowercase();
    let explicit_speed = extract_explicit_speed_multiplier(&lower_raw);
    let mut variant = detect_variant(&lower_raw);
    if variant == TrackVariant::Original
        && let Some(sp) = explicit_speed
    {
        if sp >= 1.08 {
            variant = TrackVariant::SpeedUp;
        } else if sp <= 0.92 {
            variant = TrackVariant::Slowed;
        }
    }

    let mut cleaned = raw_title.trim().to_string();

    // 1. Cut slash-tag tails like `///hexxd ///accelerated $` or `// sped up`
    for marker in ["///", " // ", " #", "#"] {
        if let Some(pos) = cleaned.find(marker)
            && pos >= 3
        {
            cleaned.truncate(pos);
        }
    }

    // 1b. Harvest featured artists from bracketed/inline credits BEFORE noise brackets are stripped
    let mut extra_featured = extract_featured_artists(&cleaned);

    // 2. Strip noisy bracketed segments `(...)`, `[...]`, `【...】`, `{...}`
    for (open, close) in [('(', ')'), ('[', ']'), ('【', '】'), ('{', '}')] {
        let mut search_from = 0usize;
        while search_from < cleaned.len() {
            let Some(rel_start) = cleaned[search_from..].find(open) else {
                break;
            };
            let start = search_from + rel_start;
            let Some(rel_end) = cleaned[start..].find(close) else {
                break;
            };
            let end = start + rel_end + close.len_utf8();
            let inner = cleaned[start + open.len_utf8()..start + rel_end].to_lowercase();
            if is_noise_segment(&inner) {
                cleaned.replace_range(start..end, " ");
                search_from = start;
            } else {
                search_from = end;
            }
        }
    }

    // 3. Strip decorative symbols & trailing noise phrases (outside brackets!)
    let cleaned_chars: String = cleaned
        .chars()
        .map(|c| {
            if matches!(
                c,
                '$' | '★'
                    | '☆'
                    | '✦'
                    | '✧'
                    | '♡'
                    | '♥'
                    | '†'
                    | '‡'
                    | '⚡'
                    | '🔥'
                    | '💀'
                    | '🎵'
                    | '🎶'
                    | '🥀'
                    | '🖤'
                    | '🎧'
                    | '✨'
                    | '™'
                    | '®'
                    | '«'
                    | '»'
                    | '"'
            ) {
                ' '
            } else {
                c
            }
        })
        .collect();
    let mut work = strip_bare_noise_phrases(&cleaned_chars);
    work = work
        .trim()
        .trim_matches(|c: char| matches!(c, '-' | '—' | '–' | '/' | '|' | ':' | '*' | '~' | '.'))
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");

    let clean_uploader = uploader
        .trim()
        .trim_end_matches(" - Topic")
        .trim_end_matches("VEVO")
        .trim_matches(|c: char| c == '@' || c.is_whitespace())
        .to_string();

    // 4. Parse explicit `"Artist - Title"`, `"Artist — Title"`, `"Artist – Title"`, `"Artist | Title"`, `"Title (by Artist)"`, or `"Title by Artist"` patterns
    let mut artist = String::new();
    let mut title = work.clone();
    let mut split_found = false;

    for sep in [" - ", " — ", " – ", " | ", " : ", "—", "–"] {
        if let Some((left, right)) = work.split_once(sep) {
            let l = left.trim();
            let r = right.trim();
            if sep == " | " {
                // Skip pure-noise right side tags (e.g. "Song | HQ")
                let r_words = r.split_whitespace().count();
                if r_words <= 3 && is_noise_segment(&r.to_lowercase()) {
                    work = l.to_string();
                    title = work.clone();
                    continue;
                }
            }
            if l.chars().count() >= 2 && r.chars().count() >= 2 {
                artist = l.to_string();
                title = r.to_string();
                split_found = true;
                break;
            }
        }
    }

    // Handle `"Title (by Artist)"` or `"Title [by Artist]"`
    if !split_found {
        for (open, close) in [('(', ')'), ('[', ']')] {
            if let Some(op) = work.find(open)
                && let Some(cl_rel) = work[op + open.len_utf8()..].find(close)
            {
                let cl = op + open.len_utf8() + cl_rel;
                let inner = work[op + open.len_utf8()..cl].trim();
                let inner_low = inner.to_lowercase();
                let maybe_by = inner_low
                    .strip_prefix("by ")
                    .or_else(|| inner_low.strip_prefix("by:"))
                    .map(|_| inner[3..].trim());
                if let Some(a_part) = maybe_by
                    && a_part.chars().count() >= 2
                    && !a_part.to_lowercase().starts_with("prod")
                {
                    let mut rest = work.clone();
                    rest.replace_range(op..cl + close.len_utf8(), " ");
                    let t_part = rest.split_whitespace().collect::<Vec<_>>().join(" ");
                    if t_part.chars().count() >= 2 {
                        artist = a_part.to_string();
                        title = t_part;
                        split_found = true;
                        break;
                    }
                }
            }
        }
    }

    // Handle SoundCloud style `"monster by skillet"` -> artist="skillet", title="monster"
    if !split_found {
        let lower_w = work.to_lowercase();
        if let Some(by_pos) = lower_w.rfind(" by ")
            && work.is_char_boundary(by_pos)
            && work.is_char_boundary(by_pos + 4)
        {
            let t_part = work[..by_pos].trim();
            let a_part = work[by_pos + 4..].trim();
            if t_part.chars().count() >= 2
                && a_part.chars().count() >= 2
                && !a_part.to_lowercase().starts_with("prod")
            {
                artist = a_part.to_string();
                title = t_part.to_string();
                split_found = true;
            }
        }
    }

    // Keep raw left side for multi-artist splitting (including `feat.`/`ft.`/`featuring`, excluding `prod.`)
    let raw_artist_for_split = strip_prod_credits(&artist);
    extra_featured.extend(extract_featured_artists(&title));
    title = strip_feat_and_prod(&title);
    artist = strip_feat_and_prod(&artist);

    if !split_found || artist.is_empty() {
        artist = clean_uploader.clone();
    }

    let mut artists: Vec<String> = Vec::new();
    let push_artist_unique = |list: &mut Vec<String>, candidate: &str| {
        let cleaned_a = strip_prod_credits(candidate)
            .trim()
            .trim_matches(|c: char| {
                matches!(
                    c,
                    '-' | '—' | '–' | ',' | ';' | ':' | '(' | ')' | '[' | ']' | '/' | '|' | '@'
                ) || c.is_whitespace()
            })
            .to_string();
        if cleaned_a.chars().count() < 2 || cleaned_a.eq_ignore_ascii_case("soundcloud user") {
            return;
        }
        let key = normalize_text_compact(&cleaned_a);
        if key.is_empty()
            || matches!(
                key.as_str(),
                "the" | "and" | "prod" | "by" | "feat" | "ft" | "featuring"
            )
        {
            return;
        }
        if !list.iter().any(|existing| normalize_text_compact(existing) == key) {
            list.push(cleaned_a);
        }
    };

    if split_found {
        for part in split_multi_artists(&raw_artist_for_split) {
            push_artist_unique(&mut artists, &part);
        }
        if artists.is_empty() {
            push_artist_unique(&mut artists, &artist);
        }
    } else if !clean_uploader.is_empty() {
        push_artist_unique(&mut artists, &clean_uploader);
    }

    for feat_part in extra_featured {
        for part in split_multi_artists(&feat_part) {
            push_artist_unique(&mut artists, &part);
        }
    }

    let mut fallback_queries = Vec::new();
    let push_query_unique = |qs: &mut Vec<(String, String)>, a: String, t: String| {
        if t.is_empty() {
            return;
        }
        if !qs
            .iter()
            .any(|(ea, et)| ea.eq_ignore_ascii_case(&a) && et.eq_ignore_ascii_case(&t))
        {
            qs.push((a, t));
        }
    };

    if !artist.is_empty() && !title.is_empty() {
        push_query_unique(&mut fallback_queries, artist.clone(), title.clone());
    }
    if artists.len() > 1 && !title.is_empty() {
        for a in &artists {
            push_query_unique(&mut fallback_queries, a.clone(), title.clone());
        }
    }
    if split_found && !artist.is_empty() && !title.is_empty() {
        push_query_unique(&mut fallback_queries, title.clone(), artist.clone());
    }
    // Only use uploader or blind title-only fallback when NO artist separator was in the title!
    if !split_found {
        if !clean_uploader.is_empty() && clean_uploader != artist && !title.is_empty() {
            push_query_unique(&mut fallback_queries, clean_uploader, title.clone());
        }
        if !title.is_empty() {
            push_query_unique(&mut fallback_queries, String::new(), title.clone());
        }
    }

    ParsedTrackQuery {
        artist,
        artists,
        title,
        artist_from_title: split_found,
        variant,
        explicit_speed,
        fallback_queries,
    }
}

/// Backwards-compatible wrapper returning `(artist, title)`.
pub fn clean_track_query(raw_title: &str, uploader: &str) -> (String, String) {
    let p = parse_and_clean_track(raw_title, uploader);
    (p.artist, p.title)
}

fn extract_explicit_speed_multiplier(lower: &str) -> Option<f64> {
    // Matches e.g. `1.2x`, `1.25x`, `0.85x`, `x1.2`
    for tok in lower.split(|c: char| c.is_whitespace() || matches!(c, '(' | ')' | '[' | ']' | '/'))
    {
        let t = tok.trim_matches(|c: char| c == ',' || c == ';');
        if let Some(num) = t.strip_suffix('x').or_else(|| t.strip_prefix('x'))
            && let Ok(v) = num.parse::<f64>()
            && (0.60..=1.65).contains(&v)
            && (v - 1.0).abs() >= 0.05
        {
            return Some(v);
        }
    }
    None
}

fn detect_variant(lower: &str) -> TrackVariant {
    if lower.contains("nightcore") {
        TrackVariant::Nightcore
    } else if lower.contains("speed up")
        || lower.contains("sped up")
        || lower.contains("speedup")
        || lower.contains("spedup")
        || lower.contains("accelerated")
        || lower.contains("fast version")
        || lower.contains("ускор")
        || lower.contains("спидап")
    {
        TrackVariant::SpeedUp
    } else if lower.contains("slowed")
        || lower.contains("slow +")
        || lower.contains("slow ver")
        || lower.contains("замедл")
    {
        TrackVariant::Slowed
    } else if lower.contains("reverb") {
        TrackVariant::Reverb
    } else if lower.contains("bass boost") || lower.contains("earrape") {
        TrackVariant::BassBoosted
    } else if lower.contains("remix")
        || lower.contains("flip")
        || lower.contains("bootleg")
        || lower.contains("mashup")
        || lower.contains(" edit")
    {
        TrackVariant::Remix
    } else {
        TrackVariant::Original
    }
}

fn is_noise_segment(inner: &str) -> bool {
    const NOISE: &[&str] = &[
        "official",
        "video",
        "audio",
        "lyric",
        "prod",
        "p. ",
        "w/",
        "feat",
        "ft.",
        "ft ",
        "featuring",
        "slowed",
        "reverb",
        "sped up",
        "speed up",
        "speedup",
        "spedup",
        "accelerated",
        "nightcore",
        "free",
        "hq",
        "hd",
        "remix",
        "bass boost",
        "snippet",
        "leak",
        "tiktok",
        "tik tok",
        "reupload",
        "version",
        "full",
        "edit",
        "mashup",
        "clean",
        "explicit",
        "visualizer",
        "ускор",
        "замедл",
        "hexxd",
        "hardstyle",
        "phonk",
        "pitched",
        "pitch",
        "1.15x",
        "1.2x",
        "1.25x",
        "1.3x",
        "0.8x",
        "0.85x",
        "bonus",
        "unreleased",
    ];
    NOISE.iter().any(|k| inner.contains(k))
}

fn strip_bare_noise_phrases(input: &str) -> String {
    const PHRASES: &[&str] = &[
        "speed up + reverb",
        "sped up + reverb",
        "slowed + reverb",
        "slowed and reverb",
        "slowed & reverb",
        "slowed/reverb",
        "slowed n reverb",
        "slow + reverb",
        "sped up/reverb",
        "speed up/reverb",
        "sped up version",
        "speed up version",
        "tiktok version",
        "tik tok version",
        "bass boosted",
        "official audio",
        "official video",
        "official music video",
        "official lyric video",
        "official visualizer",
        "official hd video",
        "official m/v",
        "music video",
        "lyric video",
        "lyrics video",
        "audio only",
        "prod. by",
        "prod by",
        "speed up",
        "sped up",
        "speedup",
        "spedup",
        "accelerated",
        "nightcore",
        "slowed",
        "reverb",
        "reupload",
        "unreleased",
        "hexxd",
        "ускоренная",
        "ускоренный",
        "замедленная",
        "замедленный",
        "спидап",
        "full version",
        "clean version",
        "hardstyle remix",
        "free dl",
        "edit",
    ];
    let mut cur = input.to_string();
    for phrase in PHRASES {
        loop {
            let low = cur.to_lowercase();
            let Some(idx) = low.find(phrase) else {
                break;
            };
            if cur.is_char_boundary(idx) && cur.is_char_boundary(idx + phrase.len()) {
                let left_ok = idx == 0
                    || !cur[..idx]
                        .chars()
                        .next_back()
                        .is_some_and(|c| c.is_alphanumeric());
                let right_ok = idx + phrase.len() >= cur.len()
                    || !cur[idx + phrase.len()..]
                        .chars()
                        .next()
                        .is_some_and(|c| c.is_alphanumeric());
                if left_ok && right_ok {
                    cur.replace_range(idx..idx + phrase.len(), " ");
                    continue;
                }
            }
            break;
        }
    }
    cur
}

fn strip_prod_credits(s: &str) -> String {
    let mut out = s.trim().to_string();
    // Strip bracketed `(prod. ...)` / `[prod. ...]` / `(p. ...)`
    for (open, close) in [('(', ')'), ('[', ']'), ('{', '}')] {
        let mut search_from = 0usize;
        while search_from < out.len() {
            let Some(rel_start) = out[search_from..].find(open) else {
                break;
            };
            let start = search_from + rel_start;
            let Some(rel_end) = out[start..].find(close) else {
                break;
            };
            let end = start + rel_end + close.len_utf8();
            let inner = out[start + open.len_utf8()..start + rel_end]
                .trim()
                .to_lowercase();
            if inner.starts_with("prod") || inner.starts_with("p.") || inner.starts_with("p ") {
                out.replace_range(start..end, " ");
                search_from = start;
            } else {
                search_from = end;
            }
        }
    }
    let low = out.to_lowercase();
    let mut cut_at: Option<usize> = None;
    for marker in [
        " prod.",
        " prod ",
        " prod.by",
        " prod by",
        " (prod",
        " [prod",
        " p. ",
    ] {
        if let Some(pos) = low.find(marker)
            && pos >= 2
            && out.is_char_boundary(pos)
            && cut_at.is_none_or(|prev| pos < prev)
        {
            cut_at = Some(pos);
        }
    }
    if let Some(pos) = cut_at {
        out.truncate(pos);
    }
    out.trim()
        .trim_end_matches(['-', '—', '–', '/', '|', ':', ',', '(', '[', '{'])
        .trim()
        .to_string()
}

/// Extracts featured artist credit strings from `(feat. ...)`, `[ft. ...]`, `feat. ...`, `featuring ...`.
fn extract_featured_artists(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let extract_after_feat = |chunk: &str| -> Option<String> {
        let low = chunk.to_lowercase();
        for prefix in [
            "featuring:", "featuring ", "feat.", "feat:", "feat ", "ft.", "ft:", "ft ", "w/ ",
        ] {
            if let Some(pos) = low.find(prefix) {
                let left_ok = pos == 0
                    || !chunk[..pos]
                        .chars()
                        .next_back()
                        .is_some_and(|c| c.is_alphanumeric());
                if left_ok && chunk.is_char_boundary(pos + prefix.len()) {
                    let tail = chunk[pos + prefix.len()..].trim();
                    let cleaned = strip_prod_credits(tail);
                    if cleaned.chars().count() >= 2 {
                        return Some(cleaned);
                    }
                }
            }
        }
        None
    };

    // 1. Check bracketed segments first (e.g. `(feat. August, OG Buda)`)
    for (open, close) in [('(', ')'), ('[', ']')] {
        let mut search_from = 0usize;
        while search_from < s.len() {
            let Some(rel_start) = s[search_from..].find(open) else {
                break;
            };
            let start = search_from + rel_start;
            let Some(rel_end) = s[start..].find(close) else {
                break;
            };
            let end = start + rel_end + close.len_utf8();
            let inner = s[start + open.len_utf8()..start + rel_end].trim();
            if let Some(feat) = extract_after_feat(inner) {
                out.push(feat);
            }
            search_from = end;
        }
    }

    // 2. Check inline unbracketed credits (stopping at separator ` - `, ` — `, ` – `, `(`, `[`, `|`)
    let low = s.to_lowercase();
    for marker in [
        " featuring ",
        " feat. ",
        " feat.",
        " feat ",
        " feat:",
        " ft. ",
        " ft.",
        " ft ",
        " ft:",
    ] {
        if let Some(pos) = low.find(marker)
            && pos >= 1
            && s.is_char_boundary(pos + marker.len())
        {
            let rest = &s[pos + marker.len()..];
            let end_idx = [" - ", " — ", " – ", " | ", "(", "[", "{"]
                .iter()
                .filter_map(|delim| rest.find(delim))
                .min()
                .unwrap_or(rest.len());
            let cand = strip_prod_credits(rest[..end_idx].trim());
            if cand.chars().count() >= 2 {
                out.push(cand);
            }
        }
    }

    out
}

/// Splits a multi-artist credit string by `,`, `&`, ` x `, ` × `, `feat.`, `ft.`, `featuring`, `w/`,
/// while stripping `prod.` credits and keeping band/artist names intact.
pub fn split_multi_artists(raw: &str) -> Vec<String> {
    let cleaned = strip_prod_credits(raw);
    if cleaned.trim().is_empty() {
        return Vec::new();
    }
    let mut normalized = cleaned.replace(['(', ')', '[', ']', '×'], "\0");
    // Case-insensitive delimiter replacement using byte-safe scanning.
    for delim in [
        " featuring ",
        " featuring:",
        " feat. ",
        " feat.",
        " feat: ",
        " feat ",
        " ft. ",
        " ft.",
        " ft: ",
        " ft ",
        " w/ ",
        " x ",
        " / ",
    ] {
        loop {
            let low = normalized.to_lowercase();
            let Some(idx) = low.find(delim) else {
                break;
            };
            if normalized.is_char_boundary(idx) && normalized.is_char_boundary(idx + delim.len()) {
                normalized.replace_range(idx..idx + delim.len(), "\0");
            } else {
                break;
            }
        }
    }

    let mut out = Vec::new();
    for part in normalized.split(['\0', ',', '&', ';']) {
        let p = strip_prod_credits(part)
            .trim()
            .trim_matches(|c: char| {
                matches!(
                    c,
                    '-' | '—' | '–' | ',' | ';' | ':' | '/' | '|' | '@'
                ) || c.is_whitespace()
            })
            .to_string();
        if p.chars().count() < 2 {
            continue;
        }
        let key = normalize_text_compact(&p);
        if key.is_empty()
            || matches!(
                key.as_str(),
                "the" | "and" | "prod" | "by" | "feat" | "ft" | "featuring" | "official" | "music"
            )
        {
            continue;
        }
        if !out.iter().any(|existing: &String| normalize_text_compact(existing) == key) {
            out.push(p);
        }
    }
    out
}

fn strip_feat_and_prod(s: &str) -> String {
    let mut out = s.trim().to_string();
    let low = out.to_lowercase();
    let mut cut_at: Option<usize> = None;
    for marker in [
        " feat.",
        " feat ",
        " feat:",
        " featuring ",
        " ft.",
        " ft ",
        " ft:",
        " prod.",
        " prod ",
        " prod.by",
        " prod by",
        " (prod",
        " [prod",
        " w/ ",
        " p. ",
    ] {
        if let Some(pos) = low.find(marker)
            && pos >= 2
            && out.is_char_boundary(pos)
            && cut_at.is_none_or(|prev| pos < prev)
        {
            cut_at = Some(pos);
        }
    }
    if let Some(pos) = cut_at {
        out.truncate(pos);
    }
    out.trim()
        .trim_end_matches(['-', '—', '–', '/', '|', ':', '(', '[', '{'])
        .trim()
        .to_string()
}

/// Parses `.lrc` (including `[offset:+/-ms]`, section headers like `[Куплет]` / `[Припев]`,
/// empty `[mm:ss.xx]` instrumental break markers, and `<mm:ss.xx>word` enhanced karaoke word tags!).
pub fn parse_lrc(lrc: &str) -> Vec<LyricLine> {
    let mut global_offset_secs = 0.0_f64;
    // First pass: extract `[offset:...]` so it applies consistently to every line regardless of tag order.
    for raw_line in lrc.lines() {
        let trimmed_line = raw_line.trim();
        if let Some(off_inner) = trimmed_line
            .strip_prefix("[offset:")
            .and_then(|s| s.strip_suffix(']'))
            && let Ok(ms) = off_inner.trim().parse::<f64>()
        {
            global_offset_secs = -(ms / 1000.0);
        }
    }

    #[derive(Clone)]
    struct RawEvent {
        ts: f64,
        text: String,
        words: Vec<LyricWord>,
        is_break: bool,
        section: Option<String>,
    }
    let mut events: Vec<RawEvent> = Vec::new();
    let mut pending_section: Option<String> = None;

    for raw_line in lrc.lines() {
        let trimmed_line = raw_line.trim();
        if trimmed_line.is_empty()
            || (trimmed_line.starts_with("[offset:") && trimmed_line.ends_with(']'))
        {
            continue;
        }

        let mut rest = trimmed_line;
        let mut timestamps = Vec::new();
        while rest.starts_with('[') {
            let Some(close) = rest.find(']') else {
                break;
            };
            let tag = &rest[1..close];
            if let Some(secs) = parse_lrc_timestamp(tag) {
                timestamps.push(secs);
                rest = rest[close + 1..].trim_start();
            } else {
                break;
            }
        }
        if timestamps.is_empty() {
            if let Some(sec) = parse_section_header(trimmed_line) {
                pending_section = Some(sec.label);
            }
            continue;
        }

        let trimmed_rest = rest.trim();
        if let Some(sec) = parse_section_header(trimmed_rest) {
            pending_section = Some(sec.label);
            continue;
        }

        let (clean_text, words) = parse_enhanced_word_tags(trimmed_rest);
        let is_music_symbol_only = {
            let t = clean_text.trim();
            t.is_empty()
                || t == "♪"
                || t == "♫"
                || t == "..."
                || t == "…"
                || t.eq_ignore_ascii_case("[instrumental]")
        };

        let mut sec_for_first = if is_music_symbol_only {
            None
        } else {
            pending_section.take()
        };
        for ts in timestamps {
            events.push(RawEvent {
                ts: (ts + global_offset_secs).max(0.0),
                text: clean_text.clone(),
                words: words.clone(),
                is_break: is_music_symbol_only,
                section: sec_for_first.take(),
            });
        }
    }

    events.sort_by(|a, b| a.ts.partial_cmp(&b.ts).unwrap_or(std::cmp::Ordering::Equal));

    let mut lines: Vec<LyricLine> = Vec::new();
    for ev in events {
        if ev.is_break {
            // Empty `[mm:ss.xx]` or `♪` marks exact end of the previous vocal line (instrumental break)!
            if let Some(prev) = lines.last_mut()
                && prev.end_secs.is_none()
                && ev.ts > prev.time_secs + 0.20
            {
                prev.end_secs = Some(ev.ts);
            }
        } else {
            lines.push(LyricLine {
                time_secs: ev.ts,
                end_secs: ev.words.last().map(|w| w.end_secs),
                text: ev.text,
                words: ev.words,
                section: ev.section,
            });
        }
    }
    lines
}

/// Parses Enhanced LRC `<mm:ss.xx>word1 <mm:ss.xx>word2` tags if present; always strips `<...>` cleanly.
fn parse_enhanced_word_tags(raw: &str) -> (String, Vec<LyricWord>) {
    if !raw.contains('<') || !raw.contains('>') {
        return (raw.to_string(), Vec::new());
    }
    let mut tagged_segments: Vec<(f64, String)> = Vec::new();
    let mut plain_out = String::new();
    let mut rest = raw;

    while let Some(lt) = rest.find('<') {
        let before = &rest[..lt];
        if !before.is_empty() {
            plain_out.push_str(before);
            if let Some(last) = tagged_segments.last_mut() {
                last.1.push_str(before);
            }
        }
        let after_lt = &rest[lt + 1..];
        let Some(gt) = after_lt.find('>') else {
            plain_out.push_str(&rest[lt..]);
            break;
        };
        let tag_body = &after_lt[..gt];
        if let Some(ts) = parse_lrc_timestamp(tag_body) {
            tagged_segments.push((ts, String::new()));
        }
        rest = &after_lt[gt + 1..];
    }
    if !rest.is_empty() {
        plain_out.push_str(rest);
        if let Some(last) = tagged_segments.last_mut() {
            last.1.push_str(rest);
        }
    }

    let clean = plain_out.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut words = Vec::new();
    for i in 0..tagged_segments.len() {
        let (st, ref txt) = tagged_segments[i];
        let w_trim = txt.trim();
        if w_trim.is_empty() {
            continue;
        }
        let next_st = tagged_segments
            .get(i + 1)
            .map(|(ns, _)| *ns)
            .unwrap_or(st + (w_trim.chars().count() as f64 * 0.085).clamp(0.18, 0.90));
        // Split if multiple whitespace words shared one tag
        let sub_words: Vec<&str> = w_trim.split_whitespace().collect();
        let sub_dur = ((next_st - st).max(0.10)) / sub_words.len().max(1) as f64;
        for (si, sw) in sub_words.into_iter().enumerate() {
            let ws = st + si as f64 * sub_dur;
            words.push(LyricWord {
                start_secs: ws,
                end_secs: ws + sub_dur,
                text: sw.to_string(),
            });
        }
    }
    (clean, words)
}

/// Parses NetEase `klyric` format: `[12340,3210](12340,410,0)word1 (12750,380,0)word2`
fn parse_netease_klyric(klyric: &str) -> Vec<LyricLine> {
    let mut out = Vec::new();
    for raw_line in klyric.lines() {
        let line = raw_line.trim();
        if !line.starts_with('[') {
            continue;
        }
        let Some(close_br) = line.find(']') else {
            continue;
        };
        let header = &line[1..close_br];
        let Some((st_ms_s, dur_ms_s)) = header.split_once(',') else {
            continue;
        };
        let Ok(st_ms) = st_ms_s.trim().parse::<f64>() else {
            continue;
        };
        let Ok(dur_ms) = dur_ms_s.trim().parse::<f64>() else {
            continue;
        };
        let line_start = st_ms / 1000.0;
        let line_end = (st_ms + dur_ms) / 1000.0;

        let mut rest = &line[close_br + 1..];
        let mut words: Vec<LyricWord> = Vec::new();
        let mut text_buf = String::new();

        while let Some(open_p) = rest.find('(') {
            let Some(rel_close_p) = rest[open_p..].find(')') else {
                break;
            };
            let close_p = open_p + rel_close_p;
            let meta = &rest[open_p + 1..close_p];
            let after_meta = &rest[close_p + 1..];
            let next_open = after_meta.find('(').unwrap_or(after_meta.len());
            let token_raw = &after_meta[..next_open];
            text_buf.push_str(token_raw);

            let mut parts = meta.split(',');
            if let (Some(ws_s), Some(wd_s)) = (parts.next(), parts.next())
                && let (Ok(ws_ms), Ok(wd_ms)) = (ws_s.parse::<f64>(), wd_s.parse::<f64>())
            {
                let trimmed = token_raw.trim();
                if !trimmed.is_empty() {
                    words.push(LyricWord {
                        start_secs: ws_ms / 1000.0,
                        end_secs: (ws_ms + wd_ms.max(80.0)) / 1000.0,
                        text: trimmed.to_string(),
                    });
                }
            }
            rest = &after_meta[next_open..];
        }

        let clean_text = text_buf.split_whitespace().collect::<Vec<_>>().join(" ");
        if !clean_text.is_empty() {
            out.push(LyricLine {
                time_secs: line_start,
                end_secs: Some(line_end),
                text: clean_text,
                words,
                section: None,
            });
        }
    }
    out
}

fn parse_lrc_timestamp(tag: &str) -> Option<f64> {
    let (m_str, s_str) = tag.split_once(':')?;
    let mins: f64 = m_str.trim().parse().ok()?;
    let secs: f64 = s_str.trim().replace(':', ".").parse().ok()?;
    if mins < 0.0 || secs < 0.0 || secs >= 60.0 {
        return None;
    }
    Some(mins * 60.0 + secs)
}

fn url_encode(s: &str) -> String {
    url_encode_path_segment(s)
}

fn url_encode_path_segment(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(*b as char);
        } else {
            use std::fmt::Write as _;
            let _ = write!(&mut out, "%{b:02X}");
        }
    }
    out
}

/// Normalizes text to lowercase alphanumeric words (`ё` -> `е`) separated by single spaces.
fn normalize_text_compact(s: &str) -> String {
    s.to_lowercase()
        .replace('ё', "е")
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// Char-based Levenshtein edit distance (safe for Cyrillic/UTF-8).
fn levenshtein_distance(a: &str, b: &str) -> usize {
    let a_chars: Vec<char> = a.chars().collect();
    let b_chars: Vec<char> = b.chars().collect();
    if a_chars.is_empty() {
        return b_chars.len();
    }
    if b_chars.is_empty() {
        return a_chars.len();
    }
    let mut prev: Vec<usize> = (0..=b_chars.len()).collect();
    let mut curr: Vec<usize> = vec![0; b_chars.len() + 1];
    for (i, &ac) in a_chars.iter().enumerate() {
        curr[0] = i + 1;
        for (j, &bc) in b_chars.iter().enumerate() {
            let cost = usize::from(ac != bc);
            curr[j + 1] = (prev[j + 1] + 1).min(curr[j] + 1).min(prev[j] + cost);
        }
        std::mem::swap(&mut prev, &mut curr);
    }
    prev[b_chars.len()]
}

fn normalized_levenshtein(a: &str, b: &str) -> f64 {
    if a.is_empty() && b.is_empty() {
        return 1.0;
    }
    let max_len = a.chars().count().max(b.chars().count());
    if max_len == 0 {
        return 1.0;
    }
    let dist = levenshtein_distance(a, b);
    (1.0 - dist as f64 / max_len as f64).clamp(0.0, 1.0)
}

/// Fuzzy token overlap combining exact/stem matches and normalized Levenshtein edit similarity.
fn fuzzy_token_overlap(want: &[String], cand: &[String]) -> f64 {
    if want.is_empty() || cand.is_empty() {
        return 0.0;
    }
    let mut matched = 0.0_f64;
    for w in want {
        let w_len = w.chars().count();
        let best = cand
            .iter()
            .map(|cw| {
                if cw == w {
                    1.0
                } else {
                    let c_len = cw.chars().count();
                    let min_l = w_len.min(c_len);
                    let max_l = w_len.max(c_len);
                    let stem: f64 = if min_l >= 4
                        && (min_l as f64 / max_l as f64) >= 0.72
                        && (cw.starts_with(w) || w.starts_with(cw))
                    {
                        0.88
                    } else {
                        0.0
                    };
                    let lev = normalized_levenshtein(w, cw);
                    let lev_score = if min_l >= 4 && lev >= 0.70 {
                        lev
                    } else if min_l >= 3 && lev >= 0.65 {
                        lev * 0.90
                    } else {
                        0.0
                    };
                    stem.max(lev_score)
                }
            })
            .fold(0.0_f64, f64::max);
        matched += best;
    }
    let recall = matched / want.len() as f64;
    let precision = matched / cand.len() as f64;
    (recall * 0.72 + precision * 0.28).clamp(0.0, 1.0)
}

/// Collapses consecutive identical chars (`расстояние` -> `растояние`) for typo-tolerant matching.
fn collapse_double_chars(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut prev: Option<char> = None;
    for c in s.chars() {
        if prev != Some(c) {
            out.push(c);
            prev = Some(c);
        }
    }
    out
}

/// Strips parenthetical/bracketed glosses such as `(Distance)` or `[Official Audio]`.
fn strip_parens_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut depth_round = 0usize;
    let mut depth_sq = 0usize;
    for c in s.chars() {
        match c {
            '(' => depth_round += 1,
            ')' => {
                depth_round = depth_round.saturating_sub(1);
            }
            '[' => depth_sq += 1,
            ']' => {
                depth_sq = depth_sq.saturating_sub(1);
            }
            _ if depth_round == 0 && depth_sq == 0 => out.push(c),
            _ => {}
        }
    }
    out
}

fn raw_field_similarity(want: &str, cand: &str) -> f64 {
    let wt = normalize_tokens(want);
    let ct = normalize_tokens(cand);
    let tok_sim = fuzzy_token_overlap(&wt, &ct);
    let wc = normalize_text_compact(want);
    let cc = normalize_text_compact(cand);
    let lev_sim = if wc.chars().count() >= 3 && cc.chars().count() >= 3 {
        normalized_levenshtein(&wc, &cc)
    } else {
        0.0
    };
    let w_nospace: String = wc.chars().filter(|c| !c.is_whitespace()).collect();
    let c_nospace: String = cc.chars().filter(|c| !c.is_whitespace()).collect();
    let nospace_sim = if w_nospace.chars().count() >= 4 && c_nospace.chars().count() >= 4 {
        normalized_levenshtein(&w_nospace, &c_nospace)
    } else {
        0.0
    };
    tok_sim.max(lev_sim).max(nospace_sim)
}

fn fuzzy_field_similarity(want: &str, cand: &str) -> f64 {
    let mut best = raw_field_similarity(want, cand);

    // Strip English/gloss parentheticals on Genius titles (e.g. `Расстояние (Distance)` -> `Расстояние`).
    let want_stripped = strip_parens_text(want);
    let cand_stripped = strip_parens_text(cand);
    let w_base = if !want_stripped.trim().is_empty() {
        want_stripped.as_str()
    } else {
        want
    };
    let c_base = if !cand_stripped.trim().is_empty() {
        cand_stripped.as_str()
    } else {
        cand
    };
    if w_base != want || c_base != cand {
        best = best.max(raw_field_similarity(w_base, c_base) * 0.99);
    }

    // Collapse repeated characters (`расстояние` <-> `растояние`) only on non-trivial strings.
    let wc = normalize_text_compact(w_base);
    let cc = normalize_text_compact(c_base);
    if wc.chars().count() >= 5 && cc.chars().count() >= 5 {
        let w_col = collapse_double_chars(&wc);
        let c_col = collapse_double_chars(&cc);
        if w_col != wc || c_col != cc {
            best = best.max(raw_field_similarity(&w_col, &c_col) * 0.97);
        }
    }
    best
}

/// Fuzzy fallback matcher checking direct `(artist, title)`, swapped `(title, artist)`,
/// and combined full-string similarity (Cyrillic & Latin, case-insensitive, `ё` -> `е`).
fn fuzzy_song_match(
    want_artist: &str,
    want_title: &str,
    cand_artist: &str,
    cand_title: &str,
) -> Option<f64> {
    let wa_empty = normalize_artist_tokens(want_artist).is_empty();
    let wt_toks = normalize_tokens(want_title);
    if wt_toks.is_empty() && wa_empty {
        return None;
    }
    if normalize_tokens(cand_title).is_empty() {
        return None;
    }

    let mut best: Option<f64> = None;

    // 1. Direct `(want_artist, want_title)` vs `(cand_artist, cand_title)`
    let direct_title = fuzzy_field_similarity(want_title, cand_title);
    let direct_artist = if wa_empty {
        0.0
    } else {
        fuzzy_field_similarity(want_artist, cand_artist).max(artist_similarity(want_artist, cand_artist))
    };
    if wa_empty {
        if direct_title >= 0.85 && (wt_toks.len() >= 2 || want_title.chars().count() >= 5) {
            best = Some(direct_title * 0.78);
        }
    } else if direct_title >= 0.62 && direct_artist >= 0.50 {
        best = Some(direct_title * 0.58 + direct_artist * 0.42);
    }

    // 2. Swapped `(want_title, want_artist)` vs `(cand_artist, cand_title)`
    if !wa_empty && !wt_toks.is_empty() {
        let swap_title = fuzzy_field_similarity(want_artist, cand_title);
        let swap_artist = fuzzy_field_similarity(want_title, cand_artist)
            .max(artist_similarity(want_title, cand_artist));
        if swap_title >= 0.62 && swap_artist >= 0.50 {
            let sc = swap_title * 0.58 + swap_artist * 0.42;
            if best.is_none_or(|b| sc > b) {
                best = Some(sc);
            }
        }

        // 3. Combined full-string match (handles oddly split artist/title fields)
        let w_ab = format!("{want_artist} {want_title}");
        let w_ba = format!("{want_title} {want_artist}");
        let c_ab = format!("{cand_artist} {cand_title}");
        let c_toks = normalize_tokens(&c_ab);
        let w_toks_all = normalize_tokens(&w_ab);
        let combined_tok = fuzzy_token_overlap(&w_toks_all, &c_toks);
        let combined_str = fuzzy_field_similarity(&w_ab, &c_ab)
            .max(fuzzy_field_similarity(&w_ba, &c_ab));
        if combined_tok >= 0.72 && combined_str >= 0.74 {
            let sc = combined_str * 0.90;
            if best.is_none_or(|b| sc > b) {
                best = Some(sc);
            }
        }
    }

    best
}

/// Normalizes text into clean alphanumeric tokens (`ё` -> `е`), preventing false 2-char substring collisions!
fn normalize_tokens(s: &str) -> Vec<String> {
    s.to_lowercase()
        .replace('ё', "е")
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .filter(|w| {
            !matches!(
                *w,
                "the"
                    | "and"
                    | "feat"
                    | "ft"
                    | "prod"
                    | "by"
                    | "official"
                    | "audio"
                    | "video"
                    | "sped"
                    | "speed"
                    | "up"
                    | "slowed"
                    | "reverb"
                    | "remix"
                    | "version"
                    | "nightcore"
            )
        })
        .map(|w| {
            // Normalize leet-speak digits inside mixed alphanumeric handles (e.g. `3g0th2002` <-> `3goth2002`)
            if w.chars().any(|c| c.is_alphabetic()) && w.chars().any(|c| c.is_ascii_digit()) {
                w.replace('0', "o")
            } else {
                w.to_string()
            }
        })
        .collect()
}

/// Strict token similarity in `0.0 ..= 1.0`. Never matches short tokens inside unrelated longer words!
fn strict_token_similarity(want: &[String], cand: &[String]) -> f64 {
    if want.is_empty() || cand.is_empty() {
        return 0.0;
    }
    let mut matched = 0.0_f64;
    for w in want {
        let w_chars = w.chars().count();
        let best_for_w = cand
            .iter()
            .map(|cw| {
                if cw == w {
                    1.0
                } else {
                    let c_chars = cw.chars().count();
                    let min_l = w_chars.min(c_chars);
                    let max_l = w_chars.max(c_chars);
                    // Only allow prefix/stem match when tokens are >= 4 chars and >= 75% same length
                    if min_l >= 4
                        && (min_l as f64 / max_l as f64) >= 0.75
                        && (cw.starts_with(w) || w.starts_with(cw))
                    {
                        0.85
                    } else {
                        0.0
                    }
                }
            })
            .fold(0.0_f64, f64::max);
        matched += best_for_w;
    }

    // Coverage of wanted tokens, gently penalized if candidate adds tons of unrelated words
    let recall = matched / want.len() as f64;
    let precision = matched / cand.len() as f64;
    (recall * 0.78 + precision * 0.22).clamp(0.0, 1.0)
}

/// Normalizes artist names into alphanumeric tokens, stripping generic uploader filler words
/// (like `"music"`, `"official"`, `"reuploads"`, `"archive"`) when other tokens remain.
fn normalize_artist_tokens(s: &str) -> Vec<String> {
    let raw = normalize_tokens(s);
    if raw.is_empty() {
        return raw;
    }
    let filtered: Vec<String> = raw
        .iter()
        .filter(|w| {
            !matches!(
                w.as_str(),
                "music"
                    | "records"
                    | "record"
                    | "rec"
                    | "sound"
                    | "sounds"
                    | "archive"
                    | "archives"
                    | "reupload"
                    | "reuploads"
                    | "upload"
                    | "uploads"
                    | "channel"
                    | "tv"
                    | "radio"
                    | "fm"
                    | "topic"
                    | "vevo"
                    | "label"
                    | "beats"
            )
        })
        .cloned()
        .collect();
    if filtered.is_empty() { raw } else { filtered }
}

/// Detects common SoundCloud fan-reupload / archive channel names where uploader != real artist.
fn is_likely_reuploader(name: &str) -> bool {
    let low = name.trim().to_lowercase();
    if low.is_empty() {
        return false;
    }
    const MARKERS: &[&str] = &[
        "music",
        "reupload",
        "archive",
        "finesse",
        "slime",
        "vault",
        "leaks",
        "leak",
        "unreleased",
        "uploads",
        "upload",
        "radio",
        "records",
        "record",
        "promo",
        "plug",
        "snippet",
        "daily",
        "sounds",
        "soundz",
        "sound",
        "slowed",
        "sped up",
        "speed up",
        "lyrics",
        "edits",
        "painhub",
        "source music",
        "русская рэп",
        "рэп-сцена",
        "рэп сцена",
        "сцена",
        "official",
        "hub",
        "clips",
        "channel",
        "underground",
        "playlist",
        "mixes",
        "vibes",
        "gang",
        "nation",
        "trash",
        "fan ",
        "fanpage",
        "beats",
        "музыка",
        "треки",
        "сливы",
        "архив",
    ];
    MARKERS.iter().any(|m| low.contains(m))
}

fn is_noise_tag(tag: &str) -> bool {
    let low = tag.trim().trim_start_matches('#').to_lowercase();
    if low.chars().count() < 2 {
        return true;
    }
    if low.bytes().all(|b| b.is_ascii_digit()) {
        return true;
    }
    const NOISE_TAGS: &[&str] = &[
        "rap", "hiphop", "hip-hop", "hip hop", "trap", "music", "russian", "rus", "ru",
        "phonk", "slowed", "reverb", "speedup", "spedup", "speed up", "sped up", "nightcore",
        "type", "beat", "beats", "free", "reupload", "leak", "leaks", "unreleased", "official",
        "remix", "archive", "pop", "rock", "drill", "rage", "plugg", "cloud", "underground",
        "lyrics", "lyric", "bass", "edit", "edits", "new", "hot", "top", "hits", "hit",
        "playlist", "mix", "soundcloud", "spotify", "yandex", "vk", "audio", "track", "song",
        "full", "snippet", "demo", "prod", "рэп", "хипхоп", "хип-хоп", "треп", "трэп",
        "музыка", "русский", "ремикс", "слив", "архив", "ускор", "замедл", "трек", "песня",
    ];
    NOISE_TAGS.contains(&low.as_str()) || is_likely_reuploader(&low)
}

/// Returns `(has_cyrillic, has_latin)` for script/language consistency scoring.
fn detect_script_profile(s: &str) -> (bool, bool) {
    let mut has_cyrillic = false;
    let mut has_latin = false;
    for c in s.chars() {
        if ('\u{0400}'..='\u{04FF}').contains(&c) {
            has_cyrillic = true;
        } else if c.is_ascii_alphabetic() {
            has_latin = true;
        }
        if has_cyrillic && has_latin {
            break;
        }
    }
    (has_cyrillic, has_latin)
}

/// Transliterates Cyrillic text to a Latin ASCII approximation for cross-script artist checks.
fn translit_cyrillic_to_latin(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.to_lowercase().chars() {
        match ch {
            'а' => out.push('a'),
            'б' => out.push('b'),
            'в' => out.push('v'),
            'г' => out.push('g'),
            'д' => out.push('d'),
            'е' | 'ё' | 'э' => out.push('e'),
            'ж' => out.push_str("zh"),
            'з' => out.push('z'),
            'и' => out.push('i'),
            'й' | 'ы' => out.push('y'),
            'к' => out.push('k'),
            'л' => out.push('l'),
            'м' => out.push('m'),
            'н' => out.push('n'),
            'о' => out.push('o'),
            'п' => out.push('p'),
            'р' => out.push('r'),
            'с' => out.push('s'),
            'т' => out.push('t'),
            'у' => out.push('u'),
            'ф' => out.push('f'),
            'х' => out.push_str("kh"),
            'ц' => out.push_str("ts"),
            'ч' => out.push_str("ch"),
            'ш' => out.push_str("sh"),
            'щ' => out.push_str("shch"),
            'ъ' | 'ь' => {}
            'ю' => out.push_str("yu"),
            'я' => out.push_str("ya"),
            other => out.push(other),
        }
    }
    out
}

fn artist_similarity_single(want_artist: &str, cand_artist: &str) -> f64 {
    let wa = normalize_artist_tokens(want_artist);
    let ca = normalize_artist_tokens(cand_artist);
    if wa.is_empty() || ca.is_empty() {
        return 0.0;
    }
    let tok_sim = strict_token_similarity(&wa, &ca);
    let w_compact: String = wa.iter().map(String::as_str).collect();
    let c_compact: String = ca.iter().map(String::as_str).collect();
    let w_len = w_compact.chars().count();
    let c_len = c_compact.chars().count();
    let compact_sim = if w_len >= 4 && c_len >= 4 {
        if w_compact == c_compact {
            1.0
        } else {
            let min_l = w_len.min(c_len);
            let max_l = w_len.max(c_len);
            if min_l >= 6
                && (min_l as f64 / max_l as f64) >= 0.72
                && (w_compact.contains(&c_compact) || c_compact.contains(&w_compact))
            {
                0.88
            } else if min_l >= 5 {
                let lev = normalized_levenshtein(&w_compact, &c_compact);
                if lev >= 0.78 { lev } else { 0.0 }
            } else {
                0.0
            }
        }
    } else {
        0.0
    };

    // Transliteration-tolerant check ONLY when one side uses Cyrillic and the other uses Latin
    let (w_cyr, w_lat) = detect_script_profile(&w_compact);
    let (c_cyr, c_lat) = detect_script_profile(&c_compact);
    let translit_sim = if (w_cyr && !w_lat && c_lat && !c_cyr) || (c_cyr && !c_lat && w_lat && !w_cyr)
    {
        let wt = translit_cyrillic_to_latin(&w_compact);
        let ct = translit_cyrillic_to_latin(&c_compact);
        if wt.chars().count() >= 4 && ct.chars().count() >= 4 {
            let lev = normalized_levenshtein(&wt, &ct);
            if lev >= 0.84 { lev * 0.94 } else { 0.0 }
        } else {
            0.0
        }
    } else {
        0.0
    };

    tok_sim.max(compact_sim).max(translit_sim)
}

fn artist_similarity(want_artist: &str, cand_artist: &str) -> f64 {
    let mut best = artist_similarity_single(want_artist, cand_artist);
    let want_parts = split_multi_artists(want_artist);
    let cand_parts = split_multi_artists(cand_artist);
    for wp in &want_parts {
        best = best.max(artist_similarity_single(wp, cand_artist));
        for cp in &cand_parts {
            best = best.max(artist_similarity_single(wp, cp));
        }
    }
    for cp in &cand_parts {
        best = best.max(artist_similarity_single(want_artist, cp));
    }
    best
}

fn artist_matches_any(want_artists: &[String], cand_artist: &str, min_sim: f64) -> Option<f64> {
    want_artists
        .iter()
        .filter_map(|wa| {
            let s = artist_similarity(wa, cand_artist);
            (s >= min_sim).then_some(s)
        })
        .reduce(f64::max)
}

/// Extracts candidate artist names from `publisher_metadata`, title prefix, description,
/// `tag_list`, track/user permalinks, and uploader display name.
/// For likely reupload channels (e.g. `Painhub`, `SOURCE MUSIC`, `Русская Рэп-Сцена`),
/// real-artist hints extracted from metadata are prioritized ahead of the uploader channel name.
pub fn extract_track_artists(track: &Track, parsed: &ParsedTrackQuery) -> Vec<String> {
    let mut artists = Vec::new();
    let push_unique = |artists: &mut Vec<String>, raw: &str| {
        let cleaned = strip_feat_and_prod(
            raw.trim()
                .trim_start_matches('#')
                .trim_end_matches(" - Topic")
                .trim_end_matches("VEVO")
                .trim_matches(|c: char| matches!(c, '@' | '"' | '\'' | ',' | ';' | ':') || c.is_whitespace()),
        );
        if cleaned.chars().count() < 2 || cleaned.eq_ignore_ascii_case("soundcloud user") {
            return;
        }
        let key = normalize_tokens(&cleaned).join(" ");
        if !key.is_empty()
            && !artists
                .iter()
                .any(|existing: &String| normalize_tokens(existing).join(" ") == key)
        {
            artists.push(cleaned);
        }
    };

    // 1. Explicit title pattern (`Artist - Title`, `luvdakash, August - Расстояние`, `Title (by Artist)`)
    // MUST take strict priority over `uploader` (and any bogus uploader metadata)!
    if parsed.artist_from_title {
        for a in &parsed.artists {
            push_unique(&mut artists, a);
        }
        if artists.is_empty() {
            push_unique(&mut artists, &parsed.artist);
        }
        return artists;
    }

    // 2. Authoritative SoundCloud `publisher_metadata` (artist / writer_composer)
    if let Some(ref pm) = track.publisher_metadata {
        if let Some(ref a) = pm.artist
            && !is_likely_reuploader(a)
        {
            for part in split_multi_artists(a) {
                push_unique(&mut artists, &part);
            }
        }
        if let Some(ref w) = pm.writer_composer
            && !is_likely_reuploader(w)
            && !w.contains(',')
        {
            push_unique(&mut artists, w);
        }
    }

    let uploader_is_reupload = is_likely_reuploader(track.user.display_name())
        || is_likely_reuploader(&track.user.username);
    let title_toks = normalize_tokens(&parsed.title);

    // 3. Extract `#Hashtag` artist hints directly inside raw title (e.g. `На мазе #Платина`)
    if let Some(hash_pos) = track.title.find('#') {
        for tok in track.title[hash_pos..].split_whitespace() {
            if let Some(tag) = tok.strip_prefix('#') {
                let clean = tag.trim_matches(|c: char| !c.is_alphanumeric() && c != '_' && c != '-');
                if !is_noise_tag(clean)
                    && strict_token_similarity(&title_toks, &normalize_tokens(clean)) < 0.80
                    && clean.chars().count() <= 36
                {
                    push_unique(&mut artists, clean);
                }
            }
        }
    }

    // 4. Description hints (`Artist:`, `Исполнитель:`, `Artist - Title`, `#Artist`)
    let scan_metadata = uploader_is_reupload || artists.is_empty();
    if scan_metadata {
        if let Some(ref desc) = track.description {
            for line in desc.lines().take(25) {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let low = trimmed.to_lowercase();
                for prefix in [
                    "artist:",
                    "исполнитель:",
                    "артист:",
                    "author:",
                    "автор:",
                    "original:",
                    "orig:",
                    "credits:",
                    "art:",
                    "by:",
                    "track by ",
                    "song by ",
                    "трек от ",
                ] {
                    if let Some(idx) = low.find(prefix)
                        && trimmed.is_char_boundary(idx + prefix.len())
                    {
                        let cand = trimmed[idx + prefix.len()..]
                            .split(['\n', '|', '/', ';'])
                            .next()
                            .unwrap_or("")
                            .trim();
                        if !cand.is_empty()
                            && !is_likely_reuploader(cand)
                            && cand.chars().count() <= 48
                        {
                            push_unique(&mut artists, cand);
                        }
                    }
                }
                for sep in [" - ", " — ", " – "] {
                    if let Some((left, right)) = trimmed.split_once(sep) {
                        let r_toks = normalize_tokens(right);
                        if !title_toks.is_empty()
                            && strict_token_similarity(&title_toks, &r_toks) >= 0.80
                            && !is_likely_reuploader(left)
                            && left.trim().chars().count() <= 48
                        {
                            push_unique(&mut artists, left);
                        }
                    }
                }
                if uploader_is_reupload {
                    for tok in trimmed.split_whitespace() {
                        if let Some(tag) = tok.strip_prefix('#') {
                            let clean = tag.trim_matches(|c: char| !c.is_alphanumeric() && c != '_' && c != '-');
                            if !is_noise_tag(clean)
                                && strict_token_similarity(&title_toks, &normalize_tokens(clean)) < 0.80
                                && clean.chars().count() <= 32
                            {
                                push_unique(&mut artists, clean);
                            }
                        }
                    }
                }
            }
        }

        // 5. `tag_list` (quoted tags + unquoted tags for likely reuploaders)
        if let Some(ref tags) = track.tag_list {
            for hint in extract_quoted_tag_hints(tags) {
                if !is_noise_tag(&hint)
                    && strict_token_similarity(&title_toks, &normalize_tokens(&hint)) < 0.80
                    && hint.chars().count() <= 36
                {
                    push_unique(&mut artists, &hint);
                }
            }
            if uploader_is_reupload {
                let without_quotes = strip_quoted_segments(tags);
                for tok in without_quotes.split_whitespace() {
                    let clean = tok.trim_matches(|c: char| matches!(c, '#' | ',' | ';'));
                    if !is_noise_tag(clean)
                        && strict_token_similarity(&title_toks, &normalize_tokens(clean)) < 0.80
                        && clean.chars().count() <= 32
                    {
                        push_unique(&mut artists, clean);
                    }
                }
            }
        }

        // 6. Track permalink slug hint (e.g. `platina-na-maze` when uploader is a reuploader)
        if uploader_is_reupload
            && let Some(slug) = track
                .permalink
                .as_deref()
                .or_else(|| {
                    track
                        .permalink_url
                        .as_deref()
                        .and_then(|u| u.split('?').next()?.trim_end_matches('/').rsplit('/').next())
                })
        {
            let slug_spaced = slug.replace(['-', '_'], " ");
            let slug_toks = normalize_tokens(&slug_spaced);
            if !title_toks.is_empty() && slug_toks.len() > title_toks.len() {
                let residual: Vec<String> = slug_toks
                    .into_iter()
                    .filter(|t| !title_toks.contains(t) && !is_noise_tag(t))
                    .collect();
                if (1..=3).contains(&residual.len()) {
                    let cand = residual.join(" ");
                    if !is_likely_reuploader(&cand) && cand.chars().count() >= 3 {
                        push_unique(&mut artists, &cand);
                    }
                }
            }
        }
    }

    // 7. Uploader display name / username / user permalink slug
    // For reuploaders where we ALREADY found metadata artist hint(s), keep the uploader at the END
    // (lower priority) so Stage 1 searches the real artist first.
    push_unique(&mut artists, track.user.display_name());
    push_unique(&mut artists, &track.user.username);
    if let Some(ref full_name) = track.user.full_name {
        push_unique(&mut artists, full_name);
    }
    if let Some(ref permalink) = track.user.permalink_url {
        // User profile slug (ignore track URLs which have >= 2 path segments)
        let trimmed = permalink.split('?').next().unwrap_or(permalink).trim_end_matches('/');
        let path_part = trimmed
            .strip_prefix("https://soundcloud.com/")
            .or_else(|| trimmed.strip_prefix("http://soundcloud.com/"))
            .unwrap_or(trimmed);
        if !path_part.contains('/') && !path_part.is_empty() && !path_part.contains('.') {
            let spaced = path_part.replace(['-', '_'], " ");
            push_unique(&mut artists, &spaced);
            push_unique(&mut artists, path_part);
        }
    }

    artists
}

fn strip_quoted_segments(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_quotes = false;
    for ch in s.chars() {
        if ch == '"' {
            in_quotes = !in_quotes;
            out.push(' ');
        } else if !in_quotes {
            out.push(ch);
        }
    }
    out
}

fn extract_quoted_tag_hints(tag_list: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = tag_list;
    while let Some(open) = rest.find('"') {
        let after = &rest[open + 1..];
        let Some(close) = after.find('"') else {
            break;
        };
        let tag = after[..close].trim();
        if tag.chars().count() >= 2 {
            out.push(tag.to_string());
        }
        rest = &after[close + 1..];
    }
    out
}

/// Strict guard preventing wrong songs from EVER being accepted!
fn is_verified_song_match(
    want_artist: &str,
    want_title: &str,
    cand_artist: &str,
    cand_title: &str,
    artist_is_strict: bool,
) -> Option<f64> {
    let wt = normalize_tokens(want_title);
    let ct = normalize_tokens(cand_title);
    let title_sim = strict_token_similarity(&wt, &ct);
    if title_sim < 0.62 {
        return None;
    }

    let wa = normalize_artist_tokens(want_artist);
    let ca = normalize_artist_tokens(cand_artist);
    let artist_sim = if wa.is_empty() || ca.is_empty() {
        0.0
    } else {
        artist_similarity(want_artist, cand_artist)
    };

    if artist_is_strict && !wa.is_empty() {
        // Explicit "Artist - Title" or "Title by Artist": ALWAYS require artist match!
        // Never accept a completely different artist purely because the title matched.
        if artist_sim < 0.45 {
            return None;
        }
    } else if !wa.is_empty() {
        // Artist extracted from uploader / username / slug: NEVER accept an unrelated artist
        // purely because a short 1-3 word title matched (e.g. "До утра" or "Детка, прости")!
        if artist_sim < 0.40 {
            return None;
        }
    } else if wt.len() <= 2 && title_sim < 0.95 {
        return None;
    }

    Some(title_sim * 0.62 + artist_sim * 0.38)
}

fn is_verified_song_match_allow_swap(
    want_artist: &str,
    want_title: &str,
    cand_artist: &str,
    cand_title: &str,
    artist_is_strict: bool,
    allow_swap: bool,
) -> Option<f64> {
    let direct =
        is_verified_song_match(want_artist, want_title, cand_artist, cand_title, artist_is_strict);
    if !allow_swap || want_artist.trim().is_empty() || want_title.trim().is_empty() {
        return direct;
    }
    let swapped =
        is_verified_song_match(want_title, want_artist, cand_artist, cand_title, artist_is_strict);
    match (direct, swapped) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    }
}

fn is_verified_song_match_any(
    want_artists: &[String],
    want_title: &str,
    cand_artist: &str,
    cand_title: &str,
    artist_is_strict: bool,
) -> Option<f64> {
    if want_artists.is_empty() {
        return is_verified_song_match("", want_title, cand_artist, cand_title, false);
    }
    want_artists
        .iter()
        .filter_map(|a| is_verified_song_match(a, want_title, cand_artist, cand_title, artist_is_strict))
        .reduce(f64::max)
}

fn is_verified_song_match_any_allow_swap(
    want_artists: &[String],
    want_title: &str,
    cand_artist: &str,
    cand_title: &str,
    artist_is_strict: bool,
    allow_swap: bool,
) -> Option<f64> {
    let direct = is_verified_song_match_any(
        want_artists,
        want_title,
        cand_artist,
        cand_title,
        artist_is_strict,
    );
    if !allow_swap || want_artists.is_empty() || want_title.trim().is_empty() {
        return direct;
    }
    let swapped = want_artists
        .iter()
        .filter_map(|a| {
            is_verified_song_match(want_title, a, cand_artist, cand_title, artist_is_strict)
        })
        .reduce(f64::max);
    match (direct, swapped) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    }
}

#[derive(Debug, Clone, Deserialize)]
struct LrcLibResponse {
    #[serde(rename = "trackName")]
    track_name: Option<String>,
    #[serde(rename = "artistName")]
    artist_name: Option<String>,
    duration: Option<f64>,
    #[serde(rename = "hasWordSync", default)]
    has_word_sync: bool,
    #[serde(rename = "plainLyrics")]
    plain_lyrics: Option<String>,
    #[serde(rename = "syncedLyrics")]
    synced_lyrics: Option<String>,
    #[serde(default)]
    lyricsfile: Option<String>,
}

/// Returns `true` only for variants that actually change playback speed/tempo.
/// `Remix`, `Reverb`, and `BassBoosted` must NOT trigger blind duration-ratio warping!
#[inline]
fn is_speed_variant(v: TrackVariant) -> bool {
    matches!(
        v,
        TrackVariant::SpeedUp | TrackVariant::Slowed | TrackVariant::Nightcore
    )
}

/// Parses LRCLIB `lyricsfile` (YAML-like string) to extract exact `start_ms`, `end_ms`,
/// and real word-level `words[].start_ms` timestamps when present.
fn parse_lrclib_lyricsfile(raw: &str) -> Vec<LyricLine> {
    let mut lines: Vec<LyricLine> = Vec::new();
    let mut in_lines = false;
    let mut in_words = false;
    let mut cur_text: Option<String> = None;
    let mut cur_start: Option<f64> = None;
    let mut cur_end: Option<f64> = None;
    let mut cur_words: Vec<(String, f64)> = Vec::new();
    let mut pending_word_text: Option<String> = None;

    let strip_yaml_str = |s: &str| -> String {
        let t = s.trim();
        if let Some(inner) = t.strip_prefix('\'').and_then(|x| x.strip_suffix('\'')) {
            return inner.replace("''", "'");
        }
        if let Some(inner) = t.strip_prefix('"').and_then(|x| x.strip_suffix('"')) {
            return inner.replace("\\\"", "\"").replace("\\\\", "\\");
        }
        t.to_string()
    };

    let flush_line = |out: &mut Vec<LyricLine>,
                      text: &mut Option<String>,
                      start: &mut Option<f64>,
                      end: &mut Option<f64>,
                      words: &mut Vec<(String, f64)>| {
        let Some(st) = start.take() else {
            *text = None;
            *end = None;
            words.clear();
            return;
        };
        let end_opt = end.take().filter(|e| *e > st + 0.05);
        let raw_text = text.take().unwrap_or_default();
        let trimmed = raw_text.trim();
        if trimmed.is_empty() {
            words.clear();
            return;
        }
        let mut parsed_words: Vec<LyricWord> = Vec::new();
        let raw_words: Vec<(String, f64)> = std::mem::take(words);
        for (i, (wt, ws)) in raw_words.iter().enumerate() {
            let wt_trim = wt.trim();
            if wt_trim.is_empty() {
                continue;
            }
            let w_end = raw_words
                .get(i + 1)
                .map(|(_, ns)| *ns)
                .or(end_opt)
                .unwrap_or(ws + (wt_trim.chars().count() as f64 * 0.085).clamp(0.16, 0.85))
                .max(ws + 0.08);
            parsed_words.push(LyricWord {
                start_secs: *ws,
                end_secs: w_end,
                text: wt_trim.to_string(),
            });
        }
        // Only keep word timings if they match the whitespace token count cleanly.
        let tok_count = trimmed.split_whitespace().count();
        if parsed_words.len() != tok_count {
            parsed_words.clear();
        }
        out.push(LyricLine {
            time_secs: st,
            end_secs: end_opt,
            text: trimmed.to_string(),
            words: parsed_words,
            section: None,
        });
    };

    for raw_line in raw.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let indent = raw_line.len() - raw_line.trim_start().len();
        if trimmed == "lines:" && indent == 0 {
            in_lines = true;
            in_words = false;
            continue;
        }
        if !in_lines {
            continue;
        }
        if indent == 0 && !trimmed.starts_with('-') {
            break;
        }
        if indent <= 1 && let Some(rest) = trimmed.strip_prefix("- ") {
            if let Some(wt) = pending_word_text.take() {
                let _ = wt;
            }
            flush_line(&mut lines, &mut cur_text, &mut cur_start, &mut cur_end, &mut cur_words);
            in_words = false;
            if let Some(val) = rest.strip_prefix("text:") {
                cur_text = Some(strip_yaml_str(val));
            }
            continue;
        }
        if indent <= 4 && trimmed == "words:" {
            in_words = true;
            pending_word_text = None;
            continue;
        }
        if in_words && indent >= 2 {
            if let Some(rest) = trimmed.strip_prefix("- ") {
                if let Some(val) = rest.strip_prefix("text:") {
                    pending_word_text = Some(strip_yaml_str(val));
                }
                continue;
            }
            if let Some(val) = trimmed.strip_prefix("text:") {
                pending_word_text = Some(strip_yaml_str(val));
                continue;
            }
            if let Some(val) = trimmed.strip_prefix("start_ms:")
                && let Ok(ms) = val.trim().parse::<f64>()
                && ms >= 0.0
                && let Some(wt) = pending_word_text.take()
            {
                cur_words.push((wt, ms / 1000.0));
                continue;
            }
        }
        if !in_words {
            if let Some(val) = trimmed.strip_prefix("text:") {
                cur_text = Some(strip_yaml_str(val));
            } else if let Some(val) = trimmed.strip_prefix("start_ms:")
                && let Ok(ms) = val.trim().parse::<f64>()
                && ms >= 0.0
            {
                cur_start = Some(ms / 1000.0);
            } else if let Some(val) = trimmed.strip_prefix("end_ms:")
                && let Ok(ms) = val.trim().parse::<f64>()
                && ms >= 0.0
            {
                cur_end = Some(ms / 1000.0);
            }
        }
    }
    flush_line(&mut lines, &mut cur_text, &mut cur_start, &mut cur_end, &mut cur_words);
    lines
}

/// Computes a content + timing fingerprint so identical synced LRCs collapse into one entry,
/// while genuinely differently-timed versions (e.g. 4.5s vs 17.0s start) remain distinct alternatives.
fn synced_candidate_fingerprint(lines: &[LyricLine]) -> String {
    if lines.is_empty() {
        return "empty".to_string();
    }
    let n = lines.len();
    let sample_count = n.min(8);
    let mut parts = Vec::with_capacity(sample_count + 2);
    parts.push(format!("n{n}"));
    for s in 0..sample_count {
        let idx = if sample_count == 1 {
            0
        } else {
            s * (n - 1) / (sample_count - 1)
        };
        let l = &lines[idx];
        let bucket = (l.time_secs * 4.0).round() as i64; // 0.25s buckets
        let text_sig: String = l
            .text
            .to_lowercase()
            .chars()
            .filter(|c| c.is_alphanumeric())
            .take(10)
            .collect();
        parts.push(format!("{bucket}:{text_sig}"));
    }
    parts.join("|")
}

/// Detects obviously broken/sloppy LRC timings (packed bursts, many 0.00s lines, or extreme gaps).
fn timing_quality_adjustment(lines: &[LyricLine]) -> i32 {
    if lines.len() < 4 {
        return 0;
    }
    let mut adj = 0i32;
    let zeros = lines.iter().filter(|l| l.time_secs < 0.05).count();
    if zeros >= 3 {
        adj -= 90;
    }
    let mut packed = 0usize;
    for pair in lines.windows(2) {
        if (pair[1].time_secs - pair[0].time_secs).abs() < 0.08 {
            packed += 1;
        }
    }
    if packed >= 4 {
        adj -= (packed.min(12) as i32) * 12;
    }
    let has_words = lines.iter().any(|l| !l.words.is_empty());
    if has_words {
        adj += 75;
    }
    adj
}

/// Median absolute timestamp difference (seconds) between two synced lyric candidates
/// on lines sampled across the track (matching by normalized text when possible, else index).
fn candidate_timing_median_diff(a: &[LyricLine], b: &[LyricLine]) -> Option<f64> {
    if a.len() < 4 || b.len() < 4 {
        return None;
    }
    let norm = |s: &str| -> String {
        s.to_lowercase()
            .replace('ё', "е")
            .chars()
            .filter(|c| c.is_alphanumeric())
            .collect()
    };
    let mut diffs: Vec<f64> = Vec::new();
    let sample_n = a.len().min(12);
    let b_keys: Vec<String> = b.iter().map(|l| norm(&l.text)).collect();
    for s in 0..sample_n {
        let idx = if sample_n == 1 {
            0
        } else {
            s * (a.len() - 1) / (sample_n - 1)
        };
        let key = norm(&a[idx].text);
        if key.chars().count() < 4 {
            continue;
        }
        // Look near the proportional position in `b` so repeated choruses match their own occurrence.
        let est = (idx * b.len()) / a.len().max(1);
        let lo = est.saturating_sub(6);
        let hi = (est + 7).min(b.len());
        if let Some((bi, _)) = b_keys
            .iter()
            .enumerate()
            .take(hi)
            .skip(lo)
            .find(|(_, bk)| bk.as_str() == key.as_str())
        {
            diffs.push((a[idx].time_secs - b[bi].time_secs).abs());
        }
    }
    if diffs.len() < 3 {
        return None;
    }
    diffs.sort_by(|x, y| x.partial_cmp(y).unwrap_or(std::cmp::Ordering::Equal));
    Some(diffs[diffs.len() / 2])
}

/// Deduplicates synced candidates with near-identical content & timestamps (keeping highest score)
/// and awards a consensus bonus when multiple independent same-duration candidates agree within `±0.65s`.
fn dedup_and_apply_consensus(scored: &mut Vec<(i32, LyricCandidate)>) {
    // Sort by base score first so dedup keeps the highest-scoring / word-synced copy.
    scored.sort_by_key(|a| std::cmp::Reverse(a.0));

    let mut seen_fp: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut kept: Vec<(i32, LyricCandidate)> = Vec::with_capacity(scored.len());
    for (sc, cand) in scored.drain(..) {
        if !cand.synced.is_empty() {
            let fp = synced_candidate_fingerprint(&cand.synced);
            if !seen_fp.insert(fp) {
                continue;
            }
        }
        kept.push((sc, cand));
    }

    // Apply consensus bonus across distinct synced candidates (only when >= 2 agree).
    let synced_indices: Vec<usize> = kept
        .iter()
        .enumerate()
        .filter(|(_, (_, c))| c.synced.len() >= 4)
        .map(|(i, _)| i)
        .collect();
    if synced_indices.len() >= 2 {
        let mut bonuses = vec![0i32; kept.len()];
        for &i in &synced_indices {
            let mut agrees = 0i32;
            for &j in &synced_indices {
                if i == j {
                    continue;
                }
                if let (Some(di), Some(dj)) = (kept[i].1.duration_secs, kept[j].1.duration_secs)
                    && (di - dj).abs() > 6.0
                {
                    continue;
                }
                if let Some(med) =
                    candidate_timing_median_diff(&kept[i].1.synced, &kept[j].1.synced)
                    && med <= 0.65
                {
                    agrees += 1;
                }
            }
            if agrees > 0 {
                bonuses[i] = (agrees * 65).min(195);
            }
        }
        for (i, bonus) in bonuses.into_iter().enumerate() {
            if bonus > 0 {
                kept[i].0 += bonus;
            }
        }
    }

    kept.sort_by_key(|a| std::cmp::Reverse(a.0));
    *scored = kept;
}

/// Identifies the canonical original song via iTunes + Deezer **in parallel** (`2.4s` cap) for instant speed!
pub async fn identify_track(
    net: &Arc<NetClient>,
    track: &Track,
    override_query: Option<&str>,
) -> Option<TrackIdentification> {
    let (parsed, want_artists) = match override_query {
        Some(ov) if !ov.trim().is_empty() => {
            let p = parse_and_clean_track(ov, "");
            let a = if !p.artists.is_empty() {
                p.artists.clone()
            } else if p.artist.is_empty() {
                Vec::new()
            } else {
                vec![p.artist.clone()]
            };
            (p, a)
        }
        _ => {
            let p = parse_and_clean_track(&track.title, track.user.display_name());
            let a = extract_track_artists(track, &p);
            (p, a)
        }
    };
    let track_dur_secs = (track.duration_ms() as f64 / 1000.0).max(1.0);
    let q_artist = if want_artists.len() > 1 {
        want_artists[0].as_str()
    } else {
        parsed.artist.as_str()
    };
    let primary_q = if q_artist.is_empty() {
        parsed.title.clone()
    } else {
        format!("{q_artist} {}", parsed.title)
    };
    if primary_q.trim().is_empty() {
        return None;
    }

    let itunes_url = format!(
        "https://itunes.apple.com/search?media=music&entity=song&limit=6&term={}",
        url_encode(&primary_q)
    );
    let deezer_url = format!(
        "https://api.deezer.com/search?limit=6&q={}",
        url_encode(&primary_q)
    );

    let (it_res, dz_res) = tokio::join!(
        tokio::time::timeout(
            std::time::Duration::from_millis(2400),
            net.get_bytes(&itunes_url, &[("Accept", "application/json")])
        ),
        tokio::time::timeout(
            std::time::Duration::from_millis(2400),
            net.get_bytes(&deezer_url, &[("Accept", "application/json")])
        ),
    );

    if let Ok(Ok(resp)) = it_res
        && resp.status.is_success()
        && let Ok(val) = resp.json::<Value>()
        && let Some(results) = val.get("results").and_then(|r| r.as_array())
        && let Some(best) = pick_best_itunes_match(results, &parsed, &want_artists, track_dur_secs)
    {
        let orig_dur = best
            .get("trackTimeMillis")
            .and_then(|v| v.as_f64())
            .map(|ms| ms / 1000.0);
        let speed_ratio = compute_speed_ratio(
            orig_dur,
            track_dur_secs,
            parsed.variant,
            parsed.explicit_speed,
        );
        let variant = infer_variant_from_ratio(parsed.variant, speed_ratio);
        let year = best
            .get("releaseDate")
            .and_then(|v| v.as_str())
            .and_then(|s| s.get(0..4))
            .map(|s| s.to_string());
        return Some(TrackIdentification {
            original_artist: best
                .get("artistName")
                .and_then(|v| v.as_str())
                .unwrap_or(&parsed.artist)
                .to_string(),
            original_title: best
                .get("trackName")
                .and_then(|v| v.as_str())
                .unwrap_or(&parsed.title)
                .to_string(),
            album: best
                .get("collectionName")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string()),
            release_year: year,
            original_duration_secs: orig_dur,
            variant,
            speed_ratio,
            source: "iTunes Match".to_string(),
            artwork_url: best
                .get("artworkUrl100")
                .and_then(|v| v.as_str())
                .map(|s| s.replace("100x100bb", "500x500bb")),
        });
    }

    if let Ok(Ok(resp)) = dz_res
        && resp.status.is_success()
        && let Ok(val) = resp.json::<Value>()
        && let Some(items) = val.get("data").and_then(|d| d.as_array())
        && let Some(best) = pick_best_deezer_match(items, &parsed, &want_artists, track_dur_secs)
    {
        let orig_artist = best
            .get("artist")
            .and_then(|a| a.get("name"))
            .and_then(|v| v.as_str())
            .unwrap_or(&parsed.artist)
            .to_string();
        let orig_title = best
            .get("title")
            .and_then(|v| v.as_str())
            .unwrap_or(&parsed.title)
            .to_string();
        let orig_dur = best.get("duration").and_then(|v| v.as_f64());
        let speed_ratio = compute_speed_ratio(
            orig_dur,
            track_dur_secs,
            parsed.variant,
            parsed.explicit_speed,
        );
        let variant = infer_variant_from_ratio(parsed.variant, speed_ratio);
        return Some(TrackIdentification {
            original_artist: orig_artist,
            original_title: orig_title,
            album: best
                .get("album")
                .and_then(|a| a.get("title"))
                .and_then(|v| v.as_str())
                .map(|s| s.to_string()),
            release_year: None,
            original_duration_secs: orig_dur,
            variant,
            speed_ratio,
            source: "Deezer Match".to_string(),
            artwork_url: best
                .get("album")
                .and_then(|a| a.get("cover_medium"))
                .and_then(|v| v.as_str())
                .map(|s| s.to_string()),
        });
    }

    if !parsed.title.is_empty() {
        Some(TrackIdentification {
            original_artist: parsed.artist,
            original_title: parsed.title,
            album: None,
            release_year: None,
            original_duration_secs: None,
            variant: parsed.variant,
            speed_ratio: parsed.explicit_speed.unwrap_or(match parsed.variant {
                TrackVariant::SpeedUp | TrackVariant::Nightcore => 1.20,
                TrackVariant::Slowed => 0.85,
                _ => 1.0,
            }),
            source: "Smart Parser".to_string(),
            artwork_url: None,
        })
    } else {
        None
    }
}

fn pick_best_itunes_match<'a>(
    results: &'a [Value],
    parsed: &ParsedTrackQuery,
    want_artists: &[String],
    track_dur_secs: f64,
) -> Option<&'a Value> {
    results
        .iter()
        .filter_map(|item| {
            let t = item.get("trackName").and_then(|v| v.as_str()).unwrap_or("");
            let a = item
                .get("artistName")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let sim = is_verified_song_match_any_allow_swap(
                want_artists,
                &parsed.title,
                a,
                t,
                parsed.artist_from_title,
                parsed.artist_from_title,
            )?;
            let dur = item
                .get("trackTimeMillis")
                .and_then(|v| v.as_f64())
                .map(|ms| ms / 1000.0)
                .unwrap_or(track_dur_secs);
            let dur_bonus = if (dur - track_dur_secs).abs() <= 6.0 {
                0.18
            } else {
                0.0
            };
            let clean_bonus =
                if !t.to_lowercase().contains("sped up") && !t.to_lowercase().contains("slowed") {
                    0.06
                } else {
                    0.0
                };
            Some((item, ((sim + dur_bonus + clean_bonus) * 1000.0) as i32))
        })
        .max_by_key(|(_, sc)| *sc)
        .map(|(item, _)| item)
}

fn pick_best_deezer_match<'a>(
    items: &'a [Value],
    parsed: &ParsedTrackQuery,
    want_artists: &[String],
    track_dur_secs: f64,
) -> Option<&'a Value> {
    items
        .iter()
        .filter_map(|item| {
            let t = item.get("title").and_then(|v| v.as_str()).unwrap_or("");
            let a = item
                .get("artist")
                .and_then(|ar| ar.get("name"))
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let sim = is_verified_song_match_any_allow_swap(
                want_artists,
                &parsed.title,
                a,
                t,
                parsed.artist_from_title,
                parsed.artist_from_title,
            )?;
            let dur = item
                .get("duration")
                .and_then(|v| v.as_f64())
                .unwrap_or(track_dur_secs);
            let dur_bonus = if (dur - track_dur_secs).abs() <= 6.0 {
                0.18
            } else {
                0.0
            };
            Some((item, ((sim + dur_bonus) * 1000.0) as i32))
        })
        .max_by_key(|(_, sc)| *sc)
        .map(|(item, _)| item)
}

fn compute_speed_ratio(
    orig_dur: Option<f64>,
    track_dur: f64,
    variant: TrackVariant,
    explicit_speed: Option<f64>,
) -> f64 {
    if let Some(exp) = explicit_speed {
        return exp;
    }
    if let Some(orig) = orig_dur
        && orig > 25.0
        && track_dur > 15.0
    {
        let r = orig / track_dur;
        if is_speed_variant(variant) && (0.62..=1.60).contains(&r) {
            return r;
        }
        // Only auto-infer unlabeled SpeedUp/Slowed if ratio hits classic unmistakable bands
        if variant == TrackVariant::Original
            && ((1.19..=1.36).contains(&r) || (0.74..=0.84).contains(&r))
        {
            return r;
        }
    }
    match variant {
        TrackVariant::SpeedUp | TrackVariant::Nightcore => 1.20,
        TrackVariant::Slowed => 0.85,
        _ => 1.0,
    }
}

fn infer_variant_from_ratio(parsed: TrackVariant, ratio: f64) -> TrackVariant {
    if parsed != TrackVariant::Original {
        return parsed;
    }
    if ratio >= 1.15 {
        TrackVariant::SpeedUp
    } else if ratio <= 0.87 {
        TrackVariant::Slowed
    } else {
        TrackVariant::Original
    }
}

/// Persists updated per-track user offset (`offset_secs`) to SQLite cache and KV offset store.
pub fn save_lyrics_offset(storage: &Arc<Storage>, lyrics: &TrackLyrics) {
    let offset_ms = (lyrics.offset_secs * 1000.0).round() as i64;
    let _ = storage.set_lyrics_offset_ms(lyrics.track_id, offset_ms);
    cache_lyrics(storage, lyrics.track_id, lyrics);
}

/// Scores a Stage 2 (strictly title-only) candidate primarily by:
/// 1. Track duration match (±3–5s strongest signal; sharply penalizes >10s, rejects wild mismatches)
/// 2. Exact normalized title match & synced lyrics availability
/// 3. Script/language consistency (e.g. Cyrillic title strongly prefers Cyrillic match over Latin homographs)
pub fn score_title_only_candidate(
    want_title: &str,
    cand_title: &str,
    cand_artist: &str,
    track_dur_secs: f64,
    cand_dur_secs: Option<f64>,
    has_synced: bool,
    is_tempo_modified: bool,
) -> Option<i32> {
    let want_compact = normalize_text_compact(want_title);
    let cand_compact = normalize_text_compact(cand_title);
    if want_compact.is_empty() || cand_compact.is_empty() {
        return None;
    }

    let exact_title = want_compact == cand_compact;
    let title_sim = if exact_title {
        1.0
    } else {
        fuzzy_field_similarity(want_title, cand_title)
    };
    if title_sim < 0.78 {
        return None;
    }

    let (want_cyr, want_lat) = detect_script_profile(want_title);
    let (cand_t_cyr, cand_t_lat) = detect_script_profile(cand_title);
    let (cand_a_cyr, _) = detect_script_profile(cand_artist);
    let cand_has_cyr = cand_t_cyr || cand_a_cyr;

    let mut script_score: i32 = 0;
    if want_cyr {
        if cand_has_cyr {
            script_score = 140;
        } else {
            // Reject unrelated Latin homographs unless duration matches almost identically!
            let close_dur = cand_dur_secs
                .is_some_and(|d| track_dur_secs > 1.0 && (d - track_dur_secs).abs() <= 3.0);
            if !close_dur {
                return None;
            }
            script_score = -320;
        }
    } else if want_lat {
        if cand_t_lat {
            script_score = 60;
        } else if cand_t_cyr {
            script_score = -160;
        }
    }

    let known_track_dur = track_dur_secs >= 30.0;
    let dur_score: i32 = match (known_track_dur, cand_dur_secs) {
        (true, Some(cd)) if cd > 1.0 => {
            let diff = (cd - track_dur_secs).abs();
            if !is_tempo_modified && diff > 25.0 {
                return None;
            }
            if diff <= 2.5 {
                460
            } else if diff <= 5.0 {
                340
            } else if diff <= 8.0 {
                180
            } else if diff <= 10.0 {
                40
            } else if is_tempo_modified {
                0
            } else {
                -(120 + ((diff - 10.0) * 18.0).min(450.0) as i32)
            }
        }
        _ => {
            // Without duration confirmation, require exact normalized title + script match.
            if !exact_title || (want_cyr && !cand_has_cyr) {
                return None;
            }
            0
        }
    };

    let title_score: i32 = if exact_title {
        260
    } else {
        (title_sim * 220.0) as i32
    };
    let sync_bonus: i32 = if has_synced {
        let dur_close = cand_dur_secs
            .is_some_and(|cd| known_track_dur && (cd - track_dur_secs).abs() <= 6.0);
        if dur_close { 180 } else { 60 }
    } else {
        0
    };

    let total = title_score + dur_score + script_score + sync_bonus;
    if total < 450 {
        None
    } else {
        Some(total)
    }
}

/// Scores LRCLIB items strictly by title + duration + script consistency (Stage 2 fallback).
fn score_lrclib_title_only(
    items: &[LrcLibResponse],
    want_title: &str,
    track_dur_secs: f64,
    is_tempo_modified: bool,
    seen: &mut std::collections::HashSet<String>,
) -> Vec<(i32, LyricCandidate)> {
    let mut out = Vec::new();
    for item in items {
        let has_sync = item
            .synced_lyrics
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty());
        let has_plain = item
            .plain_lyrics
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty());
        if !has_sync && !has_plain {
            continue;
        }
        let ca = item.artist_name.as_deref().unwrap_or("");
        let ct = item.track_name.as_deref().unwrap_or("");
        let Some(score) = score_title_only_candidate(
            want_title,
            ct,
            ca,
            track_dur_secs,
            item.duration,
            has_sync,
            is_tempo_modified,
        ) else {
            continue;
        };

        let mut synced = if item.has_word_sync
            && let Some(lf) = item.lyricsfile.as_deref()
        {
            let parsed_lf = parse_lrclib_lyricsfile(lf);
            if parsed_lf.len() >= 2 {
                parsed_lf
            } else {
                item.synced_lyrics
                    .as_deref()
                    .map(parse_lrc)
                    .unwrap_or_default()
            }
        } else {
            item.synced_lyrics
                .as_deref()
                .map(parse_lrc)
                .unwrap_or_default()
        };
        let mut time_scale = 1.0_f64;
        if let Some(orig_dur) = item.duration {
            time_scale = apply_tempo_scaling_if_needed(
                &mut synced,
                orig_dur,
                track_dur_secs,
                is_tempo_modified,
            );
        }
        if synced.is_empty() {
            let dedup_key = format!(
                "lrc_to|{}|{}|{}|false",
                ca.to_lowercase(),
                ct.to_lowercase(),
                item.duration.map(|d| d.round() as u64).unwrap_or(0),
            );
            if !seen.insert(dedup_key) {
                continue;
            }
        }
        let quality_adj = timing_quality_adjustment(&synced);
        let word_sync_bonus = if item.has_word_sync
            && synced.iter().any(|l| !l.words.is_empty())
        {
            45
        } else {
            0
        };
        let score = score + quality_adj + word_sync_bonus;
        let plain = item
            .plain_lyrics
            .clone()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());

        let dur_diff = item
            .duration
            .map(|d| (d - track_dur_secs).abs())
            .unwrap_or(99.0);
        let badge = if dur_diff <= 2.5 && !synced.is_empty() {
            "✓ точная длина".to_string()
        } else if dur_diff <= 5.0 && !synced.is_empty() {
            "✓ длина совпадает".to_string()
        } else if dur_diff <= 5.0 {
            "совпадение по длине".to_string()
        } else if !is_tempo_modified && item.duration.is_some() && dur_diff > 10.0 && !synced.is_empty()
        {
            format!("⚠ длина ±{}с", dur_diff.round() as u64)
        } else {
            "по названию".to_string()
        };
        let src = if (time_scale - 1.0).abs() > 0.04 {
            format!("LRCLIB (x{:.2})", 1.0 / time_scale)
        } else {
            "LRCLIB".to_string()
        };

        out.push((
            score,
            LyricCandidate {
                title: ct.to_string(),
                artist: ca.to_string(),
                source: src,
                duration_secs: item.duration,
                match_badge: badge,
                synced,
                plain,
                time_scale,
            },
        ));
    }
    out
}

/// Searches iTunes & Deezer strictly by title to identify the real artist behind a reupload
/// (ranked by duration match + exact title + script consistency).
async fn identify_artist_title_only(
    net: &Arc<NetClient>,
    want_title: &str,
    track_dur_secs: f64,
    is_tempo_modified: bool,
) -> Option<TrackIdentification> {
    let clean_t = normalize_text_compact(want_title);
    if clean_t.is_empty() {
        return None;
    }
    let itunes_url = format!(
        "https://itunes.apple.com/search?media=music&entity=song&limit=10&term={}",
        url_encode(&clean_t)
    );
    let deezer_url = format!(
        "https://api.deezer.com/search?limit=10&q={}",
        url_encode(&clean_t)
    );

    let (it_res, dz_res) = tokio::join!(
        tokio::time::timeout(
            std::time::Duration::from_millis(2400),
            net.get_bytes(&itunes_url, &[("Accept", "application/json")])
        ),
        tokio::time::timeout(
            std::time::Duration::from_millis(2400),
            net.get_bytes(&deezer_url, &[("Accept", "application/json")])
        ),
    );

    let mut best: Option<(i32, TrackIdentification)> = None;

    if let Ok(Ok(resp)) = it_res
        && resp.status.is_success()
        && let Ok(val) = resp.json::<Value>()
        && let Some(results) = val.get("results").and_then(|r| r.as_array())
    {
        for item in results {
            let ct = item.get("trackName").and_then(|v| v.as_str()).unwrap_or("");
            let ca = item.get("artistName").and_then(|v| v.as_str()).unwrap_or("");
            let orig_dur = item
                .get("trackTimeMillis")
                .and_then(|v| v.as_f64())
                .map(|ms| ms / 1000.0);
            if let Some(sc) = score_title_only_candidate(
                want_title,
                ct,
                ca,
                track_dur_secs,
                orig_dur,
                false,
                is_tempo_modified,
            ) && best.as_ref().is_none_or(|(b, _)| sc > *b)
            {
                let year = item
                    .get("releaseDate")
                    .and_then(|v| v.as_str())
                    .and_then(|s| s.get(0..4))
                    .map(|s| s.to_string());
                best = Some((
                    sc,
                    TrackIdentification {
                        original_artist: ca.to_string(),
                        original_title: ct.to_string(),
                        album: item
                            .get("collectionName")
                            .and_then(|v| v.as_str())
                            .map(|s| s.to_string()),
                        release_year: year,
                        original_duration_secs: orig_dur,
                        variant: TrackVariant::Original,
                        speed_ratio: 1.0,
                        source: "iTunes Title Match".to_string(),
                        artwork_url: item
                            .get("artworkUrl100")
                            .and_then(|v| v.as_str())
                            .map(|s| s.replace("100x100bb", "500x500bb")),
                    },
                ));
            }
        }
    }

    if let Ok(Ok(resp)) = dz_res
        && resp.status.is_success()
        && let Ok(val) = resp.json::<Value>()
        && let Some(items) = val.get("data").and_then(|d| d.as_array())
    {
        for item in items {
            let ct = item.get("title").and_then(|v| v.as_str()).unwrap_or("");
            let ca = item
                .get("artist")
                .and_then(|a| a.get("name"))
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let orig_dur = item.get("duration").and_then(|v| v.as_f64());
            if let Some(sc) = score_title_only_candidate(
                want_title,
                ct,
                ca,
                track_dur_secs,
                orig_dur,
                false,
                is_tempo_modified,
            ) && best.as_ref().is_none_or(|(b, _)| sc > *b)
            {
                best = Some((
                    sc,
                    TrackIdentification {
                        original_artist: ca.to_string(),
                        original_title: ct.to_string(),
                        album: item
                            .get("album")
                            .and_then(|a| a.get("title"))
                            .and_then(|v| v.as_str())
                            .map(|s| s.to_string()),
                        release_year: None,
                        original_duration_secs: orig_dur,
                        variant: TrackVariant::Original,
                        speed_ratio: 1.0,
                        source: "Deezer Title Match".to_string(),
                        artwork_url: item
                            .get("album")
                            .and_then(|a| a.get("cover_medium"))
                            .and_then(|v| v.as_str())
                            .map(|s| s.to_string()),
                    },
                ));
            }
        }
    }

    best.map(|(_, idf)| idf)
}

/// Pure LRCLIB candidate scorer with:
/// - Pass 1: strict matching (supporting swapped `(title, artist)` when `allow_swap` is true)
/// - Pass 2: fuzzy fallback pass (token overlap + normalized Levenshtein + combined string)
///   when strict matching yields 0 candidates.
///
/// Never discards valid matches solely due to duration mismatch; gives exact duration a high bonus
/// and longer duration diffs a mild ranking penalty.
#[allow(clippy::too_many_arguments)]
fn score_lrclib_candidates(
    items: Vec<LrcLibResponse>,
    check_artist: &str,
    check_title: &str,
    base_artist: &str,
    base_title: &str,
    want_artists: &[String],
    artist_is_strict: bool,
    allow_swap: bool,
    has_manual_override: bool,
    track_dur_secs: f64,
    is_tempo_modified: bool,
    seen: &mut std::collections::HashSet<String>,
) -> Vec<(i32, LyricCandidate)> {
    let mut build_cand = |item: &LrcLibResponse, sim: f64, fuzzy_fallback: bool| -> Option<(i32, LyricCandidate)> {
        let has_sync = item
            .synced_lyrics
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty());
        let has_plain = item
            .plain_lyrics
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty());
        if !has_sync && !has_plain {
            return None;
        }
        let ca = item.artist_name.as_deref().unwrap_or("");
        let ct = item.track_name.as_deref().unwrap_or("");
        let dur_diff = item
            .duration
            .map(|d| (d - track_dur_secs).abs())
            .unwrap_or(35.0);
        // Strongly prefer exact duration match (<= 2.5 s) so reuploads / sped-up / wrong edits
        // with shifted timing never silently win over an accurately timed LRC.
        let dur_score = if item.duration.is_some() && dur_diff <= 2.5 {
            320
        } else if item.duration.is_some() && dur_diff <= 5.0 {
            160
        } else if item.duration.is_some() && dur_diff <= 10.0 {
            if is_tempo_modified { 40 } else { -40 }
        } else if is_tempo_modified {
            20
        } else {
            -(220 + ((dur_diff - 10.0).min(30.0) * 8.0) as i32)
        };
        let sync_bonus = if has_sync {
            if item.duration.is_some() && dur_diff <= 5.0 {
                260
            } else if is_tempo_modified || item.duration.is_none() || dur_diff <= 10.0 {
                140
            } else {
                // Demote clearly mismatched synced LRC below accurate matches / plain text.
                -80
            }
        } else {
            0
        };
        let mut synced = if item.has_word_sync
            && let Some(lf) = item.lyricsfile.as_deref()
        {
            let parsed_lf = parse_lrclib_lyricsfile(lf);
            if parsed_lf.len() >= 2 {
                parsed_lf
            } else {
                item.synced_lyrics
                    .as_deref()
                    .map(parse_lrc)
                    .unwrap_or_default()
            }
        } else {
            item.synced_lyrics
                .as_deref()
                .map(parse_lrc)
                .unwrap_or_default()
        };
        let mut time_scale = 1.0_f64;
        if let Some(orig_dur) = item.duration {
            time_scale = apply_tempo_scaling_if_needed(
                &mut synced,
                orig_dur,
                track_dur_secs,
                is_tempo_modified,
            );
        }
        let plain = item
            .plain_lyrics
            .clone()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());

        let has_real_words = synced.iter().any(|l| !l.words.is_empty());
        let word_sync_bonus = if item.has_word_sync && has_real_words && dur_diff <= 5.0 {
            65
        } else if has_real_words {
            25
        } else {
            0
        };
        let quality_adj = timing_quality_adjustment(&synced);
        let fuzzy_penalty = if fuzzy_fallback { -45 } else { 0 };
        let total_score =
            (sim * 400.0) as i32 + sync_bonus + dur_score + fuzzy_penalty + quality_adj + word_sync_bonus;

        let badge = if has_real_words && item.duration.is_some() && dur_diff <= 5.0 {
            "✓ пословно".to_string()
        } else if item.duration.is_some() && dur_diff <= 2.5 && !synced.is_empty() {
            "✓ точная длина".to_string()
        } else if item.duration.is_some() && dur_diff <= 5.0 && !synced.is_empty() {
            "✓ длина совпадает".to_string()
        } else if (time_scale - 1.0).abs() > 0.04 {
            format!("темп x{:.2}", 1.0 / time_scale)
        } else if !is_tempo_modified && item.duration.is_some() && dur_diff > 10.0 && !synced.is_empty()
        {
            format!("⚠ длина ±{}с", dur_diff.round() as u64)
        } else if fuzzy_fallback {
            "похожее совпадение".to_string()
        } else if !synced.is_empty() {
            "синхр".to_string()
        } else {
            "без таймкодов".to_string()
        };

        let dedup_key = if synced.is_empty() {
            Some(format!(
                "lrc|{}|{}|{}|false",
                ca.to_lowercase(),
                ct.to_lowercase(),
                item.duration.map(|d| d.round() as u64).unwrap_or(0),
            ))
        } else {
            None
        };
        if let Some(k) = dedup_key
            && !seen.insert(k)
        {
            return None;
        }

        let src = if has_real_words {
            "LRCLIB Karaoke".to_string()
        } else if (time_scale - 1.0).abs() > 0.04 {
            format!("LRCLIB (x{:.2})", 1.0 / time_scale)
        } else {
            "LRCLIB".to_string()
        };
        Some((
            total_score,
            LyricCandidate {
                title: ct.to_string(),
                artist: ca.to_string(),
                source: src,
                duration_secs: item.duration,
                match_badge: badge,
                synced,
                plain,
                time_scale,
            },
        ))
    };

    // Pass 1: strict match (with swapped artist/title support when split_found == true)
    let mut strict_out = Vec::new();
    for item in &items {
        let ca = item.artist_name.as_deref().unwrap_or("");
        let ct = item.track_name.as_deref().unwrap_or("");
        let sim = if has_manual_override {
            strict_token_similarity(&normalize_tokens(check_title), &normalize_tokens(ct))
                .max(fuzzy_song_match(check_artist, check_title, ca, ct).unwrap_or(0.0))
                .max(0.65)
        } else {
            match is_verified_song_match_allow_swap(
                check_artist,
                check_title,
                ca,
                ct,
                artist_is_strict,
                allow_swap,
            )
            .or_else(|| {
                is_verified_song_match_any_allow_swap(
                    want_artists,
                    base_title,
                    ca,
                    ct,
                    artist_is_strict,
                    allow_swap,
                )
            }) {
                Some(s) => s,
                None => continue,
            }
        };
        if let Some(cand) = build_cand(item, sim, false) {
            strict_out.push(cand);
        }
    }
    if !strict_out.is_empty() || has_manual_override {
        return strict_out;
    }

    // Pass 2: fuzzy fallback pass when strict matching yielded 0 candidates
    // CRITICAL: When `want_artists` is non-empty (especially `artist_is_strict == true`),
    // NEVER allow a blind title-only match against a foreign artist!
    let mut fuzzy_out = Vec::new();
    for item in &items {
        let ca = item.artist_name.as_deref().unwrap_or("");
        let ct = item.track_name.as_deref().unwrap_or("");
        let mut best_sim: Option<f64> = None;
        if !want_artists.is_empty() {
            for wa in want_artists {
                if let Some(s) = fuzzy_song_match(wa, base_title, ca, ct) {
                    best_sim = Some(best_sim.map_or(s, |b| b.max(s)));
                }
                if allow_swap
                    && let Some(s) = fuzzy_song_match(base_title, wa, ca, ct)
                {
                    best_sim = Some(best_sim.map_or(s, |b| b.max(s)));
                }
            }
            if !check_artist.trim().is_empty()
                && (!artist_is_strict || artist_matches_any(want_artists, check_artist, 0.45).is_some())
                && let Some(s) = fuzzy_song_match(check_artist, check_title, ca, ct)
            {
                best_sim = Some(best_sim.map_or(s, |b| b.max(s)));
            }
            // Extra guard: confirm candidate artist truly matches at least one extracted artist
            // (directly or via swapped title when `allow_swap` is true).
            if best_sim.is_some() && artist_is_strict {
                let direct_ok = artist_matches_any(want_artists, ca, 0.45).is_some()
                    || want_artists
                        .iter()
                        .any(|wa| fuzzy_field_similarity(wa, ca) >= 0.65);
                let swap_ok = allow_swap
                    && (artist_similarity(base_title, ca) >= 0.45
                        || fuzzy_field_similarity(base_title, ca) >= 0.65);
                if !direct_ok && !swap_ok {
                    continue;
                }
            }
        } else if !artist_is_strict {
            best_sim = fuzzy_song_match(check_artist, check_title, ca, ct)
                .into_iter()
                .chain(fuzzy_song_match(base_artist, base_title, ca, ct))
                .reduce(f64::max);
        }
        if let Some(sim) = best_sim
            && let Some(cand) = build_cand(item, sim, true)
        {
            fuzzy_out.push(cand);
        }
    }
    fuzzy_out
}

/// Fast parallel Lyrics.ovh lookup (`https://api.lyrics.ovh/v1/{artist}/{title}`).
/// When `allow_swap` is true, concurrently probes `(title, artist)` as well.
async fn fetch_lyrics_ovh(
    net: &Arc<NetClient>,
    artist: &str,
    title: &str,
    allow_swap: bool,
) -> Option<(String, String, String)> {
    let a = artist.trim();
    let t = title.trim();
    if a.is_empty() || t.is_empty() {
        return None;
    }
    let fetch_pair = |pa: String, pt: String| {
        let net = Arc::clone(net);
        async move {
            let url = format!(
                "https://api.lyrics.ovh/v1/{}/{}",
                url_encode_path_segment(&pa),
                url_encode_path_segment(&pt)
            );
            let resp = net
                .get_bytes(&url, &[("Accept", "application/json")])
                .await
                .ok()?;
            if !resp.status.is_success() {
                return None;
            }
            let val: Value = resp.json().ok()?;
            let text = val.get("lyrics")?.as_str()?.trim().to_string();
            if text.len() > 24 {
                Some((pa, pt, text))
            } else {
                None
            }
        }
    };

    if allow_swap && !a.eq_ignore_ascii_case(t) {
        let (r1, r2) = tokio::join!(
            fetch_pair(a.to_string(), t.to_string()),
            fetch_pair(t.to_string(), a.to_string()),
        );
        r1.or(r2)
    } else {
        fetch_pair(a.to_string(), t.to_string()).await
    }
}

/// Fetches synced/plain lyrics with strict title+artist verification and fuzzy fallback:
/// Parallel race across iTunes/Deezer, LRCLIB (primary + title + swapped), NetEase, Genius, Lyrics.ovh.
pub async fn fetch_track_lyrics(
    net: &Arc<NetClient>,
    storage: &Arc<Storage>,
    track: &Track,
) -> TrackLyrics {
    fetch_track_lyrics_with_override(net, storage, track, None, false).await
}

pub async fn fetch_track_lyrics_with_override(
    net: &Arc<NetClient>,
    storage: &Arc<Storage>,
    track: &Track,
    custom_query: Option<&str>,
    force_refresh: bool,
) -> TrackLyrics {
    let stored_offset_ms = storage.get_lyrics_offset_ms(track.id);
    let prev_offset = stored_offset_ms as f64 / 1000.0;
    let has_manual_override = custom_query.is_some_and(|q| !q.trim().is_empty());
    let now_unix = chrono::Utc::now().timestamp();
    if let Some((raw, cached_at)) = storage.get_lyrics_cache_entry(track.id)
        && let Ok(mut cached) = serde_json::from_str::<TrackLyrics>(&raw)
        && should_use_cached_lyrics(&cached, cached_at, now_unix, force_refresh, has_manual_override)
    {
        if stored_offset_ms != 0 {
            cached.offset_secs = prev_offset;
        }
        return cached;
    }

    let parsed = parse_and_clean_track(&track.title, track.user.display_name());
    let track_dur_secs = (track.duration_ms() as f64 / 1000.0).max(1.0);

    let ov_parsed = custom_query
        .filter(|q| !q.trim().is_empty())
        .map(|ov| parse_and_clean_track(ov, ""));
    let want_artists: Vec<String> = if has_manual_override {
        ov_parsed
            .as_ref()
            .map(|p| {
                if !p.artists.is_empty() {
                    p.artists.clone()
                } else if p.artist.is_empty() {
                    Vec::new()
                } else {
                    vec![p.artist.clone()]
                }
            })
            .unwrap_or_default()
    } else {
        extract_track_artists(track, &parsed)
    };
    let base_artist = if has_manual_override {
        ov_parsed
            .as_ref()
            .map(|p| p.artist.clone())
            .unwrap_or_default()
    } else if parsed.artist_from_title {
        parsed.artist.clone()
    } else {
        // Prefer extracted real artist from metadata (`publisher_metadata` / `description` / `tag_list`)
        // over a reuploader channel name (e.g. `Painhub` -> `Платина`).
        want_artists
            .first()
            .cloned()
            .unwrap_or_else(|| parsed.artist.clone())
    };
    let base_title = ov_parsed
        .as_ref()
        .map(|p| p.title.clone())
        .unwrap_or_else(|| parsed.title.clone());
    let allow_swap = ov_parsed
        .as_ref()
        .map(|p| p.artist_from_title)
        .unwrap_or(parsed.artist_from_title);
    let artist_is_strict = allow_swap && !has_manual_override;
    let has_publisher_artist = !has_manual_override
        && track
            .publisher_metadata
            .as_ref()
            .and_then(|pm| pm.artist.as_deref())
            .is_some_and(|a| !a.trim().is_empty() && !is_likely_reuploader(a));
    let has_known_artist = artist_is_strict || has_publisher_artist;
    let primary_q = if base_artist.is_empty() {
        base_title.clone()
    } else {
        format!("{base_artist} {base_title}")
    };

    let is_tempo_modified_init =
        is_speed_variant(parsed.variant) || parsed.explicit_speed.is_some();

    let lrc_url_primary = format!("https://lrclib.net/api/search?q={}", url_encode(&primary_q));
    let lrc_url_title = format!(
        "https://lrclib.net/api/search?q={}",
        url_encode(&base_title)
    );
    // When `artist_from_title` is true, the left segment (`base_artist`) might actually be the song title
    // (e.g. `"До утра — LIL KRYSTALLL"` -> query `?q=До+утра`).
    let swapped_q = if allow_swap && !base_artist.is_empty() && base_artist != base_title {
        Some(base_artist.clone())
    } else {
        None
    };
    let lrc_url_swapped = swapped_q
        .as_deref()
        .map(|q| format!("https://lrclib.net/api/search?q={}", url_encode(q)));
    // For multi-artist titles like `luvdakash, August - Расстояние`, also search LRCLIB with each individual artist.
    let multi_lrc_urls: Vec<String> = if want_artists.len() > 1 && !base_title.is_empty() {
        want_artists
            .iter()
            .take(3)
            .map(|a| {
                let q = format!("{a} {base_title}");
                format!("https://lrclib.net/api/search?q={}", url_encode(&q))
            })
            .collect()
    } else {
        Vec::new()
    };

    let (
        identified,
        lrc_p_res,
        lrc_t_res,
        lrc_s_res,
        lrc_multi_res,
        netease_res,
        kugou_res,
        genius_res,
        ovh_res,
    ) = tokio::join!(
        identify_track(net, track, custom_query),
        tokio::time::timeout(
            std::time::Duration::from_millis(2200),
            net.get_bytes(
                &lrc_url_primary,
                &[("User-Agent", concat!("Nimbus/", env!("CARGO_PKG_VERSION"), " (https://soundcloud.com)"))]
            )
        ),
        async {
            if !base_title.is_empty() && base_title != primary_q {
                tokio::time::timeout(
                    std::time::Duration::from_millis(2200),
                    net.get_bytes(
                        &lrc_url_title,
                        &[("User-Agent", concat!("Nimbus/", env!("CARGO_PKG_VERSION"), " (https://soundcloud.com)"))],
                    ),
                )
                .await
                .ok()
                .and_then(|r| r.ok())
            } else {
                None
            }
        },
        async {
            if let Some(ref url) = lrc_url_swapped
                && swapped_q.as_deref() != Some(primary_q.as_str())
            {
                tokio::time::timeout(
                    std::time::Duration::from_millis(2200),
                    net.get_bytes(
                        url,
                        &[("User-Agent", concat!("Nimbus/", env!("CARGO_PKG_VERSION"), " (https://soundcloud.com)"))],
                    ),
                )
                .await
                .ok()
                .and_then(|r| r.ok())
            } else {
                None
            }
        },
        async {
            let mut set = tokio::task::JoinSet::new();
            for url in multi_lrc_urls.iter() {
                let net_c = Arc::clone(net);
                let url = url.clone();
                set.spawn(async move {
                    tokio::time::timeout(
                        std::time::Duration::from_millis(1800),
                        net_c.get_bytes(
                            &url,
                            &[("User-Agent", concat!("Nimbus/", env!("CARGO_PKG_VERSION"), " (https://soundcloud.com)"))],
                        ),
                    )
                    .await
                    .ok()
                    .and_then(|r| r.ok())
                    .filter(|resp| resp.status.is_success())
                });
            }
            let mut responses = Vec::new();
            while let Some(joined) = set.join_next().await {
                if let Ok(Some(resp)) = joined {
                    responses.push(resp);
                }
            }
            responses
        },
        tokio::time::timeout(
            std::time::Duration::from_millis(1900),
            fetch_netease_synced_lyrics(
                net,
                track.id,
                &base_artist,
                &want_artists,
                &base_title,
                artist_is_strict,
                allow_swap,
                track_dur_secs,
                None,
                is_tempo_modified_init,
            )
        ),
        tokio::time::timeout(
            std::time::Duration::from_millis(2400),
            fetch_kugou_synced_lyrics(
                net,
                &base_artist,
                &want_artists,
                &base_title,
                artist_is_strict,
                allow_swap,
                track_dur_secs,
                is_tempo_modified_init,
            )
        ),
        tokio::time::timeout(
            std::time::Duration::from_millis(2400),
            fetch_genius_lyrics_verified(
                net,
                &base_artist,
                &want_artists,
                &base_title,
                artist_is_strict,
                allow_swap,
                has_manual_override,
            )
        ),
        async {
            if !base_title.is_empty() && (!base_artist.is_empty() || !want_artists.is_empty()) {
                let ovh_artists: Vec<String> = if want_artists.len() > 1 {
                    want_artists.iter().take(2).cloned().collect()
                } else if !base_artist.is_empty() {
                    vec![base_artist.clone()]
                } else {
                    want_artists.iter().take(1).cloned().collect()
                };
                let mut set = tokio::task::JoinSet::new();
                for oa in ovh_artists {
                    let net_c = Arc::clone(net);
                    let title_c = base_title.clone();
                    set.spawn(async move {
                        tokio::time::timeout(
                            std::time::Duration::from_millis(1700),
                            fetch_lyrics_ovh(&net_c, &oa, &title_c, allow_swap),
                        )
                        .await
                        .ok()
                        .flatten()
                    });
                }
                while let Some(joined) = set.join_next().await {
                    if let Ok(Some(hit)) = joined {
                        set.abort_all();
                        return Some(hit);
                    }
                }
                None
            } else {
                None
            }
        },
    );

    let is_tempo_modified = is_tempo_modified_init
        || identified
            .as_ref()
            .is_some_and(|i| is_speed_variant(i.variant));

    let check_artist = identified
        .as_ref()
        .filter(|i| i.source != "Smart Parser" && !i.original_artist.is_empty())
        .map(|i| i.original_artist.as_str())
        .unwrap_or(&base_artist);
    let check_title = identified
        .as_ref()
        .filter(|i| i.source != "Smart Parser" && !i.original_title.is_empty())
        .map(|i| i.original_title.as_str())
        .unwrap_or(&base_title);

    // Collect ALL LRCLIB responses across primary, title-only, and swapped queries
    let mut all_lrc_items: Vec<LrcLibResponse> = Vec::new();
    if let Ok(Ok(resp)) = lrc_p_res
        && resp.status.is_success()
        && let Ok(items) = resp.json::<Vec<LrcLibResponse>>()
    {
        all_lrc_items.extend(items);
    }
    if let Some(resp) = lrc_t_res
        && resp.status.is_success()
        && let Ok(items) = resp.json::<Vec<LrcLibResponse>>()
    {
        all_lrc_items.extend(items);
    }
    if let Some(resp) = lrc_s_res
        && resp.status.is_success()
        && let Ok(items) = resp.json::<Vec<LrcLibResponse>>()
    {
        all_lrc_items.extend(items);
    }
    for resp in lrc_multi_res {
        if let Ok(items) = resp.json::<Vec<LrcLibResponse>>() {
            all_lrc_items.extend(items);
        }
    }

    let mut seen_keys: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut scored_cands = score_lrclib_candidates(
        all_lrc_items.clone(),
        check_artist,
        check_title,
        &base_artist,
        &base_title,
        &want_artists,
        artist_is_strict,
        allow_swap,
        has_manual_override,
        track_dur_secs,
        is_tempo_modified,
        &mut seen_keys,
    );

    // If iTunes/Deezer discovered a cleaner canonical artist (e.g. `3g0th2002` instead of `3goth2002`)
    // and we got 0 LRCLIB synced hits so far, do ONE fast canonical LRCLIB lookup!
    let has_any_synced = scored_cands.iter().any(|(_, c)| !c.synced.is_empty());
    if !has_any_synced
        && let Some(ref idf) = identified
        && idf.source != "Smart Parser"
        && !idf.original_title.is_empty()
        && (idf.original_artist != base_artist || idf.original_title != base_title)
    {
        let canon_q = format!("{} {}", idf.original_artist, idf.original_title);
        let u = format!("https://lrclib.net/api/search?q={}", url_encode(&canon_q));
        if let Ok(Ok(resp)) = tokio::time::timeout(
            std::time::Duration::from_millis(2600),
            net.get_bytes(
                &u,
                &[("User-Agent", concat!("Nimbus/", env!("CARGO_PKG_VERSION"), " (https://soundcloud.com)"))],
            ),
        )
        .await
            && resp.status.is_success()
            && let Ok(items) = resp.json::<Vec<LrcLibResponse>>()
        {
            scored_cands.extend(score_lrclib_candidates(
                items,
                check_artist,
                check_title,
                &base_artist,
                &base_title,
                &want_artists,
                artist_is_strict,
                allow_swap,
                has_manual_override,
                track_dur_secs,
                is_tempo_modified,
                &mut seen_keys,
            ));
        }
    }

    if let Ok(Some(ne)) = netease_res {
        let ne_dur = ne
            .identified
            .as_ref()
            .and_then(|i| i.original_duration_secs);
        let dur_diff = ne_dur
            .map(|d| (d - track_dur_secs).abs())
            .unwrap_or(99.0);
        let dur_adj = if ne_dur.is_some() && dur_diff <= 2.5 {
            240
        } else if ne_dur.is_some() && dur_diff <= 5.0 {
            110
        } else if ne_dur.is_some() && dur_diff <= 10.0 {
            if is_tempo_modified { 20 } else { -40 }
        } else if is_tempo_modified {
            20
        } else if ne_dur.is_some() {
            -(220 + ((dur_diff - 10.0).min(30.0) * 8.0) as i32)
        } else {
            0
        };
        let base_sc = if ne.source.contains("Karaoke") {
            640
        } else {
            540
        };
        let badge = if (ne.time_scale - 1.0).abs() > 0.04 {
            format!("темп x{:.2}", 1.0 / ne.time_scale)
        } else if ne_dur.is_some() && dur_diff <= 2.5 {
            "✓ точная длина".to_string()
        } else if ne_dur.is_some() && dur_diff <= 5.0 {
            "✓ длина совпадает".to_string()
        } else if !is_tempo_modified && ne_dur.is_some() && dur_diff > 10.0 {
            format!("⚠ длина ±{}с", dur_diff.round() as u64)
        } else {
            "синхр".to_string()
        };
        scored_cands.push((
            base_sc + dur_adj,
            LyricCandidate {
                title: ne.matched_title.unwrap_or_else(|| check_title.to_string()),
                artist: ne
                    .matched_artist
                    .unwrap_or_else(|| check_artist.to_string()),
                source: ne.source,
                duration_secs: ne_dur,
                match_badge: badge,
                synced: ne.synced,
                plain: ne.plain,
                time_scale: ne.time_scale,
            },
        ));
    }

    if let Ok(kg_cands) = kugou_res {
        for (kg_score, cand) in kg_cands {
            scored_cands.push((kg_score, cand));
        }
    }

    let mut genius_hit = genius_res.ok().flatten();
    if genius_hit.is_none()
        && let Some(ref idf) = identified
        && idf.source != "Smart Parser"
        && !idf.original_title.is_empty()
        && (idf.original_artist != base_artist || idf.original_title != base_title)
    {
        let canon_artists = vec![idf.original_artist.clone()];
        genius_hit = tokio::time::timeout(
            std::time::Duration::from_millis(2400),
            fetch_genius_lyrics_verified(
                net,
                &idf.original_artist,
                &canon_artists,
                &idf.original_title,
                true,
                false,
                has_manual_override,
            ),
        )
        .await
        .ok()
        .flatten();
    }

    if let Some((ref g_artist, ref g_title, ref g_text)) = genius_hit {
        // Enrich every synced candidate with missing parenthesized ad-libs from Genius!
        for (_, cand) in &mut scored_cands {
            if !cand.synced.is_empty() {
                enrich_synced_with_genius_adlibs(&mut cand.synced, g_text);
            }
        }
        scored_cands.push((
            310,
            LyricCandidate {
                title: g_title.clone(),
                artist: g_artist.clone(),
                source: "Genius".to_string(),
                duration_secs: Some(track_dur_secs),
                match_badge: "Genius (с эдлибами)".to_string(),
                synced: Vec::new(),
                plain: Some(g_text.clone()),
                time_scale: 1.0,
            },
        ));
    }

    if let Some((o_artist, o_title, o_text)) = ovh_res {
        scored_cands.push((
            280,
            LyricCandidate {
                title: o_title,
                artist: o_artist,
                source: "Lyrics.ovh".to_string(),
                duration_secs: Some(track_dur_secs),
                match_badge: "Lyrics.ovh".to_string(),
                synced: Vec::new(),
                plain: Some(o_text),
                time_scale: 1.0,
            },
        ));
    }

    // Check SoundCloud track description itself as an extra candidate if it looks like lyrics
    if let Some(ref desc) = track.description
        && looks_like_lyrics_in_description(desc)
    {
        scored_cands.push((
            220,
            LyricCandidate {
                title: track.title.clone(),
                artist: track.user.display_name().to_string(),
                source: "SoundCloud Description".to_string(),
                duration_secs: Some(track_dur_secs),
                match_badge: "описание трека".to_string(),
                synced: Vec::new(),
                plain: Some(desc.trim().to_string()),
                time_scale: 1.0,
            },
        ));
    }

    let mut identified = identified;
    // Stage 2: Strictly title-only fallback for reuploads (e.g. "На мазе" uploaded by "Painhub")
    // when NO artist was extracted from the title or publisher_metadata!
    // CRITICAL: When an artist IS known (e.g. `luvdakash, August - Расстояние`), NEVER fall back
    // to a blind title-only match belonging to a completely different artist.
    let best_stage1_score = scored_cands.iter().map(|(s, _)| *s).max().unwrap_or(0);
    if !has_known_artist
        && (scored_cands.is_empty() || best_stage1_score < 300)
        && !base_title.trim().is_empty()
    {
        let title_only_lrc = score_lrclib_title_only(
            &all_lrc_items,
            &base_title,
            track_dur_secs,
            is_tempo_modified,
            &mut seen_keys,
        );
        scored_cands.extend(title_only_lrc);

        if let Some(title_idf) = identify_artist_title_only(
            net,
            &base_title,
            track_dur_secs,
            is_tempo_modified,
        )
        .await
        {
            let real_artist = title_idf.original_artist.clone();
            let real_title = title_idf.original_title.clone();
            let canon_artists = vec![real_artist.clone()];
            let canon_q = format!("{real_artist} {real_title}");
            let canon_lrc_url = format!("https://lrclib.net/api/search?q={}", url_encode(&canon_q));

            let (canon_lrc_res, canon_genius_res, canon_ovh_res) = tokio::join!(
                tokio::time::timeout(
                    std::time::Duration::from_millis(2400),
                    net.get_bytes(
                        &canon_lrc_url,
                        &[("User-Agent", concat!("Nimbus/", env!("CARGO_PKG_VERSION"), " (https://soundcloud.com)"))],
                    ),
                ),
                tokio::time::timeout(
                    std::time::Duration::from_millis(2600),
                    fetch_genius_lyrics_verified(
                        net,
                        &real_artist,
                        &canon_artists,
                        &real_title,
                        false,
                        false,
                        false,
                    ),
                ),
                tokio::time::timeout(
                    std::time::Duration::from_millis(2200),
                    fetch_lyrics_ovh(net, &real_artist, &real_title, false),
                ),
            );

            if let Ok(Ok(resp)) = canon_lrc_res
                && resp.status.is_success()
                && let Ok(items) = resp.json::<Vec<LrcLibResponse>>()
            {
                let strict_canon = score_lrclib_candidates(
                    items.clone(),
                    &real_artist,
                    &real_title,
                    &real_artist,
                    &real_title,
                    &canon_artists,
                    false,
                    false,
                    false,
                    track_dur_secs,
                    is_tempo_modified,
                    &mut seen_keys,
                );
                if strict_canon.is_empty() {
                    scored_cands.extend(score_lrclib_title_only(
                        &items,
                        &base_title,
                        track_dur_secs,
                        is_tempo_modified,
                        &mut seen_keys,
                    ));
                } else {
                    scored_cands.extend(strict_canon);
                }
            }

            if let Ok(Some((g_artist, g_title, g_text))) = canon_genius_res {
                for (_, cand) in &mut scored_cands {
                    if !cand.synced.is_empty() {
                        enrich_synced_with_genius_adlibs(&mut cand.synced, &g_text);
                    }
                }
                scored_cands.push((
                    340,
                    LyricCandidate {
                        title: g_title,
                        artist: g_artist,
                        source: "Genius".to_string(),
                        duration_secs: Some(track_dur_secs),
                        match_badge: "Genius (по длине)".to_string(),
                        synced: Vec::new(),
                        plain: Some(g_text),
                        time_scale: 1.0,
                    },
                ));
            }

            if let Ok(Some((o_artist, o_title, o_text))) = canon_ovh_res {
                scored_cands.push((
                    300,
                    LyricCandidate {
                        title: o_title,
                        artist: o_artist,
                        source: "Lyrics.ovh".to_string(),
                        duration_secs: Some(track_dur_secs),
                        match_badge: "Lyrics.ovh".to_string(),
                        synced: Vec::new(),
                        plain: Some(o_text),
                        time_scale: 1.0,
                    },
                ));
            }

            if identified
                .as_ref()
                .is_none_or(|i| i.source == "Smart Parser")
            {
                identified = Some(title_idf);
            }
        } else if scored_cands.is_empty() {
            // Final title-only Genius probe (strict title match + script consistency)
            let empty_artists: Vec<String> = Vec::new();
            if let Ok(Some((g_artist, g_title, g_text))) = tokio::time::timeout(
                std::time::Duration::from_millis(2400),
                fetch_genius_lyrics_verified(
                    net,
                    "",
                    &empty_artists,
                    &base_title,
                    false,
                    false,
                    false,
                ),
            )
            .await
                && score_title_only_candidate(
                    &base_title,
                    &g_title,
                    &g_artist,
                    track_dur_secs,
                    None,
                    false,
                    is_tempo_modified,
                )
                .is_some()
            {
                scored_cands.push((
                    290,
                    LyricCandidate {
                        title: g_title,
                        artist: g_artist,
                        source: "Genius".to_string(),
                        duration_secs: None,
                        match_badge: "по названию".to_string(),
                        synced: Vec::new(),
                        plain: Some(g_text),
                        time_scale: 1.0,
                    },
                ));
            }
        }
    }

    dedup_and_apply_consensus(&mut scored_cands);

    if !scored_cands.is_empty() {
        let mut iter = scored_cands.into_iter().map(|(_, c)| c);
        let winner = iter.next().unwrap();
        let alternatives: Vec<LyricCandidate> = iter.take(7).collect();
        let mut final_offset = prev_offset;
        if stored_offset_ms == 0
            && !has_manual_override
            && !is_tempo_modified
            && !winner.synced.is_empty()
            && winner
                .duration_secs
                .is_some_and(|d| track_dur_secs - d >= 0.8)
            && let Some(wf_url) = track.waveform_url.as_deref()
            && is_public_sndcdn_waveform_url(wf_url)
        {
            let first_ts = winner.synced.first().map(|l| l.time_secs);
            if let Some(auto_shift) = fetch_waveform_auto_offset_secs(
                net,
                wf_url,
                track_dur_secs,
                winner.duration_secs,
                first_ts,
            )
            .await
            {
                final_offset = auto_shift;
            }
        }
        let res = TrackLyrics {
            schema_version: LYRICS_SCHEMA_VERSION,
            track_id: track.id,
            synced: winner.synced,
            plain: winner.plain,
            source: winner.source,
            matched_title: Some(winner.title),
            matched_artist: Some(winner.artist),
            instrumental: false,
            found: true,
            identified,
            time_scale: winner.time_scale,
            offset_secs: final_offset,
            alternatives,
            alignment_revision: 0,
        };
        cache_lyrics(storage, track.id, &res);
        return res;
    }

    let miss = TrackLyrics::not_found(track.id, identified);
    cache_lyrics(storage, track.id, &miss);
    miss
}

fn default_wave_height() -> f32 {
    140.0
}

fn is_public_sndcdn_waveform_url(raw: &str) -> bool {
    let Ok(url) = url::Url::parse(raw.trim()) else {
        return false;
    };
    if url.scheme() != "https" || !url.username().is_empty() || url.password().is_some() {
        return false;
    }
    let Some(host) = url.host_str() else {
        return false;
    };
    let low = host.to_ascii_lowercase();
    low == "sndcdn.com" || low.ends_with(".sndcdn.com")
}

/// Detects leading digital/near-digital silence in SoundCloud waveform JSON samples.
/// Requires 2 consecutive samples above threshold so a single click doesn't mask silence.
fn detect_leading_silence_secs(samples: &[f32], height: f32, track_dur_secs: f64) -> f64 {
    if samples.len() < 4 || !track_dur_secs.is_finite() || track_dur_secs <= 0.0 {
        return 0.0;
    }
    let max_sample = samples.iter().copied().fold(0.0_f32, f32::max);
    if !max_sample.is_finite() || max_sample <= 0.0 {
        return 0.0;
    }
    let h = if height.is_finite() && height > 0.0 {
        height
    } else {
        140.0
    };
    let thresh = (max_sample * 0.035).max(1.5).min(h * 0.06);
    let mut first_audible = None;
    for i in 0..(samples.len() - 1) {
        if samples[i] > thresh && samples[i + 1] > thresh {
            first_audible = Some(i);
            break;
        }
    }
    let Some(idx) = first_audible else {
        return 0.0;
    };
    if idx == 0 {
        return 0.0;
    }
    (idx as f64 / samples.len() as f64) * track_dur_secs
}

/// Returns signed `TrackLyrics.offset_secs` (`-` delays lyrics to align with delayed SC audio).
/// Returns `0.0` when there is no significant duration gap or leading silence.
fn compute_auto_lyrics_offset_secs(
    track_dur_secs: f64,
    winner_dur_secs: Option<f64>,
    _first_lyric_ts: Option<f64>,
    leading_silence_secs: f64,
) -> f64 {
    let Some(wd) = winner_dur_secs else {
        return 0.0;
    };
    if !track_dur_secs.is_finite()
        || !wd.is_finite()
        || !leading_silence_secs.is_finite()
        || track_dur_secs <= 0.0
    {
        return 0.0;
    }
    let extra_dur = track_dur_secs - wd;
    if extra_dur < 0.8 {
        return 0.0;
    }
    if !(0.45..=12.0).contains(&leading_silence_secs) {
        return 0.0;
    }
    if leading_silence_secs >= track_dur_secs * 0.25 {
        return 0.0;
    }
    let shift = leading_silence_secs.min(extra_dur + 0.5);
    if shift < 0.45 {
        0.0
    } else {
        -shift
    }
}

async fn fetch_waveform_auto_offset_secs(
    net: &Arc<NetClient>,
    waveform_url: &str,
    track_dur_secs: f64,
    winner_dur_secs: Option<f64>,
    first_lyric_ts: Option<f64>,
) -> Option<f64> {
    #[derive(Deserialize)]
    struct RawWave {
        #[serde(default = "default_wave_height")]
        height: f32,
        samples: Vec<f32>,
    }
    let resp = tokio::time::timeout(
        std::time::Duration::from_millis(1200),
        net.get_bytes(waveform_url, &[]),
    )
    .await
    .ok()?
    .ok()?;
    if !resp.status.is_success() {
        return None;
    }
    let raw: RawWave = resp.json().ok()?;
    let leading_silence = detect_leading_silence_secs(&raw.samples, raw.height, track_dur_secs);
    let offset = compute_auto_lyrics_offset_secs(
        track_dur_secs,
        winner_dur_secs,
        first_lyric_ts,
        leading_silence,
    );
    if offset.abs() >= 0.45 {
        Some(offset)
    } else {
        None
    }
}

/// Removes leading credit/header lines Kugou often puts at `00:00`–`00:03`
/// (e.g. `Monster - Skillet`, `Written by：...`, `Composed by：...`, `作词：...`, `作曲：...`).
fn strip_kugou_metadata_lines(lines: Vec<LyricLine>) -> Vec<LyricLine> {
    let is_meta = |text: &str| -> bool {
        let low = text.trim().to_lowercase();
        if low.is_empty() {
            return true;
        }
        [
            "written by",
            "composed by",
            "lyrics by",
            "produced by",
            "mixed by",
            "arranged by",
            "mastered by",
            "作词",
            "作曲",
            "编曲",
            "制作",
            "混音",
            "母带",
            "歌词",
        ]
        .iter()
        .any(|p| low.starts_with(p))
    };
    let mut out = Vec::with_capacity(lines.len());
    let mut past_intro_meta = false;
    for (idx, line) in lines.into_iter().enumerate() {
        if !past_intro_meta && idx < 4 && line.time_secs <= 5.0 {
            if is_meta(&line.text) {
                continue;
            }
            if idx == 0 && line.time_secs <= 0.5 && line.text.contains(" - ") {
                continue;
            }
        }
        past_intro_meta = true;
        out.push(line);
    }
    out
}

/// Fetches verified synced LRC candidates from Kugou (`lyrics.kugou.com/search` + `/download`).
/// Fast (<1s) backup synced source when LRCLIB is inconsistent or NetEase is unreachable.
#[allow(clippy::too_many_arguments)]
async fn fetch_kugou_synced_lyrics(
    net: &Arc<NetClient>,
    want_artist: &str,
    want_artists: &[String],
    want_title: &str,
    strict_artist: bool,
    allow_swap: bool,
    track_dur_secs: f64,
    is_tempo_modified: bool,
) -> Vec<(i32, LyricCandidate)> {
    let q = if want_artist.is_empty() {
        want_title.to_string()
    } else {
        format!("{want_artist} - {want_title}")
    };
    if q.trim().is_empty() {
        return Vec::new();
    }
    let dur_ms = (track_dur_secs * 1000.0).round() as u64;
    let search_url = format!(
        "https://lyrics.kugou.com/search?ver=1&man=yes&client=pc&keyword={}&duration={dur_ms}",
        url_encode(&q)
    );
    let Ok(resp) = net
        .get_bytes(&search_url, &[("Accept", "application/json")])
        .await
    else {
        return Vec::new();
    };
    if !resp.status.is_success() {
        return Vec::new();
    }
    let Ok(val) = resp.json::<Value>() else {
        return Vec::new();
    };
    let Some(cands) = val.get("candidates").and_then(|c| c.as_array()) else {
        return Vec::new();
    };

    let mut ranked: Vec<(i32, String, String, String, String, f64, f64)> = Vec::new();
    for c in cands {
        let Some(id) = c
            .get("id")
            .and_then(|v| v.as_str().map(str::to_string).or_else(|| v.as_u64().map(|n| n.to_string())))
        else {
            continue;
        };
        let Some(accesskey) = c.get("accesskey").and_then(|v| v.as_str()).map(str::to_string) else {
            continue;
        };
        let ca = c.get("singer").and_then(|v| v.as_str()).unwrap_or("");
        let ct = c.get("song").and_then(|v| v.as_str()).unwrap_or("");
        let sim = is_verified_song_match_any_allow_swap(
            want_artists,
            want_title,
            ca,
            ct,
            strict_artist,
            allow_swap,
        )
        .or_else(|| {
            if !want_artists.is_empty() {
                want_artists
                    .iter()
                    .filter_map(|wa| fuzzy_song_match(wa, want_title, ca, ct))
                    .reduce(f64::max)
                    .filter(|_| !strict_artist || artist_matches_any(want_artists, ca, 0.45).is_some())
            } else if !strict_artist {
                fuzzy_song_match(want_artist, want_title, ca, ct)
            } else {
                None
            }
        });
        let Some(sim) = sim else {
            continue;
        };
        let cand_dur = c
            .get("duration")
            .and_then(|v| v.as_f64())
            .map(|ms| ms / 1000.0)
            .unwrap_or(track_dur_secs);
        let dur_diff = (cand_dur - track_dur_secs).abs();
        let dur_score = if dur_diff <= 2.5 {
            280
        } else if dur_diff <= 5.0 {
            140
        } else if dur_diff <= 10.0 {
            if is_tempo_modified { 20 } else { -40 }
        } else if is_tempo_modified {
            20
        } else {
            -(220 + ((dur_diff - 10.0).min(30.0) * 8.0) as i32)
        };
        let kg_score = c.get("score").and_then(|v| v.as_f64()).unwrap_or(0.0).min(60.0) as i32;
        let adjust_secs = c
            .get("adjust")
            .and_then(|v| v.as_f64())
            .map(|ms| -(ms.clamp(-15_000.0, 15_000.0) / 1000.0))
            .unwrap_or(0.0);
        ranked.push((
            (sim * 400.0) as i32 + 230 + dur_score + kg_score,
            id,
            accesskey,
            ca.to_string(),
            ct.to_string(),
            cand_dur,
            adjust_secs,
        ));
    }

    ranked.sort_by_key(|r| std::cmp::Reverse(r.0));
    let mut out = Vec::new();
    for (score, id, accesskey, ca, ct, cand_dur, adjust_secs) in ranked.into_iter().take(2) {
        let dl_url = format!(
            "https://lyrics.kugou.com/download?ver=1&client=pc&id={}&accesskey={}&fmt=lrc&charset=utf8",
            url_encode(&id),
            url_encode(&accesskey)
        );
        let Ok(dl_resp) = net
            .get_bytes(&dl_url, &[("Accept", "application/json")])
            .await
        else {
            continue;
        };
        if !dl_resp.status.is_success() {
            continue;
        }
        let Ok(dl_json) = dl_resp.json::<Value>() else {
            continue;
        };
        let Some(content_b64) = dl_json.get("content").and_then(|v| v.as_str()) else {
            continue;
        };
        use base64::Engine as _;
        let clean_b64: String = content_b64.chars().filter(|c| !c.is_whitespace()).collect();
        let Ok(decoded_bytes) = base64::engine::general_purpose::STANDARD
            .decode(clean_b64.as_bytes())
        else {
            continue;
        };
        let Ok(lrc_text) = String::from_utf8(decoded_bytes) else {
            continue;
        };
        let mut synced = strip_kugou_metadata_lines(parse_lrc(&lrc_text));
        if synced.len() < 4 {
            continue;
        }
        if adjust_secs.abs() >= 0.01 {
            for l in &mut synced {
                l.time_secs = (l.time_secs + adjust_secs).max(0.0);
                if let Some(ref mut e) = l.end_secs {
                    *e = (*e + adjust_secs).max(l.time_secs + 0.1);
                }
            }
        }
        let time_scale =
            apply_tempo_scaling_if_needed(&mut synced, cand_dur, track_dur_secs, is_tempo_modified);
        let dur_diff = (cand_dur - track_dur_secs).abs();
        let badge = if dur_diff <= 2.5 {
            "✓ точная длина".to_string()
        } else if dur_diff <= 5.0 {
            "✓ длина совпадает".to_string()
        } else if (time_scale - 1.0).abs() > 0.04 {
            format!("темп x{:.2}", 1.0 / time_scale)
        } else if !is_tempo_modified && dur_diff > 10.0 {
            format!("⚠ длина ±{}с", dur_diff.round() as u64)
        } else {
            "синхр".to_string()
        };
        let quality_adj = timing_quality_adjustment(&synced);
        let src = if (time_scale - 1.0).abs() > 0.04 {
            format!("Kugou LRC (x{:.2})", 1.0 / time_scale)
        } else {
            "Kugou LRC".to_string()
        };
        out.push((
            score + quality_adj,
            LyricCandidate {
                title: ct,
                artist: ca,
                source: src,
                duration_secs: Some(cand_dur),
                match_badge: badge,
                synced,
                plain: None,
                time_scale,
            },
        ));
    }
    out
}

/// Estimates a signed `TrackLyrics.offset_secs` adjustment (`+` shifts lyrics earlier,
/// `-` shifts lyrics later) by cross-correlating the track's vocal-band (250–3400 Hz)
/// energy + onset flux envelope against the lyric line activity curve.
/// Returns `(suggested_offset_secs, confidence)` where `confidence` is in `0.0..=1.0`.
pub fn estimate_lyrics_offset_from_pcm(
    sample_rate: u32,
    interleaved_stereo: &[f32],
    synced: &[LyricLine],
    max_shift_secs: f64,
) -> Option<(f64, f32)> {
    if sample_rate < 8_000 || interleaved_stereo.len() < 2 || synced.len() < 4 {
        return None;
    }
    let total_frames = interleaved_stereo.len() / 2;
    let audio_dur = total_frames as f64 / sample_rate as f64;
    if audio_dur < 10.0 {
        return None;
    }

    // 50 ms analysis frames (20 Hz) give crisp line-entry resolution with minimal CPU (<5 ms).
    let hop_secs = 0.05_f64;
    let hop_frames = (sample_rate as f64 * hop_secs).round().max(64.0) as usize;
    let n_bins = total_frames / hop_frames;
    if n_bins < 80 {
        return None;
    }

    // 1-pole vocal-band emphasis filter (HP ~250 Hz -> LP ~3400 Hz) removes sub-bass 808s and hats.
    let dt = 1.0 / sample_rate as f64;
    let rc_hp = 1.0 / (std::f64::consts::TAU * 250.0);
    let hp_alpha = (rc_hp / (rc_hp + dt)) as f32;
    let rc_lp = 1.0 / (std::f64::consts::TAU * 3400.0);
    let lp_alpha = (dt / (rc_lp + dt)) as f32;

    let mut hp_prev_in = 0.0_f32;
    let mut hp_prev_out = 0.0_f32;
    let mut lp_prev = 0.0_f32;
    let mut energy = Vec::with_capacity(n_bins);
    for b in 0..n_bins {
        let start = b * hop_frames;
        let mut sum_sq = 0.0_f64;
        for f in start..(start + hop_frames) {
            let x = 0.5 * (interleaved_stereo[f * 2] + interleaved_stereo[f * 2 + 1]);
            let hp = hp_alpha * (hp_prev_out + x - hp_prev_in);
            hp_prev_in = x;
            hp_prev_out = hp;
            let lp = lp_prev + lp_alpha * (hp - lp_prev);
            lp_prev = lp;
            sum_sq += (lp as f64) * (lp as f64);
        }
        let rms = (sum_sq / hop_frames as f64).sqrt();
        energy.push((rms * 12.0).ln_1p() as f32);
    }

    // Adaptive baseline subtraction & normalization to [0, 1].
    let mut sorted_e = energy.clone();
    sorted_e.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let p15 = sorted_e[n_bins * 15 / 100];
    let p95 = sorted_e[n_bins * 95 / 100];
    let span = (p95 - p15).max(1e-4);
    for v in &mut energy {
        *v = ((*v - p15) / span).clamp(0.0, 1.0);
    }

    // Positive vocal-band onset flux spikes sharply on vocal entrances after pauses/beats.
    let mut onset = vec![0.0_f32; n_bins];
    for i in 1..n_bins {
        let d = energy[i] - energy[i - 1];
        if d > 0.0 {
            onset[i] = d.min(1.0);
        }
    }

    // Build target lyric activity & weighted line-start impulses on the same 20 Hz grid.
    let mut line_starts: Vec<(f64, f32)> = Vec::new();
    let mut line_spans: Vec<(f64, f64)> = Vec::new();
    let mut prev_end = 0.0_f64;
    for (i, line) in synced.iter().enumerate() {
        let st = line.time_secs;
        if st >= audio_dur - 1.0 {
            break;
        }
        let next_st = synced.get(i + 1).map(|l| l.time_secs).unwrap_or(audio_dur);
        let chars = line.text.chars().filter(|c| !c.is_whitespace()).count() as f64;
        let nat_end = line
            .end_secs
            .filter(|e| *e > st + 0.2)
            .unwrap_or_else(|| (st + (chars * 0.09 + 1.1).clamp(1.2, 5.5)).min(next_st));
        let gap_before = (st - prev_end).max(0.0);
        let weight = if i == 0 || gap_before >= 1.2 {
            2.4
        } else if gap_before >= 0.4 {
            1.4
        } else {
            0.9
        };
        line_starts.push((st, weight));
        line_spans.push((st, nat_end.min(audio_dur)));
        prev_end = nat_end;
    }
    if line_starts.len() < 4 {
        return None;
    }

    let max_shift = max_shift_secs.clamp(0.5, 12.0);
    let max_lag = (max_shift / hop_secs).round() as isize;
    let mean_e: f64 = energy.iter().map(|&v| v as f64).sum::<f64>() / n_bins as f64;

    let score_offset = |delta_secs: f64| -> f64 {
        let mut onset_sum = 0.0_f64;
        let mut onset_w = 0.0_f64;
        for &(st, w) in &line_starts {
            // Lyric timestamp `st` corresponds to audio time `st - delta_secs`.
            let t_audio = st - delta_secs;
            if t_audio < 0.1 || t_audio >= audio_dur - 0.1 {
                continue;
            }
            let bin = (t_audio / hop_secs).round() as isize;
            let mut local_best = 0.0_f64;
            for d in -2..=2 {
                let bi = bin + d;
                if bi >= 0 && (bi as usize) < n_bins {
                    let k = if d == 0 {
                        1.0
                    } else if d.abs() == 1 {
                        0.78
                    } else {
                        0.45
                    };
                    local_best = local_best.max(onset[bi as usize] as f64 * k);
                }
            }
            onset_sum += local_best * w as f64;
            onset_w += w as f64;
        }
        let mut act_sum = 0.0_f64;
        let mut act_n = 0.0_f64;
        for &(st, en) in &line_spans {
            let b0 = (((st - delta_secs) / hop_secs).round() as isize).max(0) as usize;
            let b1 = (((en - delta_secs) / hop_secs).round() as isize).min(n_bins as isize) as usize;
            if b1 > b0 {
                let mut s = 0.0_f64;
                for &ev in &energy[b0..b1] {
                    s += ev as f64 - mean_e;
                }
                act_sum += s;
                act_n += (b1 - b0) as f64;
            }
        }
        if onset_w < 1.0 || act_n < 10.0 {
            return f64::NEG_INFINITY;
        }
        let onset_term = onset_sum / onset_w;
        let act_term = act_sum / act_n;
        // Very mild prior toward smaller shifts avoids random multi-second jumps on flat audio.
        let prior = 0.004 * delta_secs.abs();
        onset_term * 0.72 + act_term * 0.65 - prior
    };

    let zero_score = score_offset(0.0);
    let mut best_offset = 0.0_f64;
    let mut best_score = zero_score;
    for lag in -max_lag..=max_lag {
        let delta = lag as f64 * hop_secs;
        let sc = score_offset(delta);
        if sc > best_score {
            best_score = sc;
            best_offset = delta;
        }
    }

    let gain = (best_score - zero_score).max(0.0);
    let conf = ((gain / 0.14).clamp(0.0, 1.0)) as f32;
    if best_offset.abs() < 0.08 || gain < 0.018 {
        return Some((0.0, conf));
    }
    Some(((best_offset * 20.0).round() / 20.0, conf))
}

#[allow(clippy::too_many_arguments)]
async fn fetch_netease_synced_lyrics(
    net: &Arc<NetClient>,
    track_id: u64,
    want_artist: &str,
    want_artists: &[String],
    want_title: &str,
    strict_artist: bool,
    allow_swap: bool,
    track_dur_secs: f64,
    identified: Option<TrackIdentification>,
    is_tempo_modified: bool,
) -> Option<TrackLyrics> {
    let q = if want_artist.is_empty() {
        want_title.to_string()
    } else {
        format!("{want_artist} {want_title}")
    };
    let search_url = format!(
        "https://music.163.com/api/search/get/web?type=1&limit=6&s={}",
        url_encode(&q)
    );
    let resp = net
        .get_bytes(
            &search_url,
            &[
                ("Accept", "application/json"),
                ("Referer", "https://music.163.com/"),
            ],
        )
        .await
        .ok()?;
    if !resp.status.is_success() {
        return None;
    }
    let val: Value = resp.json().ok()?;
    let songs = val.get("result")?.get("songs")?.as_array()?;

    let (song_id, matched_a, matched_t, orig_dur) = songs
        .iter()
        .filter_map(|s| {
            let id = s.get("id")?.as_u64()?;
            let ct = s.get("name")?.as_str()?;
            let ca = s
                .get("artists")
                .and_then(|arr| arr.as_array())
                .and_then(|arr| arr.first())
                .and_then(|a| a.get("name"))
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let sim = is_verified_song_match_any_allow_swap(
                want_artists,
                want_title,
                ca,
                ct,
                strict_artist,
                allow_swap,
            )
            .or_else(|| {
                if !want_artists.is_empty() {
                    want_artists
                        .iter()
                        .filter_map(|wa| fuzzy_song_match(wa, want_title, ca, ct))
                        .reduce(f64::max)
                        .filter(|_| !strict_artist || artist_matches_any(want_artists, ca, 0.45).is_some())
                } else if !strict_artist {
                    fuzzy_song_match(want_artist, want_title, ca, ct)
                } else {
                    None
                }
            })?;
            let dur = s
                .get("duration")
                .and_then(|v| v.as_f64())
                .map(|ms| ms / 1000.0)
                .unwrap_or(track_dur_secs);
            let dur_diff = (dur - track_dur_secs).abs();
            let dur_bonus = if dur_diff <= 2.5 {
                260
            } else if dur_diff <= 5.0 {
                140
            } else if dur_diff <= 10.0 {
                if is_tempo_modified { 20 } else { -40 }
            } else if is_tempo_modified {
                20
            } else {
                -(220 + ((dur_diff - 10.0).min(30.0) * 8.0) as i32)
            };
            Some((
                (id, ca.to_string(), ct.to_string(), dur),
                (sim * 400.0) as i32 + dur_bonus,
            ))
        })
        .max_by_key(|(_, sc)| *sc)
        .map(|(info, _)| info)?;

    let lyr_url = format!("https://music.163.com/api/song/lyric?id={song_id}&lv=1&kv=1");
    let lyr_resp = net
        .get_bytes(
            &lyr_url,
            &[
                ("Accept", "application/json"),
                ("Referer", "https://music.163.com/"),
            ],
        )
        .await
        .ok()?;
    if !lyr_resp.status.is_success() {
        return None;
    }
    let lyr_json: Value = lyr_resp.json().ok()?;

    // Prefer word-by-word `klyric` if available, else standard `lrc`
    let mut synced = lyr_json
        .get("klyric")
        .and_then(|k| k.get("lyric"))
        .and_then(|v| v.as_str())
        .map(parse_netease_klyric)
        .filter(|v| v.len() >= 3)
        .unwrap_or_default();

    let is_klyric = !synced.is_empty();
    if synced.is_empty() {
        synced = lyr_json
            .get("lrc")
            .and_then(|l| l.get("lyric"))
            .and_then(|v| v.as_str())
            .map(parse_lrc)
            .unwrap_or_default();
    }
    if synced.len() < 2 {
        return None;
    }

    let time_scale =
        apply_tempo_scaling_if_needed(&mut synced, orig_dur, track_dur_secs, is_tempo_modified);
    let mut identified = identified;
    if let Some(ref mut idf) = identified {
        if idf.original_duration_secs.is_none() {
            idf.original_duration_secs = Some(orig_dur);
        }
    } else {
        identified = Some(TrackIdentification {
            original_artist: matched_a.clone(),
            original_title: matched_t.clone(),
            original_duration_secs: Some(orig_dur),
            source: "NetEase".to_string(),
            ..Default::default()
        });
    }
    let source = if is_klyric {
        "NetEase Karaoke".to_string()
    } else if (time_scale - 1.0).abs() > 0.04 {
        format!("NetEase LRC (sync x{:.2})", 1.0 / time_scale)
    } else {
        "NetEase LRC".to_string()
    };

    Some(TrackLyrics {
        schema_version: LYRICS_SCHEMA_VERSION,
        track_id,
        synced,
        plain: None,
        source,
        matched_title: Some(matched_t),
        matched_artist: Some(matched_a),
        instrumental: false,
        found: true,
        identified,
        time_scale,
        offset_secs: 0.0,
        alternatives: Vec::new(),
            alignment_revision: 0,
    })
}

fn genius_api_headers() -> &'static [(&'static str, &'static str)] {
    &[
        ("Accept", "application/json, text/plain, */*"),
        ("Accept-Language", "ru-RU,ru;q=0.9,en-US;q=0.8,en;q=0.7"),
        ("Referer", "https://genius.com/"),
        ("Origin", "https://genius.com"),
        ("X-Requested-With", "XMLHttpRequest"),
        ("Sec-Fetch-Dest", "empty"),
        ("Sec-Fetch-Mode", "cors"),
        ("Sec-Fetch-Site", "same-origin"),
        (
            "Sec-Ch-Ua",
            "\"Chromium\";v=\"134\", \"Not:A-Brand\";v=\"24\", \"Google Chrome\";v=\"134\"",
        ),
        ("Sec-Ch-Ua-Mobile", "?0"),
        ("Sec-Ch-Ua-Platform", "\"Windows\""),
    ]
}

fn genius_html_headers() -> &'static [(&'static str, &'static str)] {
    &[
        (
            "Accept",
            "text/html,application/xhtml+xml,application/xml;q=0.9,image/avif,image/webp,*/*;q=0.8",
        ),
        ("Accept-Language", "ru-RU,ru;q=0.9,en-US;q=0.8,en;q=0.7"),
        ("Referer", "https://genius.com/"),
        ("Sec-Fetch-Dest", "document"),
        ("Sec-Fetch-Mode", "navigate"),
        ("Sec-Fetch-Site", "same-origin"),
        ("Sec-Fetch-User", "?1"),
        ("Upgrade-Insecure-Requests", "1"),
        (
            "Sec-Ch-Ua",
            "\"Chromium\";v=\"134\", \"Not:A-Brand\";v=\"24\", \"Google Chrome\";v=\"134\"",
        ),
        ("Sec-Ch-Ua-Mobile", "?0"),
        ("Sec-Ch-Ua-Platform", "\"Windows\""),
    ]
}

fn is_cloudflare_challenge(status: http::StatusCode, body: &[u8]) -> bool {
    if matches!(status.as_u16(), 403 | 429 | 503) {
        let preview = String::from_utf8_lossy(&body[..body.len().min(2048)]).to_lowercase();
        return preview.contains("just a moment")
            || preview.contains("cloudflare")
            || preview.contains("cf-chl")
            || preview.contains("attention required");
    }
    false
}

/// Collects all artist names credited on a Genius song object (`primary_artist`, `primary_artists`,
/// `featured_artists`, `artist_names`).
fn extract_genius_hit_artists(res: &Value) -> Vec<String> {
    let mut artists = Vec::new();
    let push_uniq = |list: &mut Vec<String>, raw: &str| {
        let t = raw.trim();
        if t.chars().count() < 2 {
            return;
        }
        let k = normalize_text_compact(t);
        if !k.is_empty() && !list.iter().any(|e| normalize_text_compact(e) == k) {
            list.push(t.to_string());
        }
    };
    if let Some(pa) = res
        .get("primary_artist")
        .and_then(|a| a.get("name"))
        .and_then(|v| v.as_str())
    {
        push_uniq(&mut artists, pa);
    }
    for arr_key in ["primary_artists", "featured_artists"] {
        if let Some(arr) = res.get(arr_key).and_then(|v| v.as_array()) {
            for item in arr {
                if let Some(name) = item.get("name").and_then(|v| v.as_str()) {
                    push_uniq(&mut artists, name);
                }
            }
        }
    }
    if let Some(an) = res.get("artist_names").and_then(|v| v.as_str()) {
        for part in split_multi_artists(an) {
            push_uniq(&mut artists, &part);
        }
    }
    artists
}

/// Extracts and verifies the best matching song hit from either Genius `/api/search/multi`
/// (`response.sections[].hits[]`) or `/api/search` / `/api/search/song` (`response.hits[]`).
fn pick_best_genius_hit(
    val: &Value,
    want_artist: &str,
    want_artists: &[String],
    want_title: &str,
    strict_artist: bool,
    allow_swap: bool,
    manual_override: bool,
) -> Option<(String, String, String, i32)> {
    let resp_obj = val.get("response")?;
    let mut candidate_hits: Vec<&Value> = Vec::new();
    if let Some(sections) = resp_obj.get("sections").and_then(|s| s.as_array()) {
        for sec in sections {
            let ty = sec.get("type").and_then(|v| v.as_str()).unwrap_or("");
            if ty != "top_hit" && ty != "song" {
                continue;
            }
            if let Some(hits) = sec.get("hits").and_then(|h| h.as_array()) {
                candidate_hits.extend(hits.iter());
            }
        }
    }
    if let Some(hits) = resp_obj.get("hits").and_then(|h| h.as_array()) {
        candidate_hits.extend(hits.iter());
    }

    let mut best_hit: Option<(String, String, String, i32)> = None;
    for hit in candidate_hits {
        let Some(res) = hit.get("result") else {
            continue;
        };
        if hit.get("type").and_then(|v| v.as_str()) != Some("song")
            && res.get("_type").and_then(|v| v.as_str()) != Some("song")
        {
            continue;
        }
        let Some(u) = res.get("url").and_then(|v| v.as_str()) else {
            continue;
        };
        let hit_title = res.get("title").and_then(|v| v.as_str()).unwrap_or("");
        let primary_artist = res
            .get("primary_artist")
            .and_then(|a| a.get("name"))
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let display_artist = res
            .get("artist_names")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(primary_artist);
        let hit_artists = extract_genius_hit_artists(res);

        // Reject Genius translations, romanizations, tracklists, interviews!
        let low_a = primary_artist.to_lowercase();
        let low_t = hit_title.to_lowercase();
        if low_a.contains("genius")
            || low_a.contains("translation")
            || low_a.contains("romanization")
            || low_t.contains("translation")
            || low_t.contains("romanization")
            || low_t.contains("tracklist")
            || low_t.contains("annotated")
        {
            continue;
        }

        let sim = if manual_override {
            let s = fuzzy_field_similarity(want_title, hit_title);
            if s < 0.55 {
                continue;
            }
            let artist_boost = if want_artists.is_empty() {
                0.0
            } else {
                let check_artists: Vec<&str> = if hit_artists.is_empty() {
                    vec![display_artist]
                } else {
                    let mut v: Vec<&str> = hit_artists.iter().map(String::as_str).collect();
                    if !display_artist.is_empty() {
                        v.push(display_artist);
                    }
                    v
                };
                let best_a = want_artists
                    .iter()
                    .flat_map(|wa| check_artists.iter().map(move |ha| (wa.as_str(), *ha)))
                    .map(|(wa, ha)| {
                        artist_similarity(wa, ha).max(fuzzy_field_similarity(wa, ha))
                    })
                    .fold(0.0_f64, f64::max);
                best_a * 0.18
            };
            s + artist_boost
        } else {
            let mut best_s: Option<f64> = None;
            let check_artists: Vec<&str> = if hit_artists.is_empty() {
                vec![display_artist]
            } else {
                let mut v: Vec<&str> = hit_artists.iter().map(String::as_str).collect();
                if !display_artist.is_empty() {
                    v.push(display_artist);
                }
                v
            };

            for ha in &check_artists {
                if let Some(s) = is_verified_song_match_any_allow_swap(
                    want_artists,
                    want_title,
                    ha,
                    hit_title,
                    strict_artist,
                    allow_swap,
                ) {
                    best_s = Some(best_s.map_or(s, |b| b.max(s)));
                }
            }
            if best_s.is_none() {
                if !want_artists.is_empty() {
                    for wa in want_artists {
                        for ha in &check_artists {
                            if let Some(s) = fuzzy_song_match(wa, want_title, ha, hit_title) {
                                let artist_ok = !strict_artist
                                    || artist_similarity(wa, ha) >= 0.45
                                    || fuzzy_field_similarity(wa, ha) >= 0.65;
                                if artist_ok {
                                    best_s = Some(best_s.map_or(s, |b| b.max(s)));
                                }
                            }
                            if allow_swap
                                && let Some(s) = fuzzy_song_match(want_title, wa, ha, hit_title)
                            {
                                let artist_ok = !strict_artist
                                    || artist_similarity(want_title, ha) >= 0.45
                                    || fuzzy_field_similarity(want_title, ha) >= 0.65;
                                if artist_ok {
                                    best_s = Some(best_s.map_or(s, |b| b.max(s)));
                                }
                            }
                        }
                    }
                } else if !strict_artist {
                    for ha in &check_artists {
                        if let Some(s) = fuzzy_song_match(want_artist, want_title, ha, hit_title) {
                            best_s = Some(best_s.map_or(s, |b| b.max(s)));
                        }
                    }
                }
            }

            let Some(s) = best_s else {
                continue;
            };
            s
        };

        let sc = (sim * 1000.0) as i32;
        if best_hit.as_ref().is_none_or(|(_, _, _, b)| sc > *b) {
            best_hit = Some((
                u.to_string(),
                display_artist.to_string(),
                hit_title.to_string(),
                sc,
            ));
        }
    }

    best_hit
}

async fn fetch_genius_lyrics_verified(
    net: &Arc<NetClient>,
    want_artist: &str,
    want_artists: &[String],
    want_title: &str,
    strict_artist: bool,
    allow_swap: bool,
    manual_override: bool,
) -> Option<(String, String, String)> {
    // Build prioritized search queries: full artist+title, each individual artist+title, then swapped.
    let mut queries: Vec<String> = Vec::new();
    let push_q = |list: &mut Vec<String>, q: String| {
        let t = q.trim().to_string();
        if !t.is_empty() && !list.iter().any(|e| e.eq_ignore_ascii_case(&t)) {
            list.push(t);
        }
    };
    if want_artist.is_empty() {
        push_q(&mut queries, want_title.to_string());
    } else {
        push_q(&mut queries, format!("{want_artist} {want_title}"));
    }
    if want_artists.len() > 1 {
        for wa in want_artists.iter().take(3) {
            push_q(&mut queries, format!("{wa} {want_title}"));
        }
    }
    if allow_swap && !want_artist.is_empty() && !want_title.is_empty() {
        push_q(&mut queries, format!("{want_title} {want_artist}"));
    }

    let api_headers = genius_api_headers();
    let html_headers = genius_html_headers();
    let mut best_hit: Option<(String, String, String, i32)> = None;

    for q in &queries {
        let encoded = url_encode(q);
        let endpoints = [
            format!("https://genius.com/api/search/multi?per_page=10&q={encoded}"),
            format!("https://genius.com/api/search/song?per_page=10&q={encoded}"),
            format!("https://genius.com/api/search?q={encoded}"),
        ];
        for search_url in endpoints {
            let Ok(resp) = net.get_bytes(&search_url, api_headers).await else {
                continue;
            };
            if is_cloudflare_challenge(resp.status, &resp.body) {
                tracing::warn!(
                    status = resp.status.as_u16(),
                    url = %search_url,
                    "Genius search blocked by Cloudflare challenge"
                );
                // If Genius itself is actively challenging this route, don't hammer all remaining endpoints.
                return None;
            }
            if !resp.status.is_success() {
                tracing::debug!(
                    status = resp.status.as_u16(),
                    url = %search_url,
                    "Genius search returned non-success status"
                );
                continue;
            }
            let Ok(val) = resp.json::<Value>() else {
                continue;
            };
            if let Some(hit) = pick_best_genius_hit(
                &val,
                want_artist,
                want_artists,
                want_title,
                strict_artist,
                allow_swap,
                manual_override,
            ) {
                let good_enough = hit.3 >= 820;
                if best_hit.as_ref().is_none_or(|(_, _, _, b)| hit.3 > *b) {
                    best_hit = Some(hit);
                }
                if good_enough {
                    break;
                }
            }
        }
        if best_hit.as_ref().is_some_and(|(_, _, _, s)| *s >= 820) {
            break;
        }
    }

    let (page_url, hit_artist, hit_title, _) = best_hit?;
    let page_resp = net.get_bytes(&page_url, html_headers).await.ok()?;
    if is_cloudflare_challenge(page_resp.status, &page_resp.body) {
        tracing::warn!(
            status = page_resp.status.as_u16(),
            url = %page_url,
            "Genius lyrics page blocked by Cloudflare challenge"
        );
        return None;
    }
    if !page_resp.status.is_success() {
        tracing::debug!(
            status = page_resp.status.as_u16(),
            url = %page_url,
            "Genius lyrics page returned non-success status"
        );
        return None;
    }
    let html = page_resp.text().ok()?;
    let extracted = extract_genius_html_lyrics(&html)?;
    Some((hit_artist, hit_title, extracted))
}

/// Finds `attr="true"` or `attr='true'` (ASCII case-insensitive, zero heap allocations).
fn find_data_attr_true(s: &str, attr_name: &str) -> Option<(usize, usize)> {
    let hay = s.as_bytes();
    let needle = attr_name.as_bytes();
    let nlen = needle.len();
    if nlen == 0 || hay.len() < nlen + 7 {
        return None;
    }
    let first = needle[0].to_ascii_lowercase();
    let mut i = 0usize;
    let limit = hay.len().saturating_sub(nlen);
    while i <= limit {
        if hay[i].to_ascii_lowercase() == first
            && hay[i..i + nlen].eq_ignore_ascii_case(needle)
        {
            let mut j = i + nlen;
            while j < hay.len() && hay[j].is_ascii_whitespace() {
                j += 1;
            }
            if j < hay.len() && hay[j] == b'=' {
                j += 1;
                while j < hay.len() && hay[j].is_ascii_whitespace() {
                    j += 1;
                }
                if j + 6 <= hay.len() {
                    let q = hay[j];
                    if (q == b'"' || q == b'\'')
                        && hay[j + 1..j + 5].eq_ignore_ascii_case(b"true")
                        && hay[j + 5] == q
                    {
                        return Some((i, j + 6));
                    }
                }
            }
            i += nlen;
            continue;
        }
        i += 1;
    }
    None
}

fn is_tag_name_boundary(s: &str, idx: usize) -> bool {
    match s[idx..].chars().next() {
        Some(c) => c.is_whitespace() || c == '>' || c == '/',
        None => true,
    }
}

fn extract_genius_html_lyrics(html: &str) -> Option<String> {
    let mut out = String::new();
    let mut rest = html;
    while let Some((attr_pos, attr_end)) = find_data_attr_true(rest, "data-lyrics-container") {
        let after_attr = &rest[attr_end..];
        let Some(gt) = after_attr.find('>') else {
            break;
        };
        let tag_start = rest[..attr_pos].rfind('<').unwrap_or(attr_pos);
        let tag_head = &rest[tag_start..attr_end + gt + 1];
        let tag_name: String = tag_head
            .trim_start_matches('<')
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '-')
            .collect::<String>()
            .to_ascii_lowercase();
        let open_tok = format!("<{tag_name}");
        let close_tok = format!("</{tag_name}");

        rest = &after_attr[gt + 1..];
        let mut depth = 1i32;
        let mut i = 0usize;
        let bytes = rest.as_bytes();
        let mut block_end = rest.len();
        while i < bytes.len() {
            if bytes[i] == b'<' {
                let tail = &rest[i..];
                if tail.len() >= open_tok.len()
                    && tail[..open_tok.len()].eq_ignore_ascii_case(&open_tok)
                    && is_tag_name_boundary(tail, open_tok.len())
                {
                    // Ignore self-closing tags like `<div .../>`
                    let is_self_closing = tail
                        .find('>')
                        .is_some_and(|t_gt| tail[..t_gt].trim_end().ends_with('/'));
                    if !is_self_closing {
                        depth += 1;
                    }
                } else if tail.len() >= close_tok.len()
                    && tail[..close_tok.len()].eq_ignore_ascii_case(&close_tok)
                    && is_tag_name_boundary(tail, close_tok.len())
                {
                    depth -= 1;
                    if depth == 0 {
                        block_end = i;
                        break;
                    }
                }
            }
            i += 1;
        }
        let chunk = strip_excluded_genius_blocks(&rest[..block_end]);
        let text = strip_html_tags_preserving_breaks(&chunk);
        if !text.trim().is_empty() {
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(text.trim());
        }
        rest = &rest[block_end..];
    }
    let final_s = out.trim().to_string();
    if final_s.len() > 24 || final_s.chars().count() >= 12 {
        Some(final_s)
    } else {
        None
    }
}

/// Removes Genius non-lyric header/contributor blocks (`data-exclude-from-selection="true"` / `'true'`)
/// regardless of whether the attribute is placed on a `<div>`, `<span>`, `<button>`, `<h2>`, etc.
fn strip_excluded_genius_blocks(chunk: &str) -> String {
    if find_data_attr_true(chunk, "data-exclude-from-selection").is_none() {
        return chunk.to_string();
    }
    let mut out = String::with_capacity(chunk.len());
    let mut rest = chunk;
    while let Some((mpos, _)) = find_data_attr_true(rest, "data-exclude-from-selection") {
        let Some(open_pos) = rest[..mpos].rfind('<') else {
            break;
        };
        // Make sure we found an opening tag, not a stray `<`
        let tag_name: String = rest[open_pos + 1..]
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '-')
            .collect::<String>()
            .to_ascii_lowercase();
        if tag_name.is_empty() {
            out.push_str(&rest[..mpos + 1]);
            rest = &rest[mpos + 1..];
            continue;
        }
        out.push_str(&rest[..open_pos]);
        let after = &rest[open_pos..];
        let Some(open_gt) = after.find('>') else {
            rest = "";
            break;
        };
        if after[..open_gt].trim_end().ends_with('/') {
            rest = &after[open_gt + 1..];
            continue;
        }

        let open_tok = format!("<{tag_name}");
        let close_tok = format!("</{tag_name}");
        let mut depth = 1i32;
        let mut i = open_gt + 1;
        let bytes = after.as_bytes();
        let mut skip_end = after.len();
        while i < bytes.len() {
            if bytes[i] == b'<' {
                let tail = &after[i..];
                if tail.len() >= open_tok.len()
                    && tail[..open_tok.len()].eq_ignore_ascii_case(&open_tok)
                    && is_tag_name_boundary(tail, open_tok.len())
                {
                    let is_self_closing = tail
                        .find('>')
                        .is_some_and(|t_gt| tail[..t_gt].trim_end().ends_with('/'));
                    if !is_self_closing {
                        depth += 1;
                    }
                } else if tail.len() >= close_tok.len()
                    && tail[..close_tok.len()].eq_ignore_ascii_case(&close_tok)
                    && is_tag_name_boundary(tail, close_tok.len())
                {
                    depth -= 1;
                    if depth <= 0 {
                        skip_end = tail.find('>').map(|gt| i + gt + 1).unwrap_or(after.len());
                        break;
                    }
                }
            }
            i += 1;
        }
        rest = &after[skip_end..];
    }
    out.push_str(rest);
    out
}

fn strip_parenthesized_segments(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut depth = 0u32;
    for ch in s.chars() {
        match ch {
            '(' => depth = depth.saturating_add(1),
            ')' => {
                depth = depth.saturating_sub(1);
            }
            _ if depth == 0 => out.push(ch),
            _ => {}
        }
    }
    out
}

fn has_parenthesized_adlib(s: &str) -> bool {
    let Some(open) = s.find('(') else {
        return false;
    };
    let Some(close_rel) = s[open + 1..].find(')') else {
        return false;
    };
    let inner = s[open + 1..open + 1 + close_rel].trim();
    !inner.is_empty() && inner.chars().count() <= 48
}

/// Aligns LRCLIB/NetEase synced lines with Genius plain lyrics to restore missing vocal ad-libs
/// in parentheses (e.g., `(эй!)`, `(да)`, `(skrrt)`), preserving original timestamps.
fn enrich_synced_with_genius_adlibs(synced: &mut [LyricLine], genius_plain: &str) {
    let g_lines: Vec<(&str, Vec<String>)> = genius_plain
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && parse_section_header(l).is_none())
        .map(|l| (l, normalize_tokens(&strip_parenthesized_segments(l))))
        .filter(|(_, toks)| !toks.is_empty())
        .collect();
    if g_lines.is_empty() {
        return;
    }

    let mut cursor = 0usize;
    for line in synced.iter_mut() {
        if has_parenthesized_adlib(&line.text) {
            continue;
        }
        let core_toks = normalize_tokens(&strip_parenthesized_segments(&line.text));
        if core_toks.is_empty() {
            continue;
        }
        let search_start = cursor.saturating_sub(2);
        let search_end = (cursor + 10).min(g_lines.len());
        let mut best: Option<(usize, f64)> = None;
        for (idx, (g_raw, g_toks)) in g_lines
            .iter()
            .enumerate()
            .take(search_end)
            .skip(search_start)
        {
            let sim = strict_token_similarity(&core_toks, g_toks);
            if sim >= 0.80
                && best.is_none_or(|(_, b)| sim > b)
                && (has_parenthesized_adlib(g_raw) || sim >= 0.90)
            {
                best = Some((idx, sim));
            }
        }
        if let Some((best_idx, sim)) = best {
            cursor = best_idx + 1;
            let g_raw = g_lines[best_idx].0;
            if sim >= 0.82 && has_parenthesized_adlib(g_raw) {
                // Keep synced timestamp; clear per-word karaoke timings only if token count changed.
                let new_word_count = g_raw.split_whitespace().count();
                if !line.words.is_empty() && line.words.len() != new_word_count {
                    line.words.clear();
                }
                line.text = g_raw.to_string();
            }
        }
    }
}

fn decode_html_entities(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after = &rest[amp + 1..];
        if let Some(semi) = after.find(';')
            && semi <= 12
        {
            let entity = &after[..semi];
            let decoded: Option<char> = if let Some(hex) =
                entity.strip_prefix("#x").or_else(|| entity.strip_prefix("#X"))
            {
                u32::from_str_radix(hex, 16).ok().and_then(char::from_u32)
            } else if let Some(dec) = entity.strip_prefix('#') {
                dec.parse::<u32>().ok().and_then(char::from_u32)
            } else {
                match entity {
                    "amp" => Some('&'),
                    "quot" => Some('"'),
                    "apos" => Some('\''),
                    "lt" => Some('<'),
                    "gt" => Some('>'),
                    "nbsp" => Some(' '),
                    "mdash" => Some('—'),
                    "ndash" => Some('–'),
                    "hellip" => Some('…'),
                    "laquo" => Some('«'),
                    "raquo" => Some('»'),
                    "lsquo" => Some('‘'),
                    "rsquo" => Some('’'),
                    "ldquo" => Some('“'),
                    "rdquo" => Some('”'),
                    _ => None,
                }
            };
            if let Some(ch) = decoded {
                out.push(ch);
                rest = &after[semi + 1..];
                continue;
            }
        }
        out.push('&');
        rest = after;
    }
    out.push_str(rest);
    out
}

fn strip_html_tags_preserving_breaks(html: &str) -> String {
    // Strip HTML tags while turning `<br ...>` into `\n` and closing block tags (`</p>`, `</div>`) into `\n`.
    let mut out = String::with_capacity(html.len());
    let mut rest = html;
    let mut skip_until_tag: Option<&str> = None;

    while let Some(lt) = rest.find('<') {
        if skip_until_tag.is_none() {
            out.push_str(&rest[..lt]);
        }
        let after_lt = &rest[lt..];
        let Some(gt) = after_lt.find('>') else {
            if skip_until_tag.is_none() {
                out.push_str(after_lt);
            }
            rest = "";
            break;
        };
        let tag_body = after_lt[1..gt].trim();
        let tag_low = tag_body.to_ascii_lowercase();
        let tag_name: String = tag_low
            .trim_start_matches('/')
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '-')
            .collect();
        let is_close = tag_low.starts_with('/');

        if let Some(end_tag) = skip_until_tag {
            if is_close && tag_name == end_tag {
                skip_until_tag = None;
            }
        } else if !is_close && (tag_name == "script" || tag_name == "style") {
            skip_until_tag = Some(if tag_name == "script" {
                "script"
            } else {
                "style"
            });
        } else if tag_name == "br"
            || (is_close
                && matches!(tag_name.as_str(), "p" | "div" | "li")
                && !out.ends_with('\n')
                && !out.is_empty())
        {
            out.push('\n');
        }
        rest = &after_lt[gt + 1..];
    }
    if skip_until_tag.is_none() {
        out.push_str(rest);
    }

    let decoded = decode_html_entities(&out);
    let mut clean_lines: Vec<String> = Vec::new();
    let mut blank_run = 0usize;
    for line in decoded.lines() {
        let trimmed = line.trim_end();
        if trimmed.trim().is_empty() {
            blank_run += 1;
            if blank_run <= 1 && !clean_lines.is_empty() {
                clean_lines.push(String::new());
            }
        } else {
            blank_run = 0;
            clean_lines.push(trimmed.to_string());
        }
    }
    clean_lines.join("\n").trim().to_string()
}

fn looks_like_lyrics_in_description(desc: &str) -> bool {
    let lines: Vec<&str> = desc
        .lines()
        .map(|l| l.trim())
        .filter(|l| {
            !l.is_empty()
                && !l.starts_with("http")
                && !l.starts_with('#')
                && !l.contains("instagram.com")
                && !l.contains("t.me/")
        })
        .collect();
    if lines.len() < 8 {
        return false;
    }
    let avg_len = lines.iter().map(|l| l.chars().count()).sum::<usize>() / lines.len();
    (12..=85).contains(&avg_len)
}

fn cache_lyrics(storage: &Arc<Storage>, track_id: u64, res: &TrackLyrics) {
    if let Ok(json) = serde_json::to_string(res) {
        let _ = storage.set_lyrics_cache(track_id, &json);
    }
}

/// Scales LRC timestamps ONLY when playing a genuine Speed-Up / Slowed / Nightcore upload
/// whose matched LRC was authored for the 1.0x original duration (`|orig_dur - track_dur| > 7s`).
/// Never warps normal 1.0x tracks just because of trimmed intros/outros!
fn apply_tempo_scaling_if_needed(
    synced: &mut [LyricLine],
    orig_dur: f64,
    track_dur_secs: f64,
    is_tempo_modified: bool,
) -> f64 {
    if !is_tempo_modified || orig_dur <= 25.0 || track_dur_secs <= 15.0 {
        return 1.0;
    }
    if (orig_dur - track_dur_secs).abs() <= 6.5 {
        // LRC is ALREADY synced to this exact speed-up / slowed version!
        return 1.0;
    }
    let ratio = track_dur_secs / orig_dur;
    if !(0.56..=1.68).contains(&ratio) || (ratio - 1.0).abs() < 0.07 {
        return 1.0;
    }
    for line in synced.iter_mut() {
        line.time_secs *= ratio;
        if let Some(ref mut e) = line.end_secs {
            *e *= ratio;
        }
        for w in &mut line.words {
            w.start_secs *= ratio;
            w.end_secs *= ratio;
        }
    }
    ratio
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleans_speed_up_and_slash_tags_and_by_artist() {
        let p1 = parse_and_clean_track("monster by skillet speed up", "xxxvirg0");
        assert_eq!(p1.artist.to_lowercase(), "skillet");
        assert_eq!(p1.title.to_lowercase(), "monster");
        assert_eq!(p1.variant, TrackVariant::SpeedUp);

        let p2 = parse_and_clean_track(
            "3goth2002 - когда я вырасту ///hexxd ///accelerated $",
            "consequences",
        );
        assert_eq!(p2.artist, "3goth2002");
        assert_eq!(p2.title, "когда я вырасту");
        assert_eq!(p2.variant, TrackVariant::SpeedUp);
    }

    #[test]
    fn rejects_wrong_songs_and_detects_instrumental_breaks() {
        // Unrelated song must NEVER pass strict verification
        assert!(
            is_verified_song_match("3goth2002", "когда я вырасту", "Drake", "Gods Plan", true)
                .is_none()
        );
        assert!(
            is_verified_song_match("skillet", "monster", "Lady Gaga", "Monster", true).is_none()
        );
        assert!(is_verified_song_match("skillet", "monster", "Skillet", "Monster", true).is_some());

        // Empty [00:14.00] marks instrumental break before next verse at [00:30.00]
        let lrc = "[00:10.00]Short vocal line\n[00:13.00]\n[00:30.00]Verse after solo\n";
        let lines = parse_lrc(lrc);
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].end_secs, Some(13.0));

        let tl = TrackLyrics {
            schema_version: LYRICS_SCHEMA_VERSION,
            track_id: 1,
            synced: lines,
            plain: None,
            source: "LRCLIB".into(),
            matched_title: None,
            matched_artist: None,
            instrumental: false,
            found: true,
            identified: None,
            time_scale: 1.0,
            offset_secs: 0.0,
            alternatives: Vec::new(),
            alignment_revision: 0,
        };
        // Intro at 2.0s -> BeforeFirstLine (not marching!)
        assert!(matches!(
            tl.playback_cursor(2.0, 60.0),
            Some(LyricCursor::BeforeFirstLine { .. })
        ));
        // Singing at 11.5s -> ActiveLine
        assert!(matches!(
            tl.playback_cursor(11.5, 60.0),
            Some(LyricCursor::ActiveLine { idx: 0, .. })
        ));
        // Instrumental solo at 20.0s -> InstrumentalBreak (stopped marching!)
        assert!(matches!(
            tl.playback_cursor(20.0, 60.0),
            Some(LyricCursor::InstrumentalBreak {
                prev_idx: 0,
                next_idx: Some(1),
                ..
            })
        ));
    }

    #[test]
    fn parse_lrc_handles_multi_timestamps_sorting_and_millisecond_formats() {
        let lrc = "\
[ar:Demo Artist]
[ti:Demo Track]
[00:15.500]Second chorus
[00:05.25][00:25.75]Repeated hook
[00:01.5]Opening line
";
        let lines = parse_lrc(lrc);
        assert_eq!(lines.len(), 4);
        assert!((lines[0].time_secs - 1.5).abs() < 0.01);
        assert_eq!(lines[0].text, "Opening line");
        assert!((lines[1].time_secs - 5.25).abs() < 0.01);
        assert_eq!(lines[1].text, "Repeated hook");
        assert!((lines[2].time_secs - 15.5).abs() < 0.01);
        assert_eq!(lines[2].text, "Second chorus");
        assert!((lines[3].time_secs - 25.75).abs() < 0.01);
        assert_eq!(lines[3].text, "Repeated hook");
    }

    #[test]
    fn parse_lrc_preserves_sections_and_applies_global_offset() {
        let lrc = "\
[00:05.00] [Интро]
[00:06.00] First intro line
[Припев]
[00:12.00] Chorus line
[offset:1000]
";
        let lines = parse_lrc(lrc);
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].section.as_deref(), Some("Интро"));
        assert!((lines[0].time_secs - 5.0).abs() < 0.01);
        assert_eq!(lines[1].section.as_deref(), Some("Припев"));
        assert!((lines[1].time_secs - 11.0).abs() < 0.01);
    }

    #[test]
    fn normalize_plain_merges_multiline_bracket_headers() {
        let plain = "[Scally Milano - Недоволен\nковбойкликера]\n[Куплет]\nСтрока 1";
        let out = normalize_plain_lyrics_lines(plain);
        assert_eq!(out[0], "[Scally Milano - Недоволен ковбойкликера]");
        assert_eq!(out[1], "[Куплет]");
        assert_eq!(out[2], "Строка 1");
        assert_eq!(parse_section_header(&out[1]).unwrap().kind, LyricSectionKind::Verse);
        assert_eq!(parse_section_header("[Припев]").unwrap().kind, LyricSectionKind::Chorus);
    }

    #[test]
    fn genius_adlib_enrichment_and_header_stripping_work() {
        let html = r#"<div data-lyrics-container="true"><div data-exclude-from-selection="true">12 ContributorsTrack Lyrics</div>[Припев]<br/>Много номеров, телефонов много (эй, да!)<br/>Один номер для мамы, а второй для блока (skrrt)</div>"#;
        let extracted = extract_genius_html_lyrics(html).expect("should extract");
        assert!(!extracted.contains("Contributors"));
        assert!(extracted.contains("(эй, да!)"));
        assert!(extracted.contains("(skrrt)"));

        let mut synced = vec![
            LyricLine {
                time_secs: 10.0,
                end_secs: None,
                text: "Много номеров, телефонов много".into(),
                words: Vec::new(),
                section: None,
            },
            LyricLine {
                time_secs: 14.0,
                end_secs: None,
                text: "Один номер для мамы, а второй для блока".into(),
                words: Vec::new(),
                section: None,
            },
        ];
        enrich_synced_with_genius_adlibs(&mut synced, &extracted);
        assert_eq!(synced[0].text, "Много номеров, телефонов много (эй, да!)");
        assert_eq!(synced[1].text, "Один номер для мамы, а второй для блока (skrrt)");
        assert!((synced[0].time_secs - 10.0).abs() < 1e-6);
    }

    #[test]
    fn rejects_wrong_artist_for_short_titles_and_matches_uploader_slug() {
        // Exact bug reported by user: "До утра" by "LIL KRYSTALLL" (no "Artist - " prefix)
        // must NEVER accept unrelated Russian songs with the same title!
        let mut t1 = Track {
            title: "До утра".into(),
            ..Default::default()
        };
        t1.user.username = "LIL KRYSTALLL".into();
        t1.user.permalink_url = Some("https://soundcloud.com/lilkrystalll".into());
        let p1 = parse_and_clean_track(&t1.title, t1.user.display_name());
        let a1 = extract_track_artists(&t1, &p1);

        assert!(!p1.artist_from_title);
        assert!(
            is_verified_song_match_any(&a1, &p1.title, "Сергей Лазарев", "До утра", false)
                .is_none()
        );
        assert!(
            is_verified_song_match_any(&a1, &p1.title, "ANIKV", "До утра", false).is_none()
        );
        assert!(
            is_verified_song_match_any(&a1, &p1.title, "LIL KRYSTALLL", "До утра", false)
                .is_some()
        );
        assert!(
            is_verified_song_match_any(&a1, &p1.title, "lilkrystalll", "До утра", false)
                .is_some()
        );

        // Fan-reupload channel "SOURCE MUSIC" with short title "Детка, прости":
        // reject unrelated pop artists when no description/tag artist hint exists.
        let mut t2 = Track {
            title: "Детка, прости".into(),
            ..Default::default()
        };
        t2.user.username = "SOURCE MUSIC".into();
        let p2 = parse_and_clean_track(&t2.title, t2.user.display_name());
        let a2 = extract_track_artists(&t2, &p2);
        assert!(
            is_verified_song_match_any(&a2, &p2.title, "Руки Вверх!", "Детка, прости", false)
                .is_none()
        );
        assert!(
            is_verified_song_match_any(&a2, &p2.title, "DJ Music", "Детка, прости", false)
                .is_none()
        );

        // When the reupload channel lists the real artist in description/tags, match ONLY that artist.
        t2.description = Some("Исполнитель: OG Buda\nprod. by someone".into());
        let a2_hinted = extract_track_artists(&t2, &p2);
        assert!(
            is_verified_song_match_any(&a2_hinted, &p2.title, "OG Buda", "Детка, прости", false)
                .is_some()
        );
        assert!(
            is_verified_song_match_any(
                &a2_hinted,
                &p2.title,
                "Руки Вверх!",
                "Детка, прости",
                false
            )
            .is_none()
        );
    }

    #[test]
    fn swapped_cyrillic_title_and_relaxed_duration_match_properly() {
        // SoundCloud track named "До утра — LIL KRYSTALLL" (title BEFORE artist)
        let p = parse_and_clean_track("До утра — LIL KRYSTALLL", "random_reupload");
        assert!(p.artist_from_title);
        assert_eq!(p.artist, "До утра");
        assert_eq!(p.title, "LIL KRYSTALLL");
        assert!(
            p.fallback_queries
                .iter()
                .any(|(a, t)| a == "LIL KRYSTALLL" && t == "До утра"),
            "fallback_queries must contain swapped (artist, title)"
        );

        // Strict pass with allow_swap succeeds on swapped candidate
        assert!(
            is_verified_song_match_allow_swap(
                &p.artist,
                &p.title,
                "LIL KRYSTALLL",
                "До утра",
                true,
                p.artist_from_title
            )
            .is_some()
        );

        // Even with >40s duration mismatch (extended intro / rip), candidate is NOT dropped!
        let mut seen = std::collections::HashSet::new();
        let long_intro = LrcLibResponse {
            track_name: Some("До утра".into()),
            artist_name: Some("LIL KRYSTALLL".into()),
            duration: Some(185.0),
            has_word_sync: false,
            plain_lyrics: Some("До утра горит свет".into()),
            synced_lyrics: Some("[00:10.00]До утра горит свет".into()),
            lyricsfile: None,
        };
        let scored = score_lrclib_candidates(
            vec![long_intro],
            &p.artist,
            &p.title,
            &p.artist,
            &p.title,
            std::slice::from_ref(&p.artist),
            true,
            true,
            false,
            135.0, // 50s difference!
            false,
            &mut seen,
        );
        assert_eq!(scored.len(), 1);
        assert_eq!(scored[0].1.artist, "LIL KRYSTALLL");
        assert_eq!(scored[0].1.title, "До утра");

        // Closer-duration match beats distant-duration match
        let mut seen2 = std::collections::HashSet::new();
        let far = LrcLibResponse {
            track_name: Some("До утра".into()),
            artist_name: Some("LIL KRYSTALLL".into()),
            duration: Some(185.0),
            has_word_sync: false,
            plain_lyrics: Some("До утра".into()),
            synced_lyrics: Some("[00:10.00]До утра".into()),
            lyricsfile: None,
        };
        let exact = LrcLibResponse {
            track_name: Some("До утра".into()),
            artist_name: Some("LIL KRYSTALLL".into()),
            duration: Some(136.0),
            has_word_sync: false,
            plain_lyrics: Some("До утра".into()),
            synced_lyrics: Some("[00:10.00]До утра".into()),
            lyricsfile: None,
        };
        let mut both = score_lrclib_candidates(
            vec![far, exact],
            &p.artist,
            &p.title,
            &p.artist,
            &p.title,
            std::slice::from_ref(&p.artist),
            true,
            true,
            false,
            135.0,
            false,
            &mut seen2,
        );
        both.sort_by_key(|a| std::cmp::Reverse(a.0));
        dedup_and_apply_consensus(&mut both);
        assert_eq!(both.len(), 1);
        assert_eq!(both[0].1.duration_secs, Some(136.0));
        assert_eq!(both[0].1.match_badge, "✓ точная длина");
    }

    #[test]
    fn line_only_lrc_never_generates_fake_word_fills() {
        let plain_lrc = TrackLyrics {
            schema_version: LYRICS_SCHEMA_VERSION,
            track_id: 1,
            synced: vec![LyricLine {
                time_secs: 10.0,
                end_secs: Some(14.0),
                text: "Быстрая читка без пословных таймкодов".into(),
                words: Vec::new(),
                section: None,
            }],
            plain: None,
            source: "LRCLIB".into(),
            matched_title: None,
            matched_artist: None,
            instrumental: false,
            found: true,
            identified: None,
            time_scale: 1.0,
            offset_secs: 0.0,
            alternatives: Vec::new(),
            alignment_revision: 0,
        };
        match plain_lrc.playback_cursor(12.0, 60.0) {
            Some(LyricCursor::ActiveLine {
                idx: 0, word_fills, ..
            }) => assert!(word_fills.is_empty(), "must not synthesize fake word timings"),
            other => panic!("expected ActiveLine, got {other:?}"),
        }

        // Genuine ELRC word timestamps DO produce real per-word fills.
        let elrc = TrackLyrics {
            synced: vec![LyricLine {
                time_secs: 10.0,
                end_secs: Some(12.0),
                text: "Раз два".into(),
                words: vec![
                    LyricWord {
                        start_secs: 10.0,
                        end_secs: 10.8,
                        text: "Раз".into(),
                    },
                    LyricWord {
                        start_secs: 10.8,
                        end_secs: 12.0,
                        text: "два".into(),
                    },
                ],
                section: None,
            }],
            ..plain_lrc
        };
        match elrc.playback_cursor(11.0, 60.0) {
            Some(LyricCursor::ActiveLine {
                idx: 0, word_fills, ..
            }) => {
                assert_eq!(word_fills.len(), 2);
                assert!(word_fills[0] > 0.99);
                assert!(word_fills[1] > 0.0 && word_fills[1] < 0.5);
            }
            other => panic!("expected ActiveLine with real word fills, got {other:?}"),
        }
    }

    #[test]
    fn strips_feat_prod_official_slowed_reverb_nightcore_and_pipes() {
        let p = parse_and_clean_track(
            "LIL KRYSTALLL | До утра feat. OG Buda (prod. by Beats) [Official Video] slowed + reverb",
            "reupload",
        );
        assert!(p.artist_from_title);
        assert_eq!(p.artist, "LIL KRYSTALLL");
        assert_eq!(p.title, "До утра");
        assert_eq!(p.variant, TrackVariant::Slowed);

        let p2 = parse_and_clean_track(
            "Artist - Track Name ft. Guest (Official Audio) nightcore",
            "channel",
        );
        assert_eq!(p2.artist, "Artist");
        assert_eq!(p2.title, "Track Name");
        assert_eq!(p2.variant, TrackVariant::Nightcore);

        let p3 = parse_and_clean_track("Track | Official Video", "MyArtist");
        assert_eq!(p3.artist, "MyArtist");
        assert_eq!(p3.title, "Track");
    }

    #[test]
    fn fuzzy_levenshtein_and_token_ranking_cyrillic_and_latin() {
        // ё -> е normalization + minor typo
        assert!(fuzzy_song_match("Фараон", "Черный лес", "PHARAOH", "Чёрный лес").is_none());
        let sim_yo = fuzzy_song_match("Ёлка", "Прованс", "Елка", "Прованс")
            .expect("ё/е should match");
        assert!(sim_yo > 0.90);

        // Spaceless handle + slight typo ("LIL KRYSTAL" vs "LIL KRYSTALLL")
        let sim_typo = fuzzy_song_match("До утра", "LIL KRYSTAL", "LIL KRYSTALLL", "До утра")
            .expect("swapped + typo should fuzzy-match");
        assert!(sim_typo > 0.80);

        // Combined split field mismatch ("LIL" / "KRYSTALLL - До утра")
        let sim_combined = fuzzy_song_match("До утра", "LIL KRYSTALLL", "LIL", "KRYSTALLL - До утра")
            .expect("combined string match should succeed");
        assert!(sim_combined > 0.65);

        // Unrelated songs MUST still be rejected
        assert!(fuzzy_song_match("skillet", "monster", "Lady Gaga", "Monster").is_none());
        assert!(fuzzy_song_match("LIL KRYSTALLL", "До утра", "Сергей Лазарев", "До утра").is_none());
        assert!(fuzzy_song_match("3goth2002", "когда я вырасту", "Drake", "Gods Plan").is_none());

        // Fuzzy fallback pass returns typo candidate (non-substring edit) when strict finds nothing
        let mut seen = std::collections::HashSet::new();
        let typo_item = LrcLibResponse {
            track_name: Some("До утры".into()),
            artist_name: Some("LIL KRISTALLL".into()),
            duration: Some(180.0),
            has_word_sync: false,
            plain_lyrics: Some("До утра".into()),
            synced_lyrics: Some("[00:12.00]До утра".into()),
            lyricsfile: None,
        };
        let fallback = score_lrclib_candidates(
            vec![typo_item],
            "До утра",
            "LIL KRYSTALLL",
            "До утра",
            "LIL KRYSTALLL",
            &["До утра".into()],
            true,
            true,
            false,
            130.0,
            false,
            &mut seen,
        );
        assert_eq!(fallback.len(), 1);
        assert_eq!(fallback[0].1.match_badge, "⚠ длина ±50с");
    }

    #[test]
    fn reupload_metadata_extraction_prioritizes_real_artist_over_channel() {
        let mut t = Track {
            title: "На мазе".into(),
            publisher_metadata: Some(crate::models::PublisherMetadata {
                artist: Some("Платина".into()),
                ..Default::default()
            }),
            ..Default::default()
        };
        t.user.username = "Painhub".into();
        let p = parse_and_clean_track(&t.title, t.user.display_name());
        let artists = extract_track_artists(&t, &p);
        assert_eq!(artists.first().map(String::as_str), Some("Платина"));

        // Description + tags fallback when publisher_metadata is absent
        let mut t2 = Track {
            title: "На мазе".into(),
            description: Some("archive reupload #Платина #rap".into()),
            ..Default::default()
        };
        t2.user.username = "Русская Рэп-Сцена".into();
        let p2 = parse_and_clean_track(&t2.title, t2.user.display_name());
        let artists2 = extract_track_artists(&t2, &p2);
        assert_eq!(artists2.first().map(String::as_str), Some("Платина"));

        // Title pattern `Title (by Artist)`
        let p3 = parse_and_clean_track("На мазе (by Платина)", "Painhub");
        assert!(p3.artist_from_title);
        assert_eq!(p3.artist, "Платина");
        assert_eq!(p3.title, "На мазе");
    }

    #[test]
    fn title_only_duration_and_script_scoring_matches_reupload() {
        // Exact Cyrillic title + duration within 2s + synced lyrics -> high score
        let good = score_title_only_candidate(
            "На мазе",
            "На мазе",
            "Платина",
            142.0,
            Some(144.0),
            true,
            false,
        )
        .expect("exact Cyrillic + duration match should pass");
        // Duration 8s off -> lower score than 2s off
        let worse_dur = score_title_only_candidate(
            "На мазе",
            "На мазе",
            "Платина",
            142.0,
            Some(150.0),
            true,
            false,
        )
        .expect("8s off should still score lower");
        assert!(good > worse_dur);

        // Wild duration mismatch (>25s) -> rejected!
        assert!(
            score_title_only_candidate(
                "На мазе",
                "На мазе",
                "Платина",
                142.0,
                Some(200.0),
                true,
                false,
            )
            .is_none()
        );

        // Unrelated Latin homograph for Cyrillic track with non-identical duration -> rejected!
        assert!(
            score_title_only_candidate(
                "На мазе",
                "Ha Maze",
                "Random DJ",
                142.0,
                Some(148.0),
                true,
                false,
            )
            .is_none()
        );
    }

    #[test]
    fn negative_cache_expires_after_ttl_and_invalidates_on_version_bump() {
        let now = 10_000_i64;
        let miss = TrackLyrics::not_found(7, None);
        // Fresh miss within 15 min TTL -> reused
        assert!(should_use_cached_lyrics(&miss, now - 60, now, false, false));
        // Expired miss (>= 15 min) -> MUST re-fetch
        assert!(!should_use_cached_lyrics(
            &miss,
            now - NEGATIVE_CACHE_TTL_SECS,
            now,
            false,
            false
        ));
        // Old parser version miss -> MUST re-fetch even if fresh
        let mut old_miss = miss.clone();
        old_miss.schema_version = LYRICS_PARSER_VERSION - 1;
        assert!(!should_use_cached_lyrics(
            &old_miss,
            now - 5,
            now,
            false,
            false
        ));
        // Positive hit stays cached even after days
        let mut hit = miss;
        hit.found = true;
        assert!(should_use_cached_lyrics(
            &hit,
            now - 86_400 * 30,
            now,
            false,
            false
        ));
        // Force refresh or custom query bypasses cache
        assert!(!should_use_cached_lyrics(&hit, now - 5, now, true, false));
        assert!(!should_use_cached_lyrics(&hit, now - 5, now, false, true));
    }

    #[test]
    fn multi_artist_title_takes_priority_over_uploader_and_rejects_foreign_artists() {
        // Real bug: "luvdakash, August - Расстояние" uploaded by "patr1koneeeeee"
        // must extract ["luvdakash", "August"], ignore uploader, and reject foreign songs!
        let mut track = Track {
            title: "luvdakash, August - Расстояние".into(),
            ..Default::default()
        };
        track.user.username = "patr1koneeeeee".into();

        let parsed = parse_and_clean_track(&track.title, track.user.display_name());
        assert!(parsed.artist_from_title);
        assert_eq!(parsed.title, "Расстояние");
        assert_eq!(parsed.artists, vec!["luvdakash", "August"]);

        let extracted = extract_track_artists(&track, &parsed);
        assert_eq!(extracted, vec!["luvdakash", "August"]);
        // Uploader must NOT leak into fallback_queries or blank title-only fallback
        assert!(
            !parsed
                .fallback_queries
                .iter()
                .any(|(a, _)| a.eq_ignore_ascii_case("patr1koneeeeee"))
        );
        assert!(
            !parsed
                .fallback_queries
                .iter()
                .any(|(a, t)| a.is_empty() && t == "Расстояние")
        );
        assert!(
            parsed
                .fallback_queries
                .iter()
                .any(|(a, t)| a == "luvdakash" && t == "Расстояние")
        );
        assert!(
            parsed
                .fallback_queries
                .iter()
                .any(|(a, t)| a == "August" && t == "Расстояние")
        );

        // Foreign artist with exact title match MUST be rejected
        assert!(
            is_verified_song_match_any_allow_swap(
                &extracted,
                &parsed.title,
                "Сергей Лазарев",
                "Расстояние",
                true,
                true,
            )
            .is_none()
        );
        assert!(
            is_verified_song_match_any_allow_swap(
                &extracted,
                &parsed.title,
                "patr1koneeeeee",
                "Расстояние",
                true,
                true,
            )
            .is_none()
        );

        // Matching ANY extracted artist (single or combined) MUST be accepted
        assert!(
            is_verified_song_match_any_allow_swap(
                &extracted,
                &parsed.title,
                "luvdakash",
                "Расстояние",
                true,
                true,
            )
            .is_some()
        );
        assert!(
            is_verified_song_match_any_allow_swap(
                &extracted,
                &parsed.title,
                "August",
                "Расстояние",
                true,
                true,
            )
            .is_some()
        );
        assert!(
            is_verified_song_match_any_allow_swap(
                &extracted,
                &parsed.title,
                "luvdakash & August",
                "Расстояние",
                true,
                true,
            )
            .is_some()
        );

        // LRCLIB scorer (including Pass 2 fuzzy fallback) must reject foreign artist
        let mut seen = std::collections::HashSet::new();
        let foreign = LrcLibResponse {
            track_name: Some("Расстояние".into()),
            artist_name: Some("Вася Пупкин".into()),
            duration: Some(150.0),
            has_word_sync: false,
            plain_lyrics: Some("чужой текст про расстояние".into()),
            synced_lyrics: Some("[00:10.00]чужой текст про расстояние".into()),
            lyricsfile: None,
        };
        let scored_foreign = score_lrclib_candidates(
            vec![foreign],
            &parsed.artist,
            &parsed.title,
            &parsed.artist,
            &parsed.title,
            &extracted,
            true,
            true,
            false,
            150.0,
            false,
            &mut seen,
        );
        assert!(scored_foreign.is_empty());

        // Long 4-word title with wrong artist MUST still be rejected when artist_is_strict == true
        assert!(
            is_verified_song_match(
                "luvdakash",
                "это очень длинное название",
                "Другой Артист",
                "это очень длинное название",
                true,
            )
            .is_none()
        );
    }

    #[test]
    fn fendiglock_em_dash_parsing_and_cyrillic_url_encoding() {
        let p = parse_and_clean_track("FENDIGLOCK — В очередной раз", "some_channel");
        assert!(p.artist_from_title);
        assert_eq!(p.artist, "FENDIGLOCK");
        assert_eq!(p.artists, vec!["FENDIGLOCK"]);
        assert_eq!(p.title, "В очередной раз");

        let q = format!("{} {}", p.artist, p.title);
        let encoded = url_encode(&q);
        assert_eq!(
            encoded,
            "FENDIGLOCK%20%D0%92%20%D0%BE%D1%87%D0%B5%D1%80%D0%B5%D0%B4%D0%BD%D0%BE%D0%B9%20%D1%80%D0%B0%D0%B7"
        );
        assert!(!encoded.contains(' '));
        assert!(!encoded.contains('В'));
        assert!(!encoded.contains('+'));
    }

    #[test]
    fn splits_all_multi_artist_separators_and_strips_prod() {
        assert_eq!(
            split_multi_artists("luvdakash, August"),
            vec!["luvdakash", "August"]
        );
        assert_eq!(
            split_multi_artists("Drake & Future"),
            vec!["Drake", "Future"]
        );
        assert_eq!(
            split_multi_artists("Travis Scott x Young Thug"),
            vec!["Travis Scott", "Young Thug"]
        );
        assert_eq!(
            split_multi_artists("OG Buda × MAYOT"),
            vec!["OG Buda", "MAYOT"]
        );
        assert_eq!(
            split_multi_artists("Artist A feat. Artist B"),
            vec!["Artist A", "Artist B"]
        );
        assert_eq!(
            split_multi_artists("Artist A ft. Artist B featuring Artist C"),
            vec!["Artist A", "Artist B", "Artist C"]
        );
        // `prod.` credits must be stripped, never added as vocal artists!
        assert_eq!(
            split_multi_artists("luvdakash, August prod. by Beatmaker"),
            vec!["luvdakash", "August"]
        );
        // `x` inside artist names must NOT be split
        assert_eq!(split_multi_artists("xxxvirg0"), vec!["xxxvirg0"]);
        assert_eq!(split_multi_artists("Alex & Max"), vec!["Alex", "Max"]);

        // Featured artist inside title brackets is preserved in `parsed.artists`
        let p = parse_and_clean_track("luvdakash - Расстояние (feat. August) [prod. by Beat]", "uploader");
        assert_eq!(p.title, "Расстояние");
        assert_eq!(p.artists, vec!["luvdakash", "August"]);
    }

    #[test]
    fn translit_tolerant_artist_match_accepts_equiv_and_rejects_unrelated() {
        assert!(artist_similarity("Платина", "Platina") >= 0.90);
        assert!(artist_similarity("Моргенштерн", "Morgenshtern") >= 0.90);
        assert!(artist_similarity("Скриптонит", "Skriptonit") >= 0.90);
        assert!(artist_similarity("luvdakash", "LUVDAKASH") >= 0.99);
        // Unrelated artists must stay rejected
        assert!(artist_similarity("Платина", "Drake") < 0.30);
        assert!(artist_similarity("luvdakash", "Сергей Лазарев") < 0.30);
    }

    #[test]
    fn genius_html_extraction_handles_nested_exclusions_br_variants_and_entities() {
        let html = r#"
        <html><body>
        <div class="Lyrics__Container" data-lyrics-container='true'>
            <div data-exclude-from-selection="true">
                <div class="Header__Title"><h2>42 Contributors</h2></div>
                <button>Translations</button>
            </div>
            <span data-exclude-from-selection='true'>Read More</span>
            [Куплет 1]<br>
            Don&#x27;t stop &amp; keep going &#8212; &#1088;&#1072;&#1079;<BR/>
            <a href="/123"><span>В очередной раз</span></a><br class="x" />
            Второй кусок текста &laquo;привет&raquo;
        </div>
        <div data-lyrics-container="true">
            <div data-exclude-from-selection="true">Embed</div>
            [Припев]<br />
            Финальная строка &#8217;26
        </div>
        </body></html>
        "#;
        let extracted = extract_genius_html_lyrics(html).expect("should extract Genius HTML");
        assert!(!extracted.contains("Contributors"));
        assert!(!extracted.contains("Translations"));
        assert!(!extracted.contains("Read More"));
        assert!(!extracted.contains("Embed"));
        assert!(extracted.contains("[Куплет 1]"));
        assert!(extracted.contains("Don't stop & keep going — раз"));
        assert!(extracted.contains("В очередной раз"));
        assert!(extracted.contains("Второй кусок текста «привет»"));
        assert!(extracted.contains("[Припев]"));
        assert!(extracted.contains("Финальная строка ’26"));
    }

    #[test]
    fn genius_json_pick_supports_multi_artist_and_both_api_shapes() {
        let multi_resp: Value = serde_json::from_str(
            r#"{
                "response": {
                    "sections": [{
                        "type": "song",
                        "hits": [
                            {
                                "type": "song",
                                "result": {
                                    "url": "https://genius.com/Other-rasstoyanie-lyrics",
                                    "title": "Расстояние",
                                    "artist_names": "Другой Артист",
                                    "primary_artist": { "name": "Другой Артист" }
                                }
                            },
                            {
                                "type": "song",
                                "result": {
                                    "url": "https://genius.com/Luvdakash-and-august-rasstoyanie-lyrics",
                                    "title": "Расстояние",
                                    "artist_names": "luvdakash & August",
                                    "primary_artist": { "name": "luvdakash" },
                                    "featured_artists": [{ "name": "August" }]
                                }
                            }
                        ]
                    }]
                }
            }"#,
        )
        .unwrap();

        let want = vec!["luvdakash".to_string(), "August".to_string()];
        let hit = pick_best_genius_hit(
            &multi_resp,
            "luvdakash, August",
            &want,
            "Расстояние",
            true,
            true,
            false,
        )
        .expect("should match luvdakash & August");
        assert!(hit.0.contains("Luvdakash-and-august"));
        assert_eq!(hit.1, "luvdakash & August");

        // `/api/search` shape (`response.hits[]`) for FENDIGLOCK Cyrillic title
        let search_resp: Value = serde_json::from_str(
            r#"{
                "response": {
                    "hits": [{
                        "type": "song",
                        "result": {
                            "url": "https://genius.com/Fendiglock-v-ocherednoy-raz-lyrics",
                            "title": "В очередной раз",
                            "artist_names": "FENDIGLOCK",
                            "primary_artist": { "name": "FENDIGLOCK" }
                        }
                    }]
                }
            }"#,
        )
        .unwrap();
        let f_want = vec!["FENDIGLOCK".to_string()];
        let f_hit = pick_best_genius_hit(
            &search_resp,
            "FENDIGLOCK",
            &f_want,
            "В очередной раз",
            true,
            true,
            false,
        )
        .expect("should match FENDIGLOCK Cyrillic hit");
        assert_eq!(f_hit.1, "FENDIGLOCK");
        assert_eq!(f_hit.2, "В очередной раз");

        // Foreign-only response MUST return None when artist is strict
        let foreign_only: Value = serde_json::from_str(
            r#"{
                "response": {
                    "hits": [{
                        "type": "song",
                        "result": {
                            "url": "https://genius.com/Foreign-rasstoyanie-lyrics",
                            "title": "Расстояние",
                            "artist_names": "Неизвестный Певец",
                            "primary_artist": { "name": "Неизвестный Певец" }
                        }
                    }]
                }
            }"#,
        )
        .unwrap();
        assert!(
            pick_best_genius_hit(
                &foreign_only,
                "luvdakash, August",
                &want,
                "Расстояние",
                true,
                true,
                false,
            )
            .is_none()
        );
    }

    #[test]
    fn fuzzy_match_handles_double_char_typo_gloss_and_rejects_genius_translation() {
        assert_eq!(collapse_double_chars("расстояние"), "растояние");
        assert_eq!(strip_parens_text("Расстояние (Distance)"), "Расстояние ");
        assert!(fuzzy_field_similarity("растояние", "Расстояние (Distance)") >= 0.95);

        let resp: Value = serde_json::from_str(
            r#"{
                "response": {
                    "hits": [
                        {
                            "type": "song",
                            "result": {
                                "url": "https://genius.com/Genius-english-translations-luvdakash-distance-english-translation-lyrics",
                                "title": "luvdakash & AUGUST - Расстояние (Distance) (English Translation)",
                                "artist_names": "Genius English Translations",
                                "primary_artist": { "name": "Genius English Translations" }
                            }
                        },
                        {
                            "type": "song",
                            "result": {
                                "url": "https://genius.com/Luvdakash-and-august-distance-lyrics",
                                "title": "Расстояние (Distance)",
                                "artist_names": "luvdakash & AUGUST",
                                "primary_artist": { "name": "luvdakash" },
                                "featured_artists": [{ "name": "AUGUST" }]
                            }
                        }
                    ]
                }
            }"#,
        )
        .unwrap();

        let want = vec!["luvdakash".to_string(), "august".to_string()];
        for manual_override in [false, true] {
            let hit = pick_best_genius_hit(
                &resp,
                "luvdakash, august",
                &want,
                "растояние",
                true,
                true,
                manual_override,
            )
            .expect("should match luvdakash & AUGUST despite typo and English gloss");
            assert_eq!(
                hit.0,
                "https://genius.com/Luvdakash-and-august-distance-lyrics"
            );
            assert_eq!(hit.2, "Расстояние (Distance)");
        }
    }

    #[test]
    fn waveform_auto_offset_detects_leading_silence_and_guards_edges() {
        let mut samples = vec![0.0_f32; 100];
        // Single transient click should NOT break leading silence detection
        samples[2] = 25.0;
        // Real audio starts at sample 5 (5% of 100s = 5.0s)
        for s in &mut samples[5..] {
            *s = 90.0;
        }
        let silence = detect_leading_silence_secs(&samples, 140.0, 100.0);
        assert!((silence - 5.0).abs() < 0.01, "got {silence}");

        // Valid extra duration gap (100s SC upload vs 95s LRCLIB) -> negative offset delays lyrics
        let off = compute_auto_lyrics_offset_secs(100.0, Some(95.0), Some(10.0), silence);
        assert!((off + 5.0).abs() < 0.01, "expected -5.0, got {off}");

        // Clamped to extra_dur + 0.5
        let clamped = compute_auto_lyrics_offset_secs(100.0, Some(98.0), Some(10.0), 5.0);
        assert!((clamped + 2.5).abs() < 0.01, "expected -2.5, got {clamped}");

        // Gap too small (< 0.8s) -> no offset
        assert_eq!(
            compute_auto_lyrics_offset_secs(100.0, Some(99.5), Some(10.0), 2.0),
            0.0
        );
        // Silence too short (< 0.45s) -> no offset
        assert_eq!(
            compute_auto_lyrics_offset_secs(100.0, Some(95.0), Some(10.0), 0.2),
            0.0
        );
        // Missing winner duration -> no offset
        assert_eq!(compute_auto_lyrics_offset_secs(100.0, None, Some(10.0), 2.0), 0.0);
    }

    #[test]
    fn parses_lrclib_lyricsfile_word_timestamps() {
        let lf = "\
version: '1.0'
lines:
- text: I've been tryna call
  start_ms: 27880
  end_ms: 30400
  words:
  - text: 'I''ve '
    start_ms: 27919
  - text: 'been '
    start_ms: 28308
  - text: 'tryna '
    start_ms: 28599
  - text: call
    start_ms: 28910
";
        let lines = parse_lrclib_lyricsfile(lf);
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].text, "I've been tryna call");
        assert!((lines[0].time_secs - 27.88).abs() < 0.01);
        assert_eq!(lines[0].end_secs, Some(30.4));
        assert_eq!(lines[0].words.len(), 4);
        assert!((lines[0].words[0].start_secs - 27.919).abs() < 0.01);
    }

    #[test]
    fn dedup_collapses_clones_and_consensus_beats_shifted_outlier() {
        let mk_lines = |shift: f64| -> Vec<LyricLine> {
            (0..6)
                .map(|i| LyricLine {
                    time_secs: 10.0 + i as f64 * 4.0 + shift,
                    end_secs: None,
                    text: format!("Строка номер {i} в песне"),
                    words: Vec::new(),
                    section: None,
                })
                .collect()
        };
        let mk_cand = |artist: &str, dur: f64, shift: f64| LyricCandidate {
            title: "Song".into(),
            artist: artist.into(),
            source: "LRCLIB".into(),
            duration_secs: Some(dur),
            match_badge: "✓ точная длина".into(),
            synced: mk_lines(shift),
            plain: None,
            time_scale: 1.0,
        };
        let mut cands = vec![
            (920, mk_cand("Artist", 140.0, 12.5)), // shifted outlier with slightly higher base score
            (900, mk_cand("Artist", 140.0, 0.0)),  // real consensus #1
            (895, mk_cand("Artist feat. X", 140.0, 0.02)), // near-duplicate clone of #1 (should dedup)
            (890, mk_cand("Artist", 141.0, 0.25)), // distinct slightly different copy agreeing with #1
            (885, mk_cand("Kugou", 140.0, 0.4)),   // independent Kugou copy agreeing with #1
        ];
        // Make #3 have slightly different line count/text fingerprint so it stays distinct for consensus
        cands[3].1.synced.push(LyricLine {
            time_secs: 35.0,
            end_secs: None,
            text: "Аутро строчка".into(),
            words: Vec::new(),
            section: None,
        });
        cands[4].1.synced.push(LyricLine {
            time_secs: 35.2,
            end_secs: None,
            text: "Финальная строчка".into(),
            words: Vec::new(),
            section: None,
        });

        dedup_and_apply_consensus(&mut cands);
        // Clone (0.02s diff, identical structure) collapsed -> 4 distinct entries remain
        assert_eq!(cands.len(), 4);
        // Consensus cluster (~0.0s) beats isolated +12.5s outlier!
        assert!((cands[0].1.synced[0].time_secs - 10.0).abs() < 0.6);
    }

    #[test]
    fn non_speed_variants_never_trigger_tempo_scaling() {
        assert!(is_speed_variant(TrackVariant::SpeedUp));
        assert!(is_speed_variant(TrackVariant::Slowed));
        assert!(is_speed_variant(TrackVariant::Nightcore));
        assert!(!is_speed_variant(TrackVariant::Reverb));
        assert!(!is_speed_variant(TrackVariant::Remix));
        assert!(!is_speed_variant(TrackVariant::BassBoosted));
        assert_eq!(compute_speed_ratio(Some(160.0), 176.0, TrackVariant::Remix, None), 1.0);
        assert_eq!(compute_speed_ratio(Some(160.0), 176.0, TrackVariant::Reverb, None), 1.0);
    }

    #[test]
    fn strip_kugou_metadata_lines_removes_header_credits() {
        let lines = vec![
            LyricLine { time_secs: 0.0, end_secs: None, text: "Monster - Skillet".into(), words: Vec::new(), section: None },
            LyricLine { time_secs: 1.2, end_secs: None, text: "Written by：John Cooper".into(), words: Vec::new(), section: None },
            LyricLine { time_secs: 14.8, end_secs: None, text: "The secret side of me".into(), words: Vec::new(), section: None },
        ];
        let cleaned = strip_kugou_metadata_lines(lines);
        assert_eq!(cleaned.len(), 1);
        assert_eq!(cleaned[0].text, "The secret side of me");
    }

    #[test]
    fn pcm_aligner_detects_shifted_vocal_bursts() {
        let sr = 16_000u32;
        let dur_secs = 24.0_f64;
        let n_frames = (sr as f64 * dur_secs) as usize;
        let mut pcm = vec![0.0_f32; n_frames * 2];
        // Actual vocals (1 kHz sine bursts) happen at 5.0, 9.0, 13.0, 17.0 (each 2.2s long)
        let true_shift = 2.0_f64; // audio is +2s later than LRC -> offset_secs should be -2.0s
        let mut synced = Vec::new();
        for &lrc_t in &[3.0_f64, 7.0, 11.0, 15.0] {
            synced.push(LyricLine {
                time_secs: lrc_t,
                end_secs: Some(lrc_t + 2.2),
                text: "Тестовая строка вокала".into(),
                words: Vec::new(),
                section: None,
            });
            let audio_t = lrc_t + true_shift;
            let f0 = (audio_t * sr as f64) as usize;
            let f1 = ((audio_t + 2.2) * sr as f64) as usize;
            for f in f0..f1.min(n_frames) {
                let s = (2.0 * std::f32::consts::PI * 1000.0 * f as f32 / sr as f32).sin() * 0.6;
                pcm[f * 2] = s;
                pcm[f * 2 + 1] = s;
            }
        }
        let (off, conf) = estimate_lyrics_offset_from_pcm(sr, &pcm, &synced, 5.0).unwrap();
        assert!((off - (-2.0)).abs() <= 0.15, "expected ~-2.0s, got {off}s (conf={conf})");
        assert!(conf > 0.3, "expected confident alignment, got {conf}");
    }
}
