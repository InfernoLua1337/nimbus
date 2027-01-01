use gpui::{App, Image, ImageFormat, Window};
use rc_core::Storage;
use rc_net::NetClient;
use rc_ui_core::theme::{CoverColorClass, CoverGrid, CoverPalette};
use rc_ui_core::{UiWakeSlot, wake_ui};
use std::collections::{HashMap, HashSet};
use std::io::Cursor;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::time::{Duration, Instant};
use tokio::runtime::Handle;

const MAX_IMAGE_BYTES: usize = 8 * 1024 * 1024;
const MAX_FAILED_COVERS: usize = 512;
const DEFAULT_MAX_ENTRIES: usize = 160;
const DEFAULT_MAX_COVER_PX: u32 = 336;

#[derive(Debug, Clone, Copy, Default)]
pub struct ImageStoreMetrics {
    pub in_flight: usize,
    pub cached_textures: usize,
    pub hits: u64,
    pub evictions: u64,
}

struct CachedImageEntry {
    image: Arc<Image>,
    dominant_accent: Option<[u8; 4]>,
    color_class: Option<CoverColorClass>,
    cover_palette: Option<CoverPalette>,
    cover_grid: Option<CoverGrid>,
    last_used: u64,
}

enum DecodedMsg {
    Ready {
        url: String,
        generation: u64,
        cover_req_id: Option<u64>,
        bytes: Vec<u8>,
        format: ImageFormat,
        accent: Option<[u8; 4]>,
        color_class: Option<CoverColorClass>,
        cover_palette: Option<CoverPalette>,
        cover_grid: Option<CoverGrid>,
    },
    Failed {
        url: String,
        generation: u64,
        cover_req_id: Option<u64>,
    },
}

/// Async SoundCloud artwork loader & bounded LRU cache for GPUI.
/// - Downloads exclusively through `rc_net::NetClient` (preserving anti-block DPI/proxy routes)
/// - Validates and decodes image bytes before persisting to `Storage::paths().artwork_cache`
/// - Falls back `-t500x500.` -> `-t300x300.` -> `-large.` when higher-res variants return 404
/// - Releases GPUI `App::loading_assets` entries on eviction via `drain_evictions(cx)` (prevents RAM/VRAM leak)
type LastCurrentCover = (
    String,
    Arc<Image>,
    Option<[u8; 4]>,
    Option<CoverColorClass>,
    Option<CoverPalette>,
    Option<CoverGrid>,
);
type ExtractedCoverData = (
    Vec<u8>,
    ImageFormat,
    Option<[u8; 4]>,
    Option<CoverColorClass>,
    Option<CoverPalette>,
    Option<CoverGrid>,
);

pub struct GpuiImageStore {
    rt: Handle,
    net: Arc<NetClient>,
    cache_dir: PathBuf,
    wake: UiWakeSlot,
    tx: std::sync::mpsc::Sender<DecodedMsg>,
    rx: std::sync::mpsc::Receiver<DecodedMsg>,
    cache: HashMap<String, CachedImageEntry>,
    in_flight: HashSet<String>,
    failed: HashMap<String, (Instant, u8)>,
    pending_evictions: Vec<Arc<Image>>,
    max_entries: usize,
    max_cover_px: Arc<AtomicU32>,
    tick: u64,
    generation: Arc<AtomicU64>,
    current_cover_req_id: Arc<AtomicU64>,
    current_cover_track_id: u64,
    current_cover_url: String,
    hits: u64,
    evictions: u64,
    last_current_cover: Option<LastCurrentCover>,
    pinned_covers: [Option<Arc<Image>>; 2],
    semaphore: Arc<tokio::sync::Semaphore>,
}

impl GpuiImageStore {
    pub fn new(rt: Handle, net: Arc<NetClient>, storage: &Storage, wake: UiWakeSlot) -> Self {
        let (tx, rx) = std::sync::mpsc::channel();
        let cache_dir = storage.paths().artwork_cache.clone();
        let _ = std::fs::create_dir_all(&cache_dir);
        Self {
            rt,
            net,
            cache_dir,
            wake,
            tx,
            rx,
            cache: HashMap::new(),
            in_flight: HashSet::new(),
            failed: HashMap::new(),
            pending_evictions: Vec::new(),
            max_entries: DEFAULT_MAX_ENTRIES,
            max_cover_px: Arc::new(AtomicU32::new(DEFAULT_MAX_COVER_PX)),
            tick: 0,
            generation: Arc::new(AtomicU64::new(1)),
            current_cover_req_id: Arc::new(AtomicU64::new(1)),
            current_cover_track_id: 0,
            current_cover_url: String::new(),
            hits: 0,
            evictions: 0,
            last_current_cover: None,
            pinned_covers: [None, None],
            // Cap concurrent artwork fetches to 4 so cover storms never saturate DPI-filtered ISPs
            // or starve audio stream handshakes.
            semaphore: Arc::new(tokio::sync::Semaphore::new(4)),
        }
    }

    pub fn set_max_entries(&mut self, max_entries: usize) {
        self.max_entries = max_entries.clamp(32, 160);
        self.evict_if_needed();
    }

