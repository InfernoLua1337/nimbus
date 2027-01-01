use rc_core::Track;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

static SHUFFLE_NONCE: AtomicU64 = AtomicU64::new(0);

fn next_shuffle_seed() -> u64 {
    let time_ns = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0x517C_C1B7_2722_0A95);
    let nonce = SHUFFLE_NONCE.fetch_add(1, Ordering::Relaxed);
    splitmix64(time_ns ^ nonce.wrapping_mul(0x9E37_79B9_7F4A_7C15))
}

#[inline]
fn splitmix64(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^ (x >> 31)
}

/// Unbiased in-place Fisher-Yates shuffle seeded with SplitMix64.
fn fisher_yates_shuffle<T>(slice: &mut [T], mut seed: u64) {
    if slice.len() <= 1 {
        return;
    }
    for i in (1..slice.len()).rev() {
        seed = splitmix64(seed);
        let j = (seed as usize) % (i + 1);
        slice.swap(i, j);
    }
}

#[derive(Debug, Clone)]
pub struct QueueEntry {
    pub entry_id: u64,
    pub track: Track,
    pub source: Option<String>,
}

/// Manages playback queue order, unique entry IDs, true Fisher-Yates shuffle order
/// (with original order preserved for clean unshuffle), playback history,
/// explicit "Play Next" priority entries, and unified next-track planning for prebuffer/crossfade.
#[derive(Debug, Clone)]
pub struct QueueState {
    entries: Vec<QueueEntry>,
    tracks_arc: Arc<Vec<Track>>,
    sources_arc: Arc<Vec<Option<String>>>,
    default_source: Option<String>,
    current_index: usize,
    next_entry_id: u64,
    pub shuffle: bool,
    original_order: Option<Vec<u64>>,
    shuffle_played_entries: HashSet<u64>,
    shuffle_history: Vec<u64>,
    priority_next: VecDeque<u64>,
}

impl Default for QueueState {
    fn default() -> Self {
        Self::new(Vec::new(), 0, false)
    }
}

impl QueueState {
    pub fn new(tracks: Vec<Track>, start_index: usize, shuffle: bool) -> Self {
        Self::new_with_seed(tracks, start_index, shuffle, next_shuffle_seed())
    }

    pub fn new_with_seed(
        tracks: Vec<Track>,
        start_index: usize,
        shuffle: bool,
        seed: u64,
    ) -> Self {
        let mut next_id = 1u64;
        let entries: Vec<QueueEntry> = tracks
            .into_iter()
            .map(|track| {
                let id = next_id;
                next_id = next_id.wrapping_add(1).max(1);
                QueueEntry {
                    entry_id: id,
                    track,
                    source: None,
                }
            })
            .collect();
        let current_index = if entries.is_empty() {
            0
        } else {
            start_index.min(entries.len() - 1)
        };
        let mut state = Self {
            entries,
            tracks_arc: Arc::new(Vec::new()),
            sources_arc: Arc::new(Vec::new()),
            default_source: None,
            current_index,
            next_entry_id: next_id,
            shuffle: false,
            original_order: None,
            shuffle_played_entries: HashSet::new(),
            shuffle_history: Vec::new(),
            priority_next: VecDeque::new(),
        };
        if shuffle {
            state.set_shuffle_with_seed(true, seed);
        } else {
            state.rebuild_arc();
        }
        state
    }

    fn rebuild_arc(&mut self) {
        self.tracks_arc = Arc::new(self.entries.iter().map(|e| e.track.clone()).collect());
        self.sources_arc = Arc::new(self.entries.iter().map(|e| e.source.clone()).collect());
    }

    pub fn current_source(&self) -> Option<&str> {
        self.entries
            .get(self.current_index)
            .and_then(|e| e.source.as_deref())
            .or(self.default_source.as_deref())
    }

    pub fn sources_arc(&self) -> Arc<Vec<Option<String>>> {
        Arc::clone(&self.sources_arc)
    }

    pub fn default_source(&self) -> Option<&str> {
        self.default_source.as_deref()
    }