    pub fn set_max_cover_px(&mut self, max_cover_px: u32) {
        self.max_cover_px
            .store(max_cover_px.clamp(64, 512), Ordering::Release);
    }

    pub fn cancel_stale_fetches(&mut self) {
        self.generation.fetch_add(1, Ordering::AcqRel);
    }

    fn is_pinned(&self, img: &Arc<Image>) -> bool {
        self.last_current_cover
            .as_ref()
            .is_some_and(|(_, p, _, _, _, _)| Arc::ptr_eq(p, img))
            || self
                .pinned_covers
                .iter()
                .flatten()
                .any(|p| Arc::ptr_eq(p, img))
    }

    /// Pins active UI cover handles (`cover_cur_image` / `cover_prev_image`) so they cannot be
    /// evicted while still painted, and schedules GPUI asset/atlas cleanup as soon as they are released.
    pub fn set_pinned_covers(&mut self, cur: Option<&Arc<Image>>, prev: Option<&Arc<Image>>) {
        let next = [cur.cloned(), prev.cloned()];
        let old = std::mem::replace(&mut self.pinned_covers, next);
        for old_img in old.into_iter().flatten() {
            if !self.is_pinned(&old_img)
                && !self.cache.values().any(|e| Arc::ptr_eq(&e.image, &old_img))
            {
                self.pending_evictions.push(old_img);
            }
        }
    }

    pub fn clear_cache(&mut self) {
        self.generation.fetch_add(1, Ordering::AcqRel);
        if let Some((_, old_img, _, _, _, _)) = self.last_current_cover.take() {
            self.pending_evictions.push(old_img);
        }
        for pinned in self.pinned_covers.iter_mut() {
            if let Some(old_img) = pinned.take() {
                self.pending_evictions.push(old_img);
            }
        }
        for (_, entry) in self.cache.drain() {
            self.pending_evictions.push(entry.image);
        }
        self.in_flight.clear();
        self.failed.clear();
    }

    /// Drops evicted `Arc<Image>` entries from BOTH GPUI's GPU sprite atlas (`cx.drop_image`)
    /// and `App::loading_assets` (`remove_asset`) so decoded BGRA buffers and DirectX atlas
    /// tiles are reclaimed instead of leaking VRAM and WDDM shadow RAM for the process lifetime.
    pub fn drain_evictions(&mut self, window: &mut Window, cx: &mut App) {
        if self.pending_evictions.is_empty() {
            return;
        }
        let drained: Vec<Arc<Image>> = std::mem::take(&mut self.pending_evictions);
        for evicted in drained {
            if self.is_pinned(&evicted)
                || self.cache.values().any(|e| Arc::ptr_eq(&e.image, &evicted))
            {
                continue;
            }
            if let Some(render_img) = Arc::clone(&evicted).get_render_image(window, cx) {
                cx.drop_image(render_img, Some(window));
            }
            evicted.remove_asset(cx);
        }
    }

    pub fn metrics(&self) -> ImageStoreMetrics {
        ImageStoreMetrics {
            in_flight: self.in_flight.len(),
            cached_textures: self.cache.len(),
            hits: self.hits,
            evictions: self.evictions,
        }
    }

    pub fn is_in_flight(&self, url: &str) -> bool {
        !url.is_empty() && self.in_flight.contains(url)
    }

    /// Updates the active track/URL token for the dynamic cover background.
    /// Any in-flight cover decode belonging to an older `track_id` / `request_id` is discarded
    /// from the current-cover slot so slow Track A responses never overwrite Track B.
    pub fn bind_current_track_cover(&mut self, track_id: u64, url: &str) -> u64 {
        if self.current_cover_track_id != track_id || self.current_cover_url != url {
            self.current_cover_track_id = track_id;
            self.current_cover_url = url.to_string();
            let next_req = self.current_cover_req_id.fetch_add(1, Ordering::AcqRel) + 1;
            let matches_existing = !url.is_empty()
                && self.last_current_cover.as_ref().is_some_and(|(u, _, _, _, _, _)| {
                    u == url || alt_size_url(url).as_deref() == Some(u.as_str())
                });
            if !matches_existing {
                self.clear_last_current_cover();
            }
            next_req
        } else {
            self.current_cover_req_id.load(Ordering::Acquire)
        }
    }

    #[cfg(test)]
    pub fn current_track_accent(&self) -> Option<[u8; 4]> {
        self.last_current_cover.as_ref().and_then(|(_, _, acc, _, _, _)| *acc)
    }

    pub fn color_class_for_url(&self, url: &str) -> Option<CoverColorClass> {
        if url.is_empty() {
            return None;
        }
        let alt = alt_size_url(url);
        self.cache
            .get(url)
            .or_else(|| alt.as_deref().and_then(|a| self.cache.get(a)))
            .and_then(|e| e.color_class)
            .or_else(|| {
                self.last_current_cover.as_ref().and_then(|(u, _, _, cls, _, _)| {
                    if u == url || alt.as_deref() == Some(u.as_str()) {
                        *cls
                    } else {
                        None
                    }
                })
            })
    }

    pub fn palette_for_url(&self, url: &str) -> Option<CoverPalette> {
        if url.is_empty() {
            return None;
        }
        let alt = alt_size_url(url);
        self.cache
            .get(url)
            .or_else(|| alt.as_deref().and_then(|a| self.cache.get(a)))
            .and_then(|e| e.cover_palette)
            .or_else(|| {
                self.last_current_cover.as_ref().and_then(|(u, _, _, _, pal, _)| {
                    if u == url || alt.as_deref() == Some(u.as_str()) {
                        *pal
                    } else {
                        None
                    }
                })
            })
    }

    pub fn grid_for_url(&self, url: &str) -> Option<CoverGrid> {
        if url.is_empty() {
            return None;
        }
        let alt = alt_size_url(url);
        self.cache
            .get(url)
            .or_else(|| alt.as_deref().and_then(|a| self.cache.get(a)))
            .and_then(|e| e.cover_grid)
            .or_else(|| {
                self.last_current_cover.as_ref().and_then(|(u, _, _, _, _, grid)| {
                    if u == url || alt.as_deref() == Some(u.as_str()) {
                        *grid
                    } else {
                        None
                    }
                })
            })
    }

    pub fn accent_for_url(&self, url: &str) -> Option<[u8; 4]> {
        if url.is_empty() {
            return None;
        }
        let alt = alt_size_url(url);
        self.cache
            .get(url)
            .or_else(|| alt.as_deref().and_then(|a| self.cache.get(a)))
            .and_then(|e| e.dominant_accent)
            .or_else(|| {
                self.last_current_cover.as_ref().and_then(|(u, _, acc, _, _, _)| {
                    if u == url || alt.as_deref() == Some(u.as_str()) {
                        *acc
                    } else {
                        None
                    }
                })
            })
    }

    /// Drains newly downloaded images within a bounded per-frame budget (up to 16 uploads / 2.5ms).
    pub fn poll_decoded(&mut self) -> bool {
        self.tick = self.tick.wrapping_add(1);
        let start = Instant::now();
        let mut count = 0usize;
        let cur_gen = self.generation.load(Ordering::Acquire);
        let cur_cover_req = self.current_cover_req_id.load(Ordering::Acquire);
        while count < 16 && start.elapsed() < Duration::from_micros(2500) {
            let Ok(msg) = self.rx.try_recv() else {
                return false;
            };
            match msg {
                DecodedMsg::Ready {
                    url,
                    generation,
                    cover_req_id,
                    bytes,
                    format,
                    accent,
                    color_class,
                    cover_palette,
                    cover_grid,
                } => {
                    self.in_flight.remove(&url);
                    let is_stale_cover = cover_req_id.is_some_and(|rid| rid != cur_cover_req);
                    if is_stale_cover {
                        // Silently drop stale current-cover result from an earlier track.
                        continue;
                    }
                    if cover_req_id.is_none()
                        && generation != cur_gen
                        && self.cache.len() >= self.max_entries
                    {
                        continue;
                    }
                    let img = Arc::new(Image::from_bytes(format, bytes));
                    if cover_req_id == Some(cur_cover_req)
                        && (url == self.current_cover_url
                            || alt_size_url(&self.current_cover_url).as_deref()
                                == Some(url.as_str()))
                        && let Some((_, old_img, _, _, _, _)) = self
                            .last_current_cover
                            .replace((url.clone(), Arc::clone(&img), accent, color_class, cover_palette, cover_grid))
                        && !Arc::ptr_eq(&old_img, &img)
                        && !self.cache.values().any(|e| Arc::ptr_eq(&e.image, &old_img))
                    {
                        self.pending_evictions.push(old_img);
                    }
                    if let Some(old) = self.cache.insert(
                        url,
                        CachedImageEntry {
                            image: img,
                            dominant_accent: accent,
                            color_class,
                            cover_palette,
                            cover_grid,
                            last_used: self.tick,
                        },
                    ) {
                        self.pending_evictions.push(old.image);
                    }
                    self.evict_if_needed();
                    count += 1;
                }
                DecodedMsg::Failed {
                    url,
                    generation,
                    cover_req_id,
                } => {
                    self.in_flight.remove(&url);
                    let is_stale_cover = cover_req_id.is_some_and(|rid| rid != cur_cover_req);
                    if !is_stale_cover && (cover_req_id.is_some() || generation == cur_gen) {
                        self.record_failure(&url);
                    }
                }
            }
        }
        count >= 16
    }

    fn record_failure(&mut self, url: &str) {
        let now = Instant::now();
        let prev_tries = self.failed.get(url).map(|(_, n)| *n).unwrap_or(0);
        let tries = prev_tries.saturating_add(1);
        let backoff_secs = match tries {
            1 => 15,
            2 => 45,
            3 => 120,
            _ => 600,
        };
        self.failed.retain(|_, (exp, _)| *exp > now);
        if self.failed.len() >= MAX_FAILED_COVERS
            && !self.failed.contains_key(url)
            && let Some(oldest) = self
                .failed
                .iter()
                .min_by_key(|(_, (exp, _))| *exp)
                .map(|(k, _)| k.clone())
        {
            self.failed.remove(&oldest);
        }
        self.failed
            .insert(url.to_string(), (now + Duration::from_secs(backoff_secs), tries));
    }