    pub fn set_default_source(&mut self, source: Option<String>) {
        self.default_source = source;
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn current_index(&self) -> usize {
        self.current_index
    }

    pub fn tracks_arc(&self) -> Arc<Vec<Track>> {
        Arc::clone(&self.tracks_arc)
    }

    pub fn tracks_slice(&self) -> &[Track] {
        self.tracks_arc.as_slice()
    }

    pub fn current_track(&self) -> Option<&Track> {
        self.entries.get(self.current_index).map(|e| &e.track)
    }

    pub fn current_entry_id(&self) -> Option<u64> {
        self.entries.get(self.current_index).map(|e| e.entry_id)
    }

    pub fn get(&self, idx: usize) -> Option<&Track> {
        self.entries.get(idx).map(|e| &e.track)
    }

    pub fn replace_all(&mut self, tracks: Vec<Track>, start_index: usize) {
        self.replace_all_with_source(tracks, start_index, None);
    }

    pub fn replace_all_with_source(
        &mut self,
        tracks: Vec<Track>,
        start_index: usize,
        source: Option<String>,
    ) {
        let shuffle = self.shuffle;
        let mut next = Self::new(tracks, start_index, shuffle);
        if let Some(ref src) = source {
            for e in &mut next.entries {
                e.source = Some(src.clone());
            }
            next.default_source = Some(src.clone());
            next.rebuild_arc();
        }
        *self = next;
    }

    /// Replaces the entire queue in strict linear order (`shuffle = false`), used by My Wave
    /// so a playlist's prior shuffle flag never scrambles MMR-ranked recommendations.
    pub fn replace_all_linear_with_source(
        &mut self,
        tracks: Vec<Track>,
        start_index: usize,
        source: Option<String>,
    ) {
        let mut next = Self::new(tracks, start_index, false);
        if let Some(ref src) = source {
            for e in &mut next.entries {
                e.source = Some(src.clone());
            }
            next.default_source = Some(src.clone());
            next.rebuild_arc();
        }
        *self = next;
    }

    /// Shuffles ONLY the upcoming tracks strictly after `current_index`, preserving playback
    /// history behind the cursor, explicit `priority_next` entries right after current, and
    /// avoiding back-to-back tracks by the same artist.
    pub fn shuffle_upcoming(&mut self) {
        self.shuffle_upcoming_with_seed(next_shuffle_seed());
    }

    pub fn shuffle_upcoming_with_seed(&mut self, seed: u64) {
        let start = (self.current_index + 1).min(self.entries.len());
        if self.entries.len().saturating_sub(start) <= 1 {
            return;
        }
        // Keep explicit "Play Next" entries pinned right after the current track.
        let mut rest_start = start;
        let prio_ids: Vec<u64> = self.priority_next.iter().copied().collect();
        for pid in prio_ids {
            if let Some(pos) = self.entries[rest_start..]
                .iter()
                .position(|e| e.entry_id == pid)
            {
                let abs_pos = rest_start + pos;
                if abs_pos != rest_start {
                    let item = self.entries.remove(abs_pos);
                    self.entries.insert(rest_start, item);
                }
                rest_start += 1;
            }
        }
        if self.entries.len().saturating_sub(rest_start) > 1 {
            fisher_yates_shuffle(&mut self.entries[rest_start..], seed);
            // Anti-adjacent-artist pass so two tracks by the same artist don't sit back-to-back.
            for i in rest_start..self.entries.len() {
                let prev_artist = i
                    .checked_sub(1)
                    .and_then(|p| self.entries.get(p))
                    .map(|e| e.track.user.display_name().to_lowercase());
                let cur_artist = self.entries[i].track.user.display_name().to_lowercase();
                if prev_artist.as_deref() == Some(cur_artist.as_str())
                    && !cur_artist.is_empty()
                    && let Some(swap_rel) = self.entries[(i + 1)..]
                        .iter()
                        .position(|e| e.track.user.display_name().to_lowercase() != cur_artist)
                {
                    self.entries.swap(i, i + 1 + swap_rel);
                }
            }
        }
        self.shuffle = false;
        self.original_order = None;
        self.shuffle_played_entries.clear();
        self.rebuild_arc();
    }

    /// Replaces only the upcoming tracks after `current_index` without disturbing the current track.
    /// Preserves richer local track metadata and source labels (e.g. `"Моя волна"`) when an incoming
    /// entry matches an existing track ID (such as Jam server stub tracks).
    pub fn replace_upcoming(&mut self, upcoming: Vec<Track>) {
        if self.entries.is_empty() {
            return;
        }
        let mut known: std::collections::HashMap<u64, (Track, Option<String>)> =
            std::collections::HashMap::new();
        for entry in &self.entries {
            if entry.track.id == 0 {
                continue;
            }
            let entry_rich = entry.track.media.is_some();
            match known.get(&entry.track.id) {
                None => {
                    known.insert(entry.track.id, (entry.track.clone(), entry.source.clone()));
                }
                Some((prev_t, prev_s)) if prev_t.media.is_none() && entry_rich => {
                    known.insert(
                        entry.track.id,
                        (entry.track.clone(), entry.source.clone().or_else(|| prev_s.clone())),
                    );
                }
                Some((prev_t, prev_s)) if prev_s.is_none() && entry.source.is_some() => {
                    known.insert(entry.track.id, (prev_t.clone(), entry.source.clone()));
                }
                _ => {}
            }
        }
        let keep_len = (self.current_index + 1).min(self.entries.len());
        self.entries.truncate(keep_len);
        self.priority_next.clear();
        for incoming in upcoming {
            let (track, source) = if let Some((existing_track, existing_source)) =
                known.get(&incoming.id)
            {
                let merged = if incoming.media.is_none() && existing_track.media.is_some() {
                    existing_track.clone()
                } else {
                    incoming
                };
                (merged, existing_source.clone())
            } else {
                (incoming, None)
            };
            let id = self.next_entry_id;
            self.next_entry_id = self.next_entry_id.wrapping_add(1).max(1);
            self.entries.push(QueueEntry {
                entry_id: id,
                track,
                source,
            });
        }
        self.rebuild_arc();
    }

    pub fn clear_shuffle_state(&mut self) {
        self.shuffle_played_entries.clear();
        self.shuffle_history.clear();
    }

    pub fn set_shuffle(&mut self, enabled: bool) {
        self.set_shuffle_with_seed(enabled, next_shuffle_seed());
    }

    /// Enables or disables Fisher-Yates shuffle deterministically using `seed`.
    /// When enabling: pins the currently playing track at index `0`, keeps any explicit
    /// `priority_next` items right after it, and Fisher-Yates shuffles the remaining entries.
    /// When disabling: restores the original pre-shuffle order while keeping the current track selected.
    pub fn set_shuffle_with_seed(&mut self, enabled: bool, seed: u64) {
        self.shuffle_played_entries.clear();
        self.shuffle_history.clear();

        if enabled {
            if !self.shuffle {
                self.original_order = Some(self.entries.iter().map(|e| e.entry_id).collect());
            }
            self.shuffle = true;
            if self.entries.len() > 1 {
                // Pin currently playing track at front (index 0).
                if self.current_index < self.entries.len() && self.current_index != 0 {
                    self.entries.swap(0, self.current_index);
                }
                self.current_index = 0;

                // Keep explicit "Play Next" entries right after current, then shuffle the rest.
                let mut rest_start = 1usize;
                let prio_ids: Vec<u64> = self.priority_next.iter().copied().collect();
                for pid in prio_ids {
                    if let Some(pos) = self.entries[rest_start..]
                        .iter()
                        .position(|e| e.entry_id == pid)
                    {
                        let abs_pos = rest_start + pos;
                        if abs_pos != rest_start {
                            let item = self.entries.remove(abs_pos);
                            self.entries.insert(rest_start, item);
                        }
                        rest_start += 1;
                    }
                }
                if rest_start < self.entries.len() {
                    fisher_yates_shuffle(&mut self.entries[rest_start..], seed);
                }
            }
            self.rebuild_arc();
        } else {
            let cur_id = self.current_entry_id();
            self.shuffle = false;
            if let Some(orig_ids) = self.original_order.take() {
                let mut by_id: HashMap<u64, QueueEntry> = self
                    .entries
                    .drain(..)
                    .map(|e| (e.entry_id, e))
                    .collect();
                let mut restored = Vec::with_capacity(by_id.len());
                for id in orig_ids {
                    if let Some(entry) = by_id.remove(&id) {
                        restored.push(entry);
                    }
                }
                // Preserve any entries that were somehow not in original_order at the end.
                if !by_id.is_empty() {
                    let mut leftovers: Vec<QueueEntry> = by_id.into_values().collect();
                    leftovers.sort_by_key(|e| e.entry_id);
                    restored.extend(leftovers);
                }
                self.entries = restored;
                self.current_index = cur_id
                    .and_then(|id| self.entries.iter().position(|e| e.entry_id == id))
                    .unwrap_or(0);
            }
            self.rebuild_arc();
        }
    }

    fn alloc_entry_with_source(&mut self, track: Track, source: Option<String>) -> QueueEntry {
        let id = self.next_entry_id;
        self.next_entry_id = self.next_entry_id.wrapping_add(1).max(1);
        QueueEntry {
            entry_id: id,
            track,
            source,
        }
    }

    fn insert_after_current_in_original(&mut self, anchor_id: Option<u64>, new_ids: &[u64]) {
        let Some(ref mut orig) = self.original_order else {
            return;
        };
        if let Some(aid) = anchor_id
            && let Some(pos) = orig.iter().position(|&id| id == aid)
        {
            orig.splice((pos + 1)..(pos + 1), new_ids.iter().copied());
        } else {
            orig.extend(new_ids.iter().copied());
        }
    }

    /// Inserts `track` right after the current track AND prioritizes it in `priority_next`
    /// so it ALWAYS plays next even when Shuffle is active (and even if that track ID played earlier).
    pub fn enqueue_next(&mut self, track: Track) {
        self.enqueue_next_with_source(track, None);
    }

    pub fn enqueue_next_with_source(&mut self, track: Track, source: Option<String>) {
        let anchor_id = self.current_entry_id();
        let entry = self.alloc_entry_with_source(track, source);
        let eid = entry.entry_id;
        if self.entries.is_empty() {
            self.entries.push(entry);
            self.current_index = 0;
        } else {
            // Insert right after current_index so repeated "Play Next" calls stack predictably
            // (newest plays immediately next).
            let insert_at = (self.current_index + 1).min(self.entries.len());
            self.entries.insert(insert_at, entry);
            self.priority_next.push_front(eid);
        }
        self.insert_after_current_in_original(anchor_id, &[eid]);
        self.rebuild_arc();
    }

    /// Inserts a batch of tracks (e.g., Track Radio recommendations `[B, C, D]`) right after
    /// the current track in exact API order (NOT reversed!).
    pub fn insert_batch_after_current(&mut self, tracks: Vec<Track>) {
        self.insert_batch_after_current_with_source(tracks, None);
    }

    pub fn insert_batch_after_current_with_source(
        &mut self,
        tracks: Vec<Track>,
        source: Option<String>,
    ) {
        if tracks.is_empty() {
            return;
        }
        if self.entries.is_empty() {
            self.replace_all_with_source(tracks, 0, source);
            return;
        }
        let anchor_id = self.current_entry_id();
        let insert_at = (self.current_index + 1).min(self.entries.len());
        let new_entries: Vec<QueueEntry> = tracks
            .into_iter()
            .map(|t| self.alloc_entry_with_source(t, source.clone()))
            .collect();
        let new_ids: Vec<u64> = new_entries.iter().map(|e| e.entry_id).collect();
        self.entries.splice(insert_at..insert_at, new_entries);
        self.insert_after_current_in_original(anchor_id, &new_ids);
        self.rebuild_arc();
    }

    pub fn enqueue_end(&mut self, track: Track) {
        self.enqueue_end_with_source(track, None);
    }

    pub fn enqueue_end_with_source(&mut self, track: Track, source: Option<String>) {
        let entry = self.alloc_entry_with_source(track, source);
        let eid = entry.entry_id;
        self.entries.push(entry);
        if let Some(ref mut orig) = self.original_order {
            orig.push(eid);
        }
        self.rebuild_arc();
    }

    pub fn extend_end(&mut self, tracks: Vec<Track>) {
        self.extend_end_with_source(tracks, None);
    }

    pub fn extend_end_with_source(&mut self, tracks: Vec<Track>, source: Option<String>) {
        if tracks.is_empty() {
            return;
        }
        let mut new_ids = Vec::with_capacity(tracks.len());
        for t in tracks {
            let entry = self.alloc_entry_with_source(t, source.clone());
            new_ids.push(entry.entry_id);
            self.entries.push(entry);
        }
        if let Some(ref mut orig) = self.original_order {
            orig.extend(new_ids);
        }
        self.rebuild_arc();
    }

    pub fn trim_front(&mut self, count: usize) {
        // Never evict the currently playing track.
        let safe_count = count.min(self.current_index);
        if safe_count == 0 || safe_count >= self.entries.len() {
            return;
        }
        let removed: HashSet<u64> = self
            .entries
            .drain(..safe_count)
            .map(|e| e.entry_id)
            .collect();
        self.current_index = self.current_index.saturating_sub(safe_count);
        if let Some(ref mut orig) = self.original_order {
            orig.retain(|id| !removed.contains(id));
        }
        self.shuffle_played_entries.retain(|id| !removed.contains(id));
        self.shuffle_history.retain(|id| !removed.contains(id));
        self.priority_next.retain(|id| !removed.contains(id));
        self.rebuild_arc();
    }

    pub fn remove_at(&mut self, idx: usize) -> bool {
        if idx >= self.entries.len() || idx == self.current_index {
            return false;
        }
        let removed = self.entries.remove(idx);
        if idx < self.current_index {
            self.current_index = self.current_index.saturating_sub(1);
        }
        if let Some(ref mut orig) = self.original_order {
            orig.retain(|&id| id != removed.entry_id);
        }
        self.shuffle_played_entries.remove(&removed.entry_id);
        self.shuffle_history.retain(|&id| id != removed.entry_id);
        self.priority_next.retain(|&id| id != removed.entry_id);
        self.rebuild_arc();
        true
    }

    pub fn move_item(&mut self, from: usize, to: usize) -> bool {
        if from >= self.entries.len() || to >= self.entries.len() || from == to {
            return false;
        }
        let item = self.entries.remove(from);
        // An explicit drag supersedes a previous Play Next request.
        self.priority_next.retain(|id| *id != item.entry_id);
        self.entries.insert(to, item);
        if self.current_index == from {
            self.current_index = to;
        } else if from < self.current_index && to >= self.current_index {
            self.current_index -= 1;
        } else if from > self.current_index && to <= self.current_index {
            self.current_index += 1;
        }
        self.rebuild_arc();
        true
    }

    pub fn clear_upcoming(&mut self) {
        if self.entries.len() <= 1 {
            return;
        }
        if let Some(cur) = self.entries.get(self.current_index).cloned() {
            let cur_id = cur.entry_id;
            self.entries = vec![cur];
            self.current_index = 0;
            if let Some(ref mut orig) = self.original_order {
                orig.retain(|&id| id == cur_id);
            }
            self.shuffle_played_entries.retain(|&id| id == cur_id);
            self.shuffle_history.clear();
            self.priority_next.clear();
            self.rebuild_arc();
        }
    }

    pub fn jump_to(&mut self, idx: usize) -> Option<Track> {
        if idx >= self.entries.len() {
            return None;
        }
        if let Some(cur_id) = self.current_entry_id()
            && idx != self.current_index
        {
            self.push_history(cur_id);
            if self.shuffle {
                self.shuffle_played_entries.insert(cur_id);
            }
        }
        self.current_index = idx;
        let eid = self.entries[idx].entry_id;
        self.priority_next.retain(|&id| id != eid);
        Some(self.entries[idx].track.clone())
    }

    pub fn can_advance(&self, wave: bool, repeat_all: bool) -> bool {
        !self.entries.is_empty()
            && ((!wave && repeat_all)
                || if self.shuffle && !wave {
                    self.has_unplayed_shuffle_track()
                } else {
                    self.current_index + 1 < self.len() || !self.priority_next.is_empty()
                })
    }

    pub fn can_advance_available(
        &self,
        wave: bool,
        repeat_all: bool,
        unavailable: &HashSet<u64>,
    ) -> bool {
        self.peek_next_available_index(wave, repeat_all, unavailable)
            .is_some()
    }

    pub fn has_unplayed_shuffle_track(&self) -> bool {
        if !self.priority_next.is_empty() {
            return true;
        }
        let current = self.current_entry_id();
        self.entries.iter().any(|entry| {
            Some(entry.entry_id) != current && !self.shuffle_played_entries.contains(&entry.entry_id)
        })
    }

    fn push_history(&mut self, entry_id: u64) {
        if self.shuffle_history.last().copied() != Some(entry_id) {
            self.shuffle_history.push(entry_id);
            if self.shuffle_history.len() > self.entries.len().max(256) {
                self.shuffle_history.remove(0);
            }
        }
    }

    fn find_index_by_entry_id(&self, entry_id: u64) -> Option<usize> {
        self.entries.iter().position(|e| e.entry_id == entry_id)
    }

    /// Unified next-track index selection shared by prebuffering, auto-advance, and unavailable-track skipping.
    /// Because `self.entries` holds the active Fisher-Yates shuffled order when `self.shuffle` is enabled,
    /// both `next()` and the UI Queue tab follow the exact same order.
    fn next_index_candidate(
        &self,
        personal_wave: bool,
        repeat_all: bool,
        unavailable: &HashSet<u64>,
    ) -> Option<usize> {
        if self.entries.is_empty() {
            return None;
        }
        let is_avail = |idx: usize| !unavailable.contains(&self.entries[idx].track.id);

        // 1. Explicit "Play Next" priority ALWAYS wins (skipping unavailable entries).
        for &eid in &self.priority_next {
            if let Some(idx) = self.find_index_by_entry_id(eid)
                && is_avail(idx)
            {
                return Some(idx);
            }
        }

        let len = self.entries.len();
        if self.shuffle && !personal_wave {
            if len == 1 {
                return (repeat_all && is_avail(0)).then_some(0);
            }
            // Prefer unplayed entries forward from current_index, then wrap for any skipped entries.
            for offset in 1..len {
                let idx = (self.current_index + offset) % len;
                let entry = &self.entries[idx];
                if !self.shuffle_played_entries.contains(&entry.entry_id) && is_avail(idx) {
                    return Some(idx);
                }
            }
            // All unplayed entries exhausted (or unavailable): only wrap if repeat_all is enabled.
            if repeat_all {
                for offset in 1..=len {
                    let idx = (self.current_index + offset) % len;
                    if is_avail(idx) {
                        return Some(idx);
                    }
                }
            }
            return None;
        }

        // Linear order (or personal wave).
        for idx in (self.current_index + 1)..len {
            if is_avail(idx) {
                return Some(idx);
            }
        }
        if repeat_all && !personal_wave {
            for idx in 0..=self.current_index {
                if idx < len && is_avail(idx) {
                    return Some(idx);
                }
            }
        }
        None
    }

    /// Deterministically previews the next track index for prebuffering & crossfade.
    pub fn peek_next_index(&self, personal_wave: bool, repeat_all: bool) -> Option<usize> {
        let empty = HashSet::new();
        self.next_index_candidate(personal_wave, repeat_all, &empty)
    }

    /// Previews the next available (non-unavailable) track index.
    pub fn peek_next_available_index(
        &self,
        personal_wave: bool,
        repeat_all: bool,
        unavailable: &HashSet<u64>,
    ) -> Option<usize> {
        self.next_index_candidate(personal_wave, repeat_all, unavailable)
    }

    /// Advances to the next track respecting:
    /// 1. Explicit "Play Next" (`priority_next`) entries FIRST.
    /// 2. Active queue order (`entries`, which IS Fisher-Yates shuffled when `shuffle` is enabled).
    /// 3. Recorded `shuffle_history` so `step_prev()` accurately navigates back.
    pub fn advance_next(&mut self, personal_wave: bool, _seed: usize) -> Option<Track> {
        let empty = HashSet::new();
        self.advance_next_skipping_unavailable(personal_wave, true, &empty)
    }

    /// Advances to the next available track, skipping any track ID present in `unavailable`.
    /// Returns `None` if no eligible track remains (preventing infinite loops).
    pub fn advance_next_skipping_unavailable(
        &mut self,
        personal_wave: bool,
        repeat_all: bool,
        unavailable: &HashSet<u64>,
    ) -> Option<Track> {
        if self.entries.is_empty() {
            return None;
        }
        let prev_cur_id = self.current_entry_id();

        // 1. Explicit "Play Next" priority ALWAYS wins.
        while let Some(prio_eid) = self.priority_next.pop_front() {
            if let Some(idx) = self.find_index_by_entry_id(prio_eid)
                && !unavailable.contains(&self.entries[idx].track.id)
            {
                if let Some(cid) = prev_cur_id {
                    self.push_history(cid);
                    if self.shuffle {
                        self.shuffle_played_entries.insert(cid);
                    }
                }
                self.current_index = idx;
                return Some(self.entries[idx].track.clone());
            }
        }

        // 2. Follow active queue order (already Fisher-Yates shuffled when shuffle is on).
        let target_idx = if self.shuffle && !personal_wave && !self.has_unplayed_shuffle_track() {
            if !repeat_all {
                return None;
            }
            self.shuffle_played_entries.clear();
            self.next_index_candidate(personal_wave, true, unavailable)?
        } else {
            self.next_index_candidate(personal_wave, repeat_all, unavailable)?
        };

        if let Some(cid) = prev_cur_id {
            self.push_history(cid);
            if self.shuffle {
                self.shuffle_played_entries.insert(cid);
            }
        }
        self.current_index = target_idx;
        Some(self.entries[self.current_index].track.clone())
    }

    /// Steps backward: in shuffle mode, pops actual visited history first; otherwise steps to previous index.
    pub fn step_prev(&mut self) -> Option<Track> {
        if self.entries.is_empty() {
            return None;
        }
        if self.shuffle {
            while let Some(prev_eid) = self.shuffle_history.pop() {
                if let Some(idx) = self.find_index_by_entry_id(prev_eid) {
                    if let Some(cur_id) = self.current_entry_id() {
                        self.shuffle_played_entries.remove(&cur_id);
                    }
                    self.current_index = idx;
                    return Some(self.entries[idx].track.clone());
                }
            }
        }
        if self.current_index == 0 {
            self.current_index = self.entries.len() - 1;
        } else {
            self.current_index -= 1;
        }
        Some(self.entries[self.current_index].track.clone())
    }
}

/// Returns true when an error message indicates a track is likely unavailable
/// (deleted, 404, 403 geo-block/forbidden, missing local file, no transcodings).
pub fn is_permanent_unavailable_error(err: &str) -> bool {
    let low = err.to_lowercase();
    low.contains("404")
        || low.contains("not found")
        || low.contains("не найден")
        || low.contains("deleted")
        || low.contains("удалён")
        || low.contains("удален")
        || low.contains("geo")
        || low.contains("гео")
        || low.contains("no transcoding")
        || low.contains("нет доступных потоков")
        || low.contains("403")
        || low.contains("forbidden")
}

/// Classifies why playback of the active track failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecoveryFailureKind {
    /// Error specific to a single track (404, geo-block, bad stream, decode failure).
    SingleTrack,
    /// General network outage / DNS / proxy unreachable.
    NetworkDown,
    /// No audio output device / CPAL hardware error.
    AudioDeviceUnavailable,
}