    fn evict_if_needed(&mut self) {
        let hard_cap = self.max_entries.saturating_add(64);
        while self.cache.len() > self.max_entries {
            let force_evict = self.cache.len() > hard_cap;
            let oldest = self
                .cache
                .iter()
                .filter(|(_, e)| {
                    !self.is_pinned(&e.image)
                        && (force_evict || self.tick.saturating_sub(e.last_used) > 2)
                })
                .min_by_key(|(_, e)| e.last_used)
                .map(|(k, _)| k.clone());
            if let Some(k) = oldest {
                if let Some(removed) = self.cache.remove(&k) {
                    self.pending_evictions.push(removed.image);
                }
                self.evictions = self.evictions.saturating_add(1);
            } else {
                break;
            }
        }
    }

    pub fn get_or_load(&mut self, url: &str) -> Option<Arc<Image>> {
        self.get_or_load_inner(url, false, None)
    }

    /// High-priority exact artwork load for the current track / Dynamic Island / background.
    /// Never returns `last_current_cover` of a previous track: returns `Some(img)` only when
    /// `url` itself or its `-t300x300.` / `-t500x500.` sibling is actually cached.
    pub fn get_exact_or_load(&mut self, url: &str) -> Option<Arc<Image>> {
        if !is_usable_artwork_url(url) {
            return None;
        }
        let req_id = self.current_cover_req_id.load(Ordering::Acquire);
        if let Some(img) = self.get_or_load_inner(url, true, Some(req_id)) {
            return Some(img);
        }
        if let Some(alt) = alt_size_url(url)
            && let Some(entry) = self.cache.get_mut(&alt)
        {
            entry.last_used = self.tick;
            self.hits = self.hits.saturating_add(1);
            return Some(Arc::clone(&entry.image));
        }
        None
    }

    /// Request-token-guarded cover loader for the active track's dynamic background.
    pub fn get_exact_or_load_for_track(&mut self, track_id: u64, url: &str) -> Option<Arc<Image>> {
        let req_id = self.bind_current_track_cover(track_id, url);
        if !is_usable_artwork_url(url) {
            return None;
        }
        if let Some(img) = self.get_or_load_inner(url, true, Some(req_id)) {
            return Some(img);
        }
        if let Some(alt) = alt_size_url(url)
            && let Some(entry) = self.cache.get_mut(&alt)
        {
            entry.last_used = self.tick;
            self.hits = self.hits.saturating_add(1);
            return Some(Arc::clone(&entry.image));
        }
        None
    }

    fn get_or_load_inner(
        &mut self,
        url: &str,
        high_priority: bool,
        cover_req_id: Option<u64>,
    ) -> Option<Arc<Image>> {
        if !is_usable_artwork_url(url) {
            return None;
        }
        if let Some(entry) = self.cache.get_mut(url) {
            entry.last_used = self.tick;
            self.hits = self.hits.saturating_add(1);
            return Some(Arc::clone(&entry.image));
        }
        // Reuse already-cached `-t500x500.` / `-t300x300.` sibling variant to avoid double downloads & RAM!
        if !high_priority
            && let Some(alt) = alt_size_url(url)
            && let Some(entry) = self.cache.get_mut(&alt)
        {
            entry.last_used = self.tick;
            self.hits = self.hits.saturating_add(1);
            return Some(Arc::clone(&entry.image));
        }
        if self.in_flight.contains(url) {
            return None;
        }
        if self
            .failed
            .get(url)
            .is_some_and(|(until, _)| Instant::now() < *until)
        {
            return None;
        }
        self.in_flight.insert(url.to_string());
        let url_owned = url.to_string();
        let net = self.net.clone();
        let tx = self.tx.clone();
        let wake = self.wake.clone();
        let sem = self.semaphore.clone();
        let cache_path = self.cache_dir.join(format!("{:016x}.img", fnv1a_64(url)));
        let gen_atomic = self.generation.clone();
        let generation = gen_atomic.load(Ordering::Acquire);
        let cover_req_atomic = self.current_cover_req_id.clone();
        let max_cover_px = self.max_cover_px.load(Ordering::Acquire);

        self.rt.spawn(async move {
            let is_cancelled = || {
                if let Some(rid) = cover_req_id {
                    cover_req_atomic.load(Ordering::Acquire) != rid
                } else {
                    !high_priority && gen_atomic.load(Ordering::Acquire) != generation
                }
            };
            let Ok(permit) = sem.acquire_owned().await else {
                let _ = tx.send(DecodedMsg::Failed {
                    url: url_owned,
                    generation,
                    cover_req_id,
                });
                return;
            };
            if is_cancelled() {
                drop(permit);
                let _ = tx.send(DecodedMsg::Failed {
                    url: url_owned,
                    generation,
                    cover_req_id,
                });
                return;
            }

            let disk_bytes = tokio::task::spawn_blocking({
                let p = cache_path.clone();
                move || {
                    std::fs::read(&p)
                        .ok()
                        .filter(|b| b.len() > 64 && b.len() <= MAX_IMAGE_BYTES)
                }
            })
            .await
            .ok()
            .flatten();

            let mut from_disk = disk_bytes.is_some();
            let mut raw_bytes: Option<Vec<u8>> = disk_bytes;

            // Validate disk cache first; if corrupt (e.g. cached HTML error page), delete and re-fetch!
            if let Some(ref b) = raw_bytes
                && detect_supported_format(b).is_none()
            {
                let p_del = cache_path.clone();
                tokio::task::spawn_blocking(move || {
                    let _ = std::fs::remove_file(p_del);
                });
                raw_bytes = None;
                from_disk = false;
            }

            if raw_bytes.is_none() {
                let candidates = build_fallback_urls(&url_owned);
                for cand in candidates {
                    if is_cancelled() {
                        drop(permit);
                        let _ = tx.send(DecodedMsg::Failed {
                            url: url_owned,
                            generation,
                            cover_req_id,
                        });
                        return;
                    }
                    if let Ok(resp) = net.get_bytes(&cand, &[]).await
                        && resp.status.as_u16() < 400
                        && resp.body.len() > 64
                        && resp.body.len() <= MAX_IMAGE_BYTES
                    {
                        raw_bytes = Some(resp.body.to_vec());
                        break;
                    }
                }
            }

            // Release network semaphore before CPU decode/validation work!
            drop(permit);

            let Some(bytes) = raw_bytes else {
                let _ = tx.send(DecodedMsg::Failed {
                    url: url_owned,
                    generation,
                    cover_req_id,
                });
                wake_ui(&wake);
                return;
            };

            if is_cancelled() {
                let _ = tx.send(DecodedMsg::Failed {
                    url: url_owned,
                    generation,
                    cover_req_id,
                });
                return;
            }

            // Validate, downscale to `max_cover_px`, and extract dominant color on blocking pool.
            let p_save = cache_path.clone();
            let validated = tokio::task::spawn_blocking(move || {
                validate_and_extract(bytes, !from_disk, &p_save, max_cover_px)
            })
            .await
            .ok()
            .flatten();

            let Some((final_bytes, format, accent, color_class, cover_palette, cover_grid)) = validated else {
                let _ = tx.send(DecodedMsg::Failed {
                    url: url_owned,
                    generation,
                    cover_req_id,
                });
                wake_ui(&wake);
                return;
            };

            if is_cancelled() {
                let _ = tx.send(DecodedMsg::Failed {
                    url: url_owned,
                    generation,
                    cover_req_id,
                });
                return;
            }

            let _ = tx.send(DecodedMsg::Ready {
                url: url_owned,
                generation,
                cover_req_id,
                bytes: final_bytes,
                format,
                accent,
                color_class,
                cover_palette,
                cover_grid,
            });
            wake_ui(&wake);
        });
        None
    }

    fn clear_last_current_cover(&mut self) {
        if let Some((_, old_img, _, _, _, _)) = self.last_current_cover.take()
            && !self.cache.values().any(|e| Arc::ptr_eq(&e.image, &old_img))
        {
            self.pending_evictions.push(old_img);
        }
    }

    /// Loads current-track artwork while retaining the previous track's cover only while the new
    /// track's artwork URL is present and currently in-flight.
    pub fn get_or_load_current_track(&mut self, url: Option<&str>) -> Option<Arc<Image>> {
        let Some(u) = url.filter(|s| is_usable_artwork_url(s)) else {
            self.clear_last_current_cover();
            return None;
        };
        let req_id = self.current_cover_req_id.load(Ordering::Acquire);
        if let Some(img) = self.get_or_load_inner(u, true, Some(req_id)) {
            let acc = self.accent_for_url(u);
            let cls = self.color_class_for_url(u);
            let pal = self.palette_for_url(u);
            let grid = self.grid_for_url(u);
            if let Some((_, old_img, _, _, _, _)) = self
                .last_current_cover
                .replace((u.to_string(), Arc::clone(&img), acc, cls, pal, grid))
                && !Arc::ptr_eq(&old_img, &img)
                && !self.cache.values().any(|e| Arc::ptr_eq(&e.image, &old_img))
            {
                self.pending_evictions.push(old_img);
            }
            return Some(img);
        }
        if self.in_flight.contains(u) {
            return self.last_current_cover.as_ref().map(|(_, i, _, _, _, _)| Arc::clone(i));
        }
        self.clear_last_current_cover();
        None
    }
}

fn is_usable_artwork_url(url: &str) -> bool {
    !url.is_empty() && !url.contains("default_avatar")
}