pub fn classify_playback_error(err: &str) -> RecoveryFailureKind {
    let low = err.to_lowercase();
    if low.contains("аудиоустройств")
        || low.contains("cpal")
        || low.contains("wasapi")
        || low.contains("output device")
        || low.contains("нет аудиовыхода")
    {
        return RecoveryFailureKind::AudioDeviceUnavailable;
    }
    if low.contains("таймаут")
        || low.contains("превышено время")
        || low.contains("timed out")
        || low.contains("timeout")
        || low.contains("dns")
        || low.contains("прокси")
        || low.contains("proxy")
        || low.contains("proxy error")
        || low.contains("нет соединения")
        || low.contains("connection refused")
        || low.contains("tcp refused")
        || low.contains("connection reset")
        || low.contains("tls/tcp reset")
        || low.contains("(10054)")
        || low.contains("tls eof")
        || low.contains("tls timeout")
        || low.contains("tls handshake")
        || low.contains("tls certificate")
        || low.contains("tcp error")
        || low.contains("network error")
        || low.contains("network is unreachable")
        || low.contains("route budget timeout")
    {
        return RecoveryFailureKind::NetworkDown;
    }
    RecoveryFailureKind::SingleTrack
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RecoveryPolicyInput {
    pub failure_kind: RecoveryFailureKind,
    pub already_retried_current: bool,
    pub auto_skip_enabled: bool,
    pub consecutive_failures: u32,
    pub queue_len: usize,
    pub failed_unique_in_streak: usize,
    pub has_next_track: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecoveryAction {
    /// Retry loading the current track once (preserving position if mid-track).
    RetryCurrent,
    /// Skip to the next track in queue.
    SkipNext,
    /// Preserve position without skipping through the queue (network loss or audio device missing).
    PreservePositionAndStop { reason: String },
    /// Halt after 3 consecutive failures or full queue exhaustion, suggesting Diagnostics.
    StopWithDiagnostics { reason: String },
}

/// Pure, deterministic playback recovery & auto-skip decision function (Section 6 policy):
/// - Network / audio device loss: preserve position without cycling the queue.
/// - Single track failure: 1 retry attempt; on 2nd failure skip next (if enabled);
///   after 3 consecutive failures OR when every track in queue has failed -> stop & offer diagnostics.
pub fn decide_playback_recovery(input: RecoveryPolicyInput) -> RecoveryAction {
    match input.failure_kind {
        RecoveryFailureKind::NetworkDown => {
            return RecoveryAction::PreservePositionAndStop {
                reason: rc_net::loc(
                    "Network connection lost — position saved. Check network in Diagnostics.",
                    "Потеряно сетевое соединение - позиция сохранена. Проверь сеть в Диагностике.",
                )
                .to_string(),
            };
        }
        RecoveryFailureKind::AudioDeviceUnavailable => {
            return RecoveryAction::PreservePositionAndStop {
                reason: rc_net::loc(
                    "Audio device unavailable — position saved. Check audio output.",
                    "Аудиоустройство недоступно - позиция сохранена. Проверь вывод звука.",
                )
                .to_string(),
            };
        }
        RecoveryFailureKind::SingleTrack => {}
    }

    if !input.already_retried_current {
        return RecoveryAction::RetryCurrent;
    }

    if !input.auto_skip_enabled {
        return RecoveryAction::StopWithDiagnostics {
            reason: rc_net::loc(
                "Track unavailable (auto-skip is disabled).",
                "Трек недоступен (автопропуск отключён).",
            )
            .to_string(),
        };
    }

    let next_consecutive = input.consecutive_failures.saturating_add(1);
    if next_consecutive >= 3 {
        return RecoveryAction::StopWithDiagnostics {
            reason: rc_net::loc(
                "3 playback errors in a row — stopped. Open Settings → Diagnostics.",
                "3 ошибки воспроизведения подряд - остановка. Открой Настройки → Диагностика.",
            )
            .to_string(),
        };
    }

    if input.queue_len <= 1 {
        return RecoveryAction::StopWithDiagnostics {
            reason: rc_net::loc(
                "Failed to play track.",
                "Не удалось воспроизвести трек.",
            )
            .to_string(),
        };
    }

    if input.failed_unique_in_streak >= input.queue_len {
        return RecoveryAction::StopWithDiagnostics {
            reason: rc_net::loc(
                "All available tracks in the queue failed.",
                "Все доступные треки в очереди завершились ошибкой.",
            )
            .to_string(),
        };
    }

    if !input.has_next_track {
        return RecoveryAction::StopWithDiagnostics {
            reason: rc_net::loc(
                "Track failed, and no more available tracks remain in the queue.",
                "Трек завершился ошибкой, а дальше в очереди нет доступных треков.",
            )
            .to_string(),
        };
    }

    RecoveryAction::SkipNext
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_track(id: u64, title: &str) -> Track {
        Track {
            id,
            title: title.to_string(),
            duration: 180_000,
            local_path: Some(format!("{id}.mp3")),
            ..Default::default()
        }
    }

    #[test]
    fn linear_end_is_not_an_unplayed_shuffle_candidate() {
        let q = QueueState::new(vec![mk_track(1,"A"),mk_track(2,"B")],1,false);
        assert!(!q.can_advance(false,false));
        assert!(q.can_advance(false,true));
        assert!(!q.can_advance(true,true));
        assert_eq!(
            classify_playback_error("Таймаут подключения"),
            RecoveryFailureKind::NetworkDown
        );
        for msg in [
            "manifest: TLS/TCP reset (10054)",
            "Progressive download failed (TLS EOF)",
            "manifest: TLS handshake",
            "Progressive download failed (TLS certificate)",
            "manifest: TCP refused",
            "Progressive download failed (TCP error)",
            "manifest: Network error",
            "manifest: Proxy error",
        ] {
            assert_eq!(
                classify_playback_error(msg),
                RecoveryFailureKind::NetworkDown,
                "expected NetworkDown for: {msg}"
            );
        }
    }

    #[test]
    fn manual_jump_counts_as_played_in_shuffle() {
        let mut q = QueueState::new_with_seed(
            vec![mk_track(1, "A"), mk_track(2, "B"), mk_track(3, "C")],
            0,
            true,
            42,
        );
        // Track 1 is pinned at index 0.
        assert_eq!(q.current_index(), 0);
        assert_eq!(q.current_track().unwrap().id, 1);
        let idx1_id = q.get(1).unwrap().id;
        let idx2_id = q.get(2).unwrap().id;
        assert_ne!(idx1_id, 1);
        assert_ne!(idx2_id, 1);
        assert_ne!(idx1_id, idx2_id);

        q.jump_to(1);
        assert_eq!(q.advance_next(false, 0).unwrap().id, idx2_id);
    }

    #[test]
    fn moving_priority_track_respects_new_position() {
        let mut q = QueueState::new(vec![mk_track(1, "A"), mk_track(2, "B")], 0, false);
        q.enqueue_next(mk_track(3, "C"));
        q.move_item(1, 2);
        assert_eq!(q.peek_next_index(false, false), Some(1));
        assert_eq!(q.advance_next(false, 0).unwrap().id, 2);
    }

    #[test]
    fn shuffle_prev_returns_actual_previous_track() {
        let mut q = QueueState::new_with_seed(
            vec![mk_track(1, "A"), mk_track(2, "B"), mk_track(3, "C")],
            0,
            true,
            7,
        );
        assert_eq!(q.current_track().unwrap().id, 1);
        assert_eq!(q.current_index(), 0);
        let expected_next_id = q.get(1).unwrap().id;

        // Advancing moves to index 1 in the shuffled order.
        let next = q.advance_next(false, 0).unwrap();
        assert_eq!(next.id, expected_next_id);
        assert_eq!(q.current_index(), 1);

        // Pressing Prev returns A (id 1) at index 0.
        let prev = q.step_prev().unwrap();
        assert_eq!(prev.id, 1);
        assert_eq!(q.current_index(), 0);

        // Manual jump from index 0 to index 2 -> Prev returns A (id 1), not neighbor at index 1.
        let jumped_id = q.jump_to(2).unwrap().id;
        assert_eq!(jumped_id, q.get(2).unwrap().id);
        let prev_after_jump = q.step_prev().unwrap();
        assert_eq!(prev_after_jump.id, 1);
        assert_eq!(q.current_index(), 0);
    }

    #[test]
    fn shuffle_fisher_yates_changes_order_and_pins_current_track() {
        let tracks: Vec<Track> = (1..=12).map(|i| mk_track(i, &format!("T{i}"))).collect();
        let original_ids: Vec<u64> = tracks.iter().map(|t| t.id).collect();
        let mut q = QueueState::new(tracks, 4, false);
        assert_eq!(q.current_track().unwrap().id, 5);
        assert_eq!(q.current_index(), 4);

        q.set_shuffle_with_seed(true, 0xDEAD_BEEF_CAFE_BABEu64);
        assert!(q.shuffle);
        // Current track (id 5) must stay pinned at index 0 so enabling shuffle never jumps tracks.
        assert_eq!(q.current_index(), 0);
        assert_eq!(q.current_track().unwrap().id, 5);

        let shuffled_ids: Vec<u64> = q.tracks_slice().iter().map(|t| t.id).collect();
        assert_eq!(shuffled_ids.len(), original_ids.len());
        assert_ne!(
            shuffled_ids[1..],
            original_ids.iter().copied().filter(|&id| id != 5).collect::<Vec<_>>(),
            "Fisher-Yates shuffle must actually permute the upcoming queue"
        );
        let mut sorted_shuffled = shuffled_ids.clone();
        sorted_shuffled.sort();
        assert_eq!(sorted_shuffled, original_ids);

        // Stepping next() must follow the exact shuffled order visible in tracks_slice().
        let mut visited = vec![q.current_track().unwrap().id];
        for _ in 1..shuffled_ids.len() {
            visited.push(q.advance_next(false, 0).unwrap().id);
        }
        assert_eq!(visited, shuffled_ids);

        // Stepping prev() must walk back through the exact shuffled order.
        for expected in shuffled_ids[..shuffled_ids.len() - 1].iter().rev() {
            assert_eq!(q.step_prev().unwrap().id, *expected);
        }

        // peek_next_index must be deterministic in shuffle mode for gapless prebuffering.
        assert_eq!(q.peek_next_index(false, false), Some(1));
    }

    #[test]
    fn unshuffle_restores_original_order_and_keeps_current_track() {
        let tracks: Vec<Track> = (1..=10).map(|i| mk_track(i, &format!("T{i}"))).collect();
        let original_ids: Vec<u64> = tracks.iter().map(|t| t.id).collect();
        let mut q = QueueState::new(tracks, 2, false);
        q.set_shuffle_with_seed(true, 12345);
        // Advance a few tracks into the shuffled order.
        let _ = q.advance_next(false, 0);
        let current_before_unshuffle = q.advance_next(false, 0).unwrap().id;
        let expected_restored_idx = original_ids
            .iter()
            .position(|&id| id == current_before_unshuffle)
            .unwrap();

        // Disable shuffle: original order restored AND currently playing track stays selected.
        q.set_shuffle_with_seed(false, 0);
        assert!(!q.shuffle);
        let restored_ids: Vec<u64> = q.tracks_slice().iter().map(|t| t.id).collect();
        assert_eq!(restored_ids, original_ids);
        assert_eq!(q.current_track().unwrap().id, current_before_unshuffle);
        assert_eq!(q.current_index(), expected_restored_idx);
    }

    #[test]
    fn shuffle_preserves_original_order_across_enqueue_and_remove() {
        let tracks: Vec<Track> = (1..=6).map(|i| mk_track(i, &format!("T{i}"))).collect();
        let mut q = QueueState::new(tracks, 0, false);
        q.set_shuffle_with_seed(true, 999);
        q.enqueue_end(mk_track(99, "End"));
        if let Some(rm_idx) = q.tracks_slice().iter().position(|t| t.id == 3) {
            assert!(q.remove_at(rm_idx));
        }
        q.set_shuffle_with_seed(false, 0);
        let ids: Vec<u64> = q.tracks_slice().iter().map(|t| t.id).collect();
        assert_eq!(ids, vec![1, 2, 4, 5, 6, 99]);
        assert_eq!(q.current_track().unwrap().id, 1);
    }

    #[test]
    fn advance_next_skips_unavailable_and_stops_when_all_unavailable() {
        let mut q = QueueState::new(
            vec![mk_track(1, "A"), mk_track(2, "Bad1"), mk_track(3, "Bad2"), mk_track(4, "Good")],
            0,
            false,
        );
        let mut unavailable = HashSet::new();
        unavailable.insert(2);
        unavailable.insert(3);

        assert_eq!(q.peek_next_available_index(false, false, &unavailable), Some(3));
        assert!(q.can_advance_available(false, false, &unavailable));
        assert_eq!(
            q.advance_next_skipping_unavailable(false, false, &unavailable)
                .unwrap()
                .id,
            4
        );
        // Mark remaining tracks unavailable as well -> must terminate cleanly with None.
        unavailable.insert(1);
        unavailable.insert(4);
        assert!(!q.can_advance_available(false, true, &unavailable));
        assert!(
            q.advance_next_skipping_unavailable(false, true, &unavailable)
                .is_none()
        );
    }

    #[test]
    fn play_next_takes_priority_in_shuffle_even_for_previously_played_track() {
        let mut q = QueueState::new(
            vec![
                mk_track(1, "A"),
                mk_track(2, "B"),
                mk_track(3, "C"),
                mk_track(4, "D"),
            ],
            0,
            true,
        );
        // Move A -> C (so A is already marked played in shuffle)
        let _ = q.advance_next(false, 1);
        assert_ne!(q.current_track().unwrap().id, 1);

        // Explicitly enqueue A as "Play Next" while B and D are still unplayed candidates
        q.enqueue_next(mk_track(1, "A"));
        let next = q.advance_next(false, 99).unwrap();
        assert_eq!(
            next.id, 1,
            "explicit Play Next must play immediately even in shuffle mode"
        );
    }

    #[test]
    fn radio_batch_insert_preserves_exact_api_order() {
        let mut q = QueueState::new(vec![mk_track(1, "A"), mk_track(9, "Z")], 0, false);
        q.insert_batch_after_current(vec![
            mk_track(2, "B"),
            mk_track(3, "C"),
            mk_track(4, "D"),
        ]);
        let ids: Vec<u64> = q.tracks_slice().iter().map(|t| t.id).collect();
        assert_eq!(ids, vec![1, 2, 3, 4, 9]);
    }

    #[test]
    fn queue_remove_and_move_preserve_valid_current_index() {
        let mut q = QueueState::new(
            vec![
                mk_track(1, "A"),
                mk_track(1, "A dup"),
                mk_track(2, "B"),
                mk_track(3, "C"),
            ],
            2,
            false,
        );
        assert_eq!(q.current_track().unwrap().id, 2);
        assert!(q.remove_at(0));
        assert_eq!(q.current_index(), 1);
        assert_eq!(q.current_track().unwrap().id, 2);
        assert!(q.move_item(2, 0));
        assert_eq!(q.current_index(), 2);
        assert_eq!(q.current_track().unwrap().id, 2);
    }

    #[test]
    fn recovery_policy_retries_once_skips_then_stops_after_three_and_handles_repeat_all() {
        // 1st failure of track -> retry once
        assert_eq!(
            decide_playback_recovery(RecoveryPolicyInput {
                failure_kind: RecoveryFailureKind::SingleTrack,
                already_retried_current: false,
                auto_skip_enabled: true,
                consecutive_failures: 0,
                queue_len: 5,
                failed_unique_in_streak: 0,
                has_next_track: true,
            }),
            RecoveryAction::RetryCurrent
        );
        // 2nd failure of same track -> skip next
        assert_eq!(
            decide_playback_recovery(RecoveryPolicyInput {
                failure_kind: RecoveryFailureKind::SingleTrack,
                already_retried_current: true,
                auto_skip_enabled: true,
                consecutive_failures: 0,
                queue_len: 5,
                failed_unique_in_streak: 1,
                has_next_track: true,
            }),
            RecoveryAction::SkipNext
        );
        // 3rd consecutive failure -> stop with diagnostics
        assert!(matches!(
            decide_playback_recovery(RecoveryPolicyInput {
                failure_kind: RecoveryFailureKind::SingleTrack,
                already_retried_current: true,
                auto_skip_enabled: true,
                consecutive_failures: 2,
                queue_len: 5,
                failed_unique_in_streak: 3,
                has_next_track: true,
            }),
            RecoveryAction::StopWithDiagnostics { .. }
        ));
        // Repeat All with 2-track queue where both failed -> halts cleanly (no infinite loop!)
        assert!(matches!(
            decide_playback_recovery(RecoveryPolicyInput {
                failure_kind: RecoveryFailureKind::SingleTrack,
                already_retried_current: true,
                auto_skip_enabled: true,
                consecutive_failures: 1,
                queue_len: 2,
                failed_unique_in_streak: 2,
                has_next_track: true,
            }),
            RecoveryAction::StopWithDiagnostics { .. }
        ));
        // Single-track queue -> accurate single-track message
        assert_eq!(
            decide_playback_recovery(RecoveryPolicyInput {
                failure_kind: RecoveryFailureKind::SingleTrack,
                already_retried_current: true,
                auto_skip_enabled: true,
                consecutive_failures: 0,
                queue_len: 1,
                failed_unique_in_streak: 1,
                has_next_track: false,
            }),
            RecoveryAction::StopWithDiagnostics {
                reason: rc_net::loc(
                    "Failed to play track.",
                    "Не удалось воспроизвести трек.",
                )
                .to_string(),
            }
        );
        // End of queue with remaining tracks unplayable/absent -> accurate message
        assert_eq!(
            decide_playback_recovery(RecoveryPolicyInput {
                failure_kind: RecoveryFailureKind::SingleTrack,
                already_retried_current: true,
                auto_skip_enabled: true,
                consecutive_failures: 0,
                queue_len: 5,
                failed_unique_in_streak: 1,
                has_next_track: false,
            }),
            RecoveryAction::StopWithDiagnostics {
                reason: rc_net::loc(
                    "Track failed, and no more available tracks remain in the queue.",
                    "Трек завершился ошибкой, а дальше в очереди нет доступных треков.",
                )
                .to_string(),
            }
        );
        // Network loss -> preserve position without skipping queue
        assert!(matches!(
            decide_playback_recovery(RecoveryPolicyInput {
                failure_kind: RecoveryFailureKind::NetworkDown,
                already_retried_current: false,
                auto_skip_enabled: true,
                consecutive_failures: 0,
                queue_len: 5,
                failed_unique_in_streak: 0,
                has_next_track: true,
            }),
            RecoveryAction::PreservePositionAndStop { .. }
        ));
    }

    #[test]
    fn wave_linear_replace_and_shuffle_upcoming_preserve_history_and_spread_artists() {
        let mk = |id: u64, artist: &str| Track {
            id,
            title: format!("Track {id}"),
            user: rc_core::UserProfile {
                id,
                username: artist.to_string(),
                ..Default::default()
            },
            ..Default::default()
        };

        let mut q = QueueState::new(vec![mk(1, "A"), mk(2, "B"), mk(3, "C")], 0, true);
        assert!(q.shuffle);

        let wave = vec![
            mk(10, "A"),
            mk(11, "B"),
            mk(12, "C"),
            mk(13, "A"),
            mk(14, "D"),
            mk(15, "A"),
            mk(16, "E"),
            mk(17, "F"),
        ];
        q.replace_all_linear_with_source(wave.clone(), 0, Some("Моя волна".to_string()));
        assert!(!q.shuffle, "My Wave must never inherit stale shuffle flag");
        let got_ids: Vec<u64> = q.tracks_slice().iter().map(|t| t.id).collect();
        assert_eq!(got_ids, vec![10, 11, 12, 13, 14, 15, 16, 17]);

        // Advance to index 2 (played: 10, 11; current: 12), add a priority-next track 99.
        let _ = q.jump_to(2);
        q.enqueue_next(mk(99, "Prio"));
        q.shuffle_upcoming_with_seed(42);

        let after: Vec<u64> = q.tracks_slice().iter().map(|t| t.id).collect();
        assert_eq!(&after[..=2], &[10, 11, 12], "history and current must remain untouched");
        assert_eq!(after[3], 99, "priority_next must stay pinned immediately after current");
        assert_eq!(q.current_index(), 2);
        assert!(!q.shuffle);

        // No adjacent duplicate artists in the shuffled tail.
        let tail = &q.tracks_slice()[4..];
        for pair in tail.windows(2) {
            assert_ne!(
                pair[0].user.display_name().to_lowercase(),
                pair[1].user.display_name().to_lowercase(),
                "shuffle_upcoming should avoid back-to-back tracks by the same artist"
            );
        }
    }

    #[test]
    fn replace_upcoming_preserves_rich_metadata_and_wave_source() {
        let rich = |id: u64| Track {
            id,
            title: format!("Rich {id}"),
            media: Some(rc_core::models::MediaInfo::default()),
            ..Default::default()
        };
        let stub = |id: u64| Track {
            id,
            title: format!("Stub {id}"),
            media: None,
            ..Default::default()
        };

        let mut q = QueueState::new(vec![], 0, false);
        q.replace_all_linear_with_source(
            vec![rich(1), rich(2), rich(3)],
            0,
            Some("Моя волна".to_string()),
        );

        // Server reorders wave tracks (3 before 2) as stubs and inserts a new guest track 99.
        q.replace_upcoming(vec![stub(3), stub(99), stub(2)]);

        let ids: Vec<u64> = q.tracks_slice().iter().map(|t| t.id).collect();
        assert_eq!(ids, vec![1, 3, 99, 2]);
        assert!(q.tracks_slice()[1].media.is_some(), "rich metadata for id 3 must survive");
        assert!(q.tracks_slice()[2].media.is_none(), "new guest stub keeps its data");
        assert!(q.tracks_slice()[3].media.is_some(), "rich metadata for id 2 must survive");
        assert_eq!(q.sources_arc()[1].as_deref(), Some("Моя волна"));
        assert_eq!(q.sources_arc()[2], None);
        assert_eq!(q.sources_arc()[3].as_deref(), Some("Моя волна"));
    }
}