fn validate_and_extract(
    bytes: Vec<u8>,
    save_to_disk: bool,
    cache_path: &std::path::Path,
    max_cover_px: u32,
) -> Option<ExtractedCoverData> {
    let mut reader = image::ImageReader::new(Cursor::new(&bytes))
        .with_guessed_format()
        .ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(4096);
    limits.max_image_height = Some(4096);
    limits.max_alloc = Some(64 * 1024 * 1024);
    reader.limits(limits);

    let img = reader.decode().ok()?;
    let thumb = img.thumbnail(48, 48).to_rgba8();
    let analyzed = rc_ui_core::theme::analyze_cover_colors(thumb.as_raw());
    let (color_class, cover_palette) = match analyzed {
        Some((cls, pal)) => (Some(cls), Some(pal)),
        None => (None, None),
    };
    let raw_grid = rc_ui_core::theme::extract_cover_grid(thumb.as_raw(), thumb.width(), thumb.height());
    let cover_grid = match (color_class, raw_grid) {
        (Some(cls), Some(g)) if cls.is_monochrome() => Some(g.to_grayscale()),
        (_, g) => g,
    };
    let accent = color_class.and_then(|c| c.chromatic_accent());

    // Persist the validated source bytes to disk cache before in-memory downscaling so
    // switching performance profiles later never degrades cached disk artwork.
    let orig_supported = detect_supported_format(&bytes);
    if save_to_disk {
        if orig_supported.is_some() {
            let _ = std::fs::write(cache_path, &bytes);
        } else {
            let mut png_buf = Vec::new();
            if img
                .write_to(&mut Cursor::new(&mut png_buf), image::ImageFormat::Png)
                .is_ok()
            {
                let _ = std::fs::write(cache_path, &png_buf);
            }
        }
    }

    let max_dim = max_cover_px.clamp(64, 512);
    let (final_bytes, format) = if img.width() > max_dim || img.height() > max_dim {
        let resized = img.resize(max_dim, max_dim, image::imageops::FilterType::Triangle);
        encode_for_gpui(&resized)?
    } else if let Some(fmt) = orig_supported {
        (bytes, fmt)
    } else {
        // Re-encode GIF/BMP/etc. into PNG/JPEG so GPUI's static decoder always succeeds.
        encode_for_gpui(&img)?
    };

    Some((final_bytes, format, accent, color_class, cover_palette, cover_grid))
}

fn encode_for_gpui(img: &image::DynamicImage) -> Option<(Vec<u8>, ImageFormat)> {
    if img.color().has_alpha() {
        let mut png_buf = Vec::new();
        img.write_to(&mut Cursor::new(&mut png_buf), image::ImageFormat::Png)
            .ok()?;
        Some((png_buf, ImageFormat::Png))
    } else {
        let rgb = img.to_rgb8();
        let mut jpg_buf = Vec::with_capacity(16 * 1024);
        let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpg_buf, 88);
        enc.encode_image(&rgb).ok()?;
        Some((jpg_buf, ImageFormat::Jpeg))
    }
}

fn detect_supported_format(bytes: &[u8]) -> Option<ImageFormat> {
    if bytes.starts_with(&[0x89, b'P', b'N', b'G']) {
        Some(ImageFormat::Png)
    } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some(ImageFormat::Webp)
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some(ImageFormat::Jpeg)
    } else {
        None
    }
}

fn alt_size_url(url: &str) -> Option<String> {
    if url.contains("-t300x300.") {
        Some(url.replace("-t300x300.", "-t500x500."))
    } else if url.contains("-t500x500.") {
        Some(url.replace("-t500x500.", "-t300x300."))
    } else {
        None
    }
}

fn build_fallback_urls(url: &str) -> Vec<String> {
    let mut out = vec![url.to_string()];
    if url.contains("-t500x500.") {
        out.push(url.replace("-t500x500.", "-t300x300."));
        out.push(url.replace("-t500x500.", "-large."));
    } else if url.contains("-t300x300.") {
        out.push(url.replace("-t300x300.", "-large."));
    }
    out
}

fn fnv1a_64(s: &str) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for &b in s.as_bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_test_store(rt: &tokio::runtime::Runtime) -> GpuiImageStore {
        let (tx, rx) = std::sync::mpsc::channel();
        let net = NetClient::new(rc_net::NetConfig::default());
        let wake = Arc::new(parking_lot::Mutex::new(None));
        GpuiImageStore {
            rt: rt.handle().clone(),
            net,
            cache_dir: std::env::temp_dir().join("nimbus_img_test"),
            wake,
            tx,
            rx,
            cache: HashMap::new(),
            in_flight: HashSet::new(),
            failed: HashMap::new(),
            pending_evictions: Vec::new(),
            max_entries: DEFAULT_MAX_ENTRIES,
            max_cover_px: Arc::new(AtomicU32::new(DEFAULT_MAX_COVER_PX)),
            tick: 0,
            generation: Arc::new(AtomicU64::new(1)),
            current_cover_req_id: Arc::new(AtomicU64::new(1)),
            current_cover_track_id: 0,
            current_cover_url: String::new(),
            hits: 0,
            evictions: 0,
            last_current_cover: None,
            pinned_covers: [None, None],
            semaphore: Arc::new(tokio::sync::Semaphore::new(1)),
        }
    }

    fn dummy_image(seed: u8) -> Arc<Image> {
        Arc::new(Image::from_bytes(ImageFormat::Png, vec![0x89, b'P', b'N', b'G', seed]))
    }

    #[test]
    fn fnv1a_and_format_detection_work() {
        assert_ne!(fnv1a_64("https://a.jpg"), fnv1a_64("https://b.jpg"));
        assert_eq!(detect_supported_format(&[0x89, b'P', b'N', b'G', 0, 0]), Some(ImageFormat::Png));
        assert_eq!(detect_supported_format(b"RIFF\x00\x00\x00\x00WEBP"), Some(ImageFormat::Webp));
        assert_eq!(detect_supported_format(&[0xFF, 0xD8, 0xFF]), Some(ImageFormat::Jpeg));
        assert_eq!(detect_supported_format(b"<html>error</html>"), None);
    }

    #[test]
    fn usable_artwork_url_filters_empty_and_default_avatar() {
        assert!(!is_usable_artwork_url(""));
        assert!(!is_usable_artwork_url("https://a-v2.sndcdn.com/assets/images/default_avatar_large.png"));
        assert!(is_usable_artwork_url("https://i1.sndcdn.com/artworks-abc-t500x500.jpg"));
    }

    #[test]
    fn max_entries_clamps_to_safe_bounds() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let mut store = make_test_store(&rt);
        assert_eq!(store.max_entries, DEFAULT_MAX_ENTRIES);
        store.set_max_entries(12);
        assert_eq!(store.max_entries, 32);
        store.set_max_entries(999);
        assert_eq!(store.max_entries, 160);
    }

    #[test]
    fn validate_and_extract_downscales_oversized_covers() {
        let big = image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
            1080,
            1080,
            image::Rgb([40, 120, 220]),
        ));
        let mut raw_png = Vec::new();
        big.write_to(&mut Cursor::new(&mut raw_png), image::ImageFormat::Png)
            .unwrap();
        let tmp_path = std::env::temp_dir().join("nimbus_downscale_test.img");
        let (encoded, fmt, _, _, _, _) =
            validate_and_extract(raw_png, false, &tmp_path, 336).expect("valid image");
        assert_eq!(fmt, ImageFormat::Jpeg);
        let decoded = image::load_from_memory(&encoded).unwrap();
        assert_eq!(decoded.width(), 336);
        assert_eq!(decoded.height(), 336);
    }

    #[test]
    fn evict_protects_recent_entries_until_hard_cap() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let mut store = make_test_store(&rt);
        store.set_max_entries(128);
        store.tick = 10;

        // 130 entries touched in the current tick: must NOT be evicted.
        for i in 0..130usize {
            store.cache.insert(
                format!("https://img/{i}.jpg"),
                CachedImageEntry {
                    image: dummy_image(i as u8),
                    dominant_accent: None,
                    color_class: None,
                    cover_palette: None,
                    cover_grid: None,
                    last_used: 10,
                },
            );
        }
        store.evict_if_needed();
        assert_eq!(store.cache.len(), 130);

        // Make 2 entries stale (tick - last_used > 2): those 2 should evict down to 128.
        store.cache.get_mut("https://img/0.jpg").unwrap().last_used = 7;
        store.cache.get_mut("https://img/1.jpg").unwrap().last_used = 6;
        store.evict_if_needed();
        assert_eq!(store.cache.len(), 128);
        assert!(!store.cache.contains_key("https://img/0.jpg"));
        assert!(!store.cache.contains_key("https://img/1.jpg"));

        // Over hard cap (128 + 64 = 192), evicts even recent entries down to hard cap.
        for i in 130..200usize {
            store.cache.insert(
                format!("https://img/{i}.jpg"),
                CachedImageEntry {
                    image: dummy_image(i as u8),
                    dominant_accent: None,
                    color_class: None,
                    cover_palette: None,
                    cover_grid: None,
                    last_used: 10,
                },
            );
        }
        assert!(store.cache.len() > 192);
        store.evict_if_needed();
        assert_eq!(store.cache.len(), 192);
    }

    #[test]
    fn exact_and_current_track_never_return_stale_or_default_avatar() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let mut store = make_test_store(&rt);
        let old_url = "https://i1.sndcdn.com/artworks-old-t500x500.jpg";
        let old_img = dummy_image(1);
        store.cache.insert(
            old_url.to_string(),
            CachedImageEntry {
                image: Arc::clone(&old_img),
                dominant_accent: Some([10, 20, 30, 255]),
                color_class: Some(CoverColorClass::Chromatic([10, 20, 30])),
                cover_palette: None,
                cover_grid: None,
                last_used: 1,
            },
        );
        assert!(store.get_or_load_current_track(Some(old_url)).is_some());
        assert_eq!(store.current_track_accent(), Some([10, 20, 30, 255]));

        // Exact load with sibling -t300x300 returns cached -t500x500.
        let old_t300 = "https://i1.sndcdn.com/artworks-old-t300x300.jpg";
        store.in_flight.insert(old_t300.to_string());
        let sib = store.get_exact_or_load(old_t300).unwrap();
        assert!(Arc::ptr_eq(&sib, &old_img));

        // Exact load for an uncached new track (in-flight so no network) NEVER returns old cover.
        let new_url = "https://i1.sndcdn.com/artworks-new-t500x500.jpg";
        store.in_flight.insert(new_url.to_string());
        assert!(store.get_exact_or_load(new_url).is_none());

        // Current track retains old cover ONLY while new URL is in-flight.
        let held = store.get_or_load_current_track(Some(new_url)).unwrap();
        assert!(Arc::ptr_eq(&held, &old_img));

        // Once new URL fails (no longer in-flight, in backoff), stale cover is cleared and None returned.
        store.in_flight.remove(new_url);
        store.failed.insert(new_url.to_string(), (Instant::now() + Duration::from_secs(60), 1));
        assert!(store.get_or_load_current_track(Some(new_url)).is_none());
        assert!(store.current_track_accent().is_none());

        // None or default_avatar also clears and returns None.
        assert!(store.get_or_load_current_track(Some(old_url)).is_some());
        assert!(store.get_or_load_current_track(None).is_none());
        assert!(store.last_current_cover.is_none());

        assert!(store.get_or_load_current_track(Some(old_url)).is_some());
        assert!(
            store
                .get_or_load_current_track(Some("https://a-v2.sndcdn.com/assets/default_avatar.png"))
                .is_none()
        );
        assert!(store.last_current_cover.is_none());
    }

    #[test]
    fn stale_cover_decode_result_is_silently_discarded() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let mut store = make_test_store(&rt);
        let url_a = "https://i1.sndcdn.com/artworks-track-a-t500x500.jpg";
        let url_b = "https://i1.sndcdn.com/artworks-track-b-t500x500.jpg";

        let req_a = store.bind_current_track_cover(101, url_a);
        let req_b = store.bind_current_track_cover(202, url_b);
        assert!(req_b > req_a);

        // Simulate Track A finishing AFTER user already switched to Track B.
        store.in_flight.insert(url_a.to_string());
        store
            .tx
            .send(DecodedMsg::Ready {
                url: url_a.to_string(),
                generation: store.generation.load(Ordering::Acquire),
                cover_req_id: Some(req_a),
                bytes: vec![0x89, b'P', b'N', b'G', 1],
                format: ImageFormat::Png,
                accent: Some([250, 20, 20, 255]),
                color_class: Some(CoverColorClass::Chromatic([250, 20, 20])),
                cover_palette: None,
                cover_grid: None,
            })
            .unwrap();
        let _ = store.poll_decoded();

        assert!(!store.in_flight.contains(url_a));
        assert!(store.accent_for_url(url_a).is_none());
        assert!(store.current_track_accent().is_none());

        // Track B completing with matching req_b succeeds and updates current accent.
        store.in_flight.insert(url_b.to_string());
        store
            .tx
            .send(DecodedMsg::Ready {
                url: url_b.to_string(),
                generation: store.generation.load(Ordering::Acquire),
                cover_req_id: Some(req_b),
                bytes: vec![0x89, b'P', b'N', b'G', 2],
                format: ImageFormat::Png,
                accent: Some([40, 140, 240, 255]),
                color_class: Some(CoverColorClass::Chromatic([40, 140, 240])),
                cover_palette: None,
                cover_grid: None,
            })
            .unwrap();
        let _ = store.poll_decoded();

        assert_eq!(store.accent_for_url(url_b), Some([40, 140, 240, 255]));
        assert_eq!(
            store.color_class_for_url(url_b),
            Some(CoverColorClass::Chromatic([40, 140, 240]))
        );
        assert_eq!(store.current_track_accent(), Some([40, 140, 240, 255]));
    }

    fn make_solid_rgba(w: usize, h: usize, rgb: [u8; 3]) -> Vec<u8> {
        let mut out = Vec::with_capacity(w * h * 4);
        for _ in 0..(w * h) {
            out.extend_from_slice(&[rgb[0], rgb[1], rgb[2], 255]);
        }
        out
    }

    #[test]
    fn classify_cover_colors_handles_white_spots_bw_blue_and_pink() {
        // Pure white cover -> MonochromeLight
        let white = make_solid_rgba(48, 48, [250, 250, 250]);
        assert_eq!(
            rc_ui_core::theme::classify_cover_colors(&white),
            Some(CoverColorClass::MonochromeLight)
        );

        // White cover with small ~6% red-brown spot (like heel/logo) -> MonochromeLight
        let mut white_spot = make_solid_rgba(48, 48, [248, 248, 248]);
        for y in 0..12 {
            for x in 0..12 {
                let off = (y * 48 + x) * 4;
                white_spot[off..off + 4].copy_from_slice(&[178, 52, 42, 255]);
            }
        }
        assert_eq!(
            rc_ui_core::theme::classify_cover_colors(&white_spot),
            Some(CoverColorClass::MonochromeLight)
        );

        // Dark B&W cover with small ~6% muted warm spot -> MonochromeDark
        let mut bw_spot = make_solid_rgba(48, 48, [26, 26, 28]);
        for y in 0..12 {
            for x in 0..12 {
                let off = (y * 48 + x) * 4;
                bw_spot[off..off + 4].copy_from_slice(&[157, 106, 93, 255]);
            }
        }
        assert_eq!(
            rc_ui_core::theme::classify_cover_colors(&bw_spot),
            Some(CoverColorClass::MonochromeDark)
        );

        // Bright blue cover -> Chromatic blue
        let blue = make_solid_rgba(48, 48, [30, 104, 230]);
        match rc_ui_core::theme::classify_cover_colors(&blue) {
            Some(CoverColorClass::Chromatic([r, _, b])) => assert!(b > r + 60),
            other => panic!("expected Chromatic blue, got {other:?}"),
        }

        // Pink cover -> Chromatic pink
        let pink = make_solid_rgba(48, 48, [238, 96, 162]);
        match rc_ui_core::theme::classify_cover_colors(&pink) {
            Some(CoverColorClass::Chromatic([r, g, b])) => {
                assert!(r > b && b > g, "expected pink dominance, got ({r},{g},{b})");
            }
            other => panic!("expected Chromatic pink, got {other:?}"),
        }
    }
}
