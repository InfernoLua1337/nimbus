//! Cross-platform custom wallpaper & live MP4 engine for Nimbus.
//!
//! - Images (`png`, `jpg`, `jpeg`, `webp`, `gif`): decoded on a worker thread with bounded size
//!   and delivered as `gpui::RenderImage` (works identically on Windows D3D11 and Linux WGPU).
//! - Live MP4 wallpapers:
//!   - **Windows**: native Media Foundation (`IMFSourceReader`) decoding to RGB32/BGRA frames
//!     with zero external binaries.
//!   - **Linux**: streams looped BGRA frames from `ffmpeg` (if installed on PATH), otherwise
//!     reports a clear fallback status so the UI remains responsive.
//! - Properly drops previous `RenderImage` handles via [`WallpaperPlayer::drain_dropped_images`]
//!   so VRAM/atlas memory never leaks.

use anyhow::{Context, Result, bail};
use gpui::RenderImage;
use image::{Frame, RgbaImage};
use image::imageops::FilterType;
use parking_lot::Mutex;
use rc_ui_core::theme::{BackdropPreset, WallpaperConfig, WallpaperKind};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// Maximum wallpaper file size accepted for local import or server upload (25 MiB).
pub const MAX_WALLPAPER_BYTES: usize = 25 * 1024 * 1024;

/// Maximum decoded image/video width to protect RAM & VRAM.
const MAX_VIDEO_WIDTH: u32 = 1280;
const MAX_VIDEO_HEIGHT: u32 = 720;
const MAX_IMAGE_WIDTH: u32 = 1920;
const MAX_IMAGE_HEIGHT: u32 = 1080;

/// Target cap for live wallpaper FPS (keeps CPU/GPU usage very low).
const TARGET_VIDEO_FPS: f64 = 24.0;

/// Returns the safe wallpaper cache directory inside `themes_dir`.
pub fn wallpapers_cache_dir(themes_dir: &Path) -> PathBuf {
    themes_dir.join("wallpapers")
}

/// Resolves a wallpaper file path safely (prefers `local_path` if it exists, otherwise
/// checks `<themes_dir>/wallpapers/<sha256>.<ext>`).
pub fn resolve_wallpaper_path(cfg: &WallpaperConfig, themes_dir: &Path) -> Option<PathBuf> {
    if let Some(ref raw) = cfg.local_path {
        let p = PathBuf::from(raw);
        if p.is_file() {
            return Some(p);
        }
    }
    if let Some(name) = cfg.cached_file_name() {
        let p = wallpapers_cache_dir(themes_dir).join(name);
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

/// Detects wallpaper extension and kind from magic bytes.
pub fn detect_wallpaper_format(bytes: &[u8]) -> Option<(&'static str, WallpaperKind)> {
    if bytes.len() >= 12 && &bytes[4..8] == b"ftyp" {
        return Some(("mp4", WallpaperKind::VideoMp4));
    }
    if bytes.len() >= 8 && &bytes[..8] == b"\x89PNG\r\n\x1a\n" {
        return Some(("png", WallpaperKind::Image));
    }
    if bytes.len() >= 3 && &bytes[..3] == b"\xff\xd8\xff" {
        return Some(("jpg", WallpaperKind::Image));
    }
    if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Some(("webp", WallpaperKind::Image));
    }
    if bytes.len() >= 6 && (&bytes[..6] == b"GIF87a" || &bytes[..6] == b"GIF89a") {
        return Some(("gif", WallpaperKind::Image));
    }
    None
}

/// Validates and copies a user-selected local image or MP4 into `<themes_dir>/wallpapers/<sha256>.<ext>`.
/// Returns `(cached_path, sha256_hex, ext, kind)`.
pub fn import_wallpaper_file(
    src_path: &Path,
    themes_dir: &Path,
) -> Result<(PathBuf, String, String, WallpaperKind)> {
    let meta = std::fs::metadata(src_path).context(rc_ui_core::i18n::loc(
        "Failed to read wallpaper file",
        "Не удалось прочитать файл обоев",
    ))?;
    if meta.len() == 0 || meta.len() > MAX_WALLPAPER_BYTES as u64 {
        bail!(
            "{}",
            rc_ui_core::i18n::loc(
                "Wallpaper file must be 25 MB or smaller",
                "Файл обоев должен быть до 25 МБ",
            )
        );
    }
    let bytes = std::fs::read(src_path).context(rc_ui_core::i18n::loc(
        "Failed to load wallpaper file",
        "Не удалось загрузить файл обоев",
    ))?;
    let Some((ext, kind)) = detect_wallpaper_format(&bytes) else {
        bail!(
            "{}",
            rc_ui_core::i18n::loc(
                "Only MP4, PNG, JPG, WebP, and GIF are supported",
                "Поддерживаются только MP4, PNG, JPG, WebP и GIF",
            )
        );
    };
    let hash = rc_core::sha256_hex(&bytes);
    let dir = wallpapers_cache_dir(themes_dir);
    std::fs::create_dir_all(&dir)?;
    let dest = dir.join(format!("{hash}.{ext}"));
    if !dest.exists() {
        let tmp = dir.join(format!("{hash}.{ext}.part"));
        std::fs::write(&tmp, &bytes)?;
        if let Err(e) = std::fs::rename(&tmp, &dest) {
            let _ = std::fs::remove_file(&tmp);
            return Err(e.into());
        }
    }
    Ok((dest, hash, ext.to_string(), kind))
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum ActiveKey {
    None,
    File { path: PathBuf, is_video: bool },
}

struct SharedSlot {
    pending: Option<(u64, Arc<RenderImage>)>,
    last_error: Option<String>,
}

/// Background wallpaper decoder & frame swapper with automatic VRAM cleanup.
pub struct WallpaperPlayer {
    key: ActiveKey,
    generation: Arc<AtomicU64>,
    paused: Arc<AtomicBool>,
    stop_flag: Arc<AtomicBool>,
    slot: Arc<Mutex<SharedSlot>>,
    current_image: Option<Arc<RenderImage>>,
    dropped_images: Vec<Arc<RenderImage>>,
    last_error: Option<String>,
    anim_phase: f32,
    last_tick: Instant,
}

impl Default for WallpaperPlayer {
    fn default() -> Self {
        Self::new()
    }
}

impl WallpaperPlayer {
    pub fn new() -> Self {
        Self {
            key: ActiveKey::None,
            generation: Arc::new(AtomicU64::new(1)),
            paused: Arc::new(AtomicBool::new(false)),
            stop_flag: Arc::new(AtomicBool::new(false)),
            slot: Arc::new(Mutex::new(SharedSlot {
                pending: None,
                last_error: None,
            })),
            current_image: None,
            dropped_images: Vec::new(),
            last_error: None,
            anim_phase: 0.0,
            last_tick: Instant::now(),
        }
    }

    pub fn set_paused(&self, paused: bool) {
        self.paused.store(paused, Ordering::Release);
    }

    pub fn current_image(&self) -> Option<&Arc<RenderImage>> {
        self.current_image.as_ref()
    }

    pub fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }

    pub fn anim_phase(&self) -> f32 {
        self.anim_phase
    }

    /// Takes retired `RenderImage` handles so the caller can drop them from GPUI's GPU atlas.
    pub fn drain_dropped_images(&mut self) -> Vec<Arc<RenderImage>> {
        std::mem::take(&mut self.dropped_images)
    }

    pub fn clear(&mut self) {
        self.stop_flag.store(true, Ordering::Release);
        self.generation.fetch_add(1, Ordering::AcqRel);
        self.key = ActiveKey::None;
        self.last_error = None;
        if let Some(old) = self.current_image.take() {
            self.dropped_images.push(old);
        }
        let mut st = self.slot.lock();
        if let Some((_, old)) = st.pending.take() {
            self.dropped_images.push(old);
        }
        st.last_error = None;
    }

    /// Synchronizes the player with the current [`WallpaperConfig`].
    pub fn sync_config(&mut self, cfg: &WallpaperConfig, themes_dir: &Path, paused: bool) {
        self.set_paused(paused);
        let now = Instant::now();
        let dt = now.duration_since(self.last_tick).as_secs_f32().clamp(0.0, 0.25);
        self.last_tick = now;
        if !paused {
            self.anim_phase = (self.anim_phase + dt * cfg.playback_rate.clamp(0.25, 2.0)) % 3600.0;
        }

        let desired = match cfg.kind {
            WallpaperKind::Default | WallpaperKind::ShaderPreset => ActiveKey::None,
            WallpaperKind::Image => resolve_wallpaper_path(cfg, themes_dir)
                .map(|path| ActiveKey::File {
                    path,
                    is_video: false,
                })
                .unwrap_or(ActiveKey::None),
            WallpaperKind::VideoMp4 => resolve_wallpaper_path(cfg, themes_dir)
                .map(|path| ActiveKey::File {
                    path,
                    is_video: true,
                })
                .unwrap_or(ActiveKey::None),
        };

        if desired != self.key {
            self.clear();
            self.key = desired.clone();
            if let ActiveKey::File { path, is_video } = desired {
                let epoch = self.generation.fetch_add(1, Ordering::AcqRel) + 1;
                let stop = Arc::new(AtomicBool::new(false));
                self.stop_flag = Arc::clone(&stop);
                let paused_flag = Arc::clone(&self.paused);
                let slot = Arc::clone(&self.slot);
                let gen_ref = Arc::clone(&self.generation);
                let rate = cfg.playback_rate.clamp(0.25, 2.0);
                std::thread::Builder::new()
                    .name("nimbus-wallpaper".to_string())
                    .spawn(move || {
                        let res = if is_video {
                            run_video_loop(&path, epoch, &gen_ref, &stop, &paused_flag, rate, &slot)
                        } else {
                            load_static_image(&path, epoch, &gen_ref, &slot)
                        };
                        if let Err(err) = res
                            && !stop.load(Ordering::Acquire)
                            && gen_ref.load(Ordering::Acquire) == epoch
                        {
                            slot.lock().last_error = Some(err.to_string());
                        }
                    })
                    .ok();
            }
        }

        // Pull latest decoded frame into `current_image` (zero blocking).
        let active_gen = self.generation.load(Ordering::Acquire);
        let mut st = self.slot.lock();
        if let Some(err) = st.last_error.take() {
            self.last_error = Some(err);
        }
        if let Some((f_gen, img)) = st.pending.take() {
            if f_gen == active_gen {
                if let Some(old) = self.current_image.replace(img) {
                    self.dropped_images.push(old);
                }
            } else {
                self.dropped_images.push(img);
            }
        }
    }

    /// Returns smooth gradient colors for procedural presets.
    pub fn preset_gradient(
        preset: BackdropPreset,
        is_light: bool,
        phase: f32,
    ) -> ([u8; 3], [u8; 3], [u8; 3]) {
        let (a, b, glow) = preset.colors(is_light);
        let drift = (phase * 0.28).sin() * 0.5 + 0.5;
        let mix = |x: [u8; 3], y: [u8; 3], t: f32| -> [u8; 3] {
            [
                (x[0] as f32 + (y[0] as f32 - x[0] as f32) * t).round() as u8,
                (x[1] as f32 + (y[1] as f32 - x[1] as f32) * t).round() as u8,
                (x[2] as f32 + (y[2] as f32 - x[2] as f32) * t).round() as u8,
            ]
        };
        let top = mix(a, glow, 0.08 + drift * 0.10);
        let bot = mix(b, glow, 0.05 + (1.0 - drift) * 0.08);
        (top, bot, glow)
    }
}

impl Drop for WallpaperPlayer {
    fn drop(&mut self) {
        self.stop_flag.store(true, Ordering::Release);
    }
}

/// Converts raw tightly-packed RGBA pixels to BGRA in place (expected by GPUI `RenderImage`).
fn rgba_to_bgra_in_place(buf: &mut [u8]) {
    for px in buf.as_chunks_mut::<4>().0 {
        px.swap(0, 2);
    }
}

/// Builds a lightweight, creamy pre-blurred `128x128` backdrop texture directly from the
/// active track's real artwork bytes. Runs once per track change on a background thread
/// (~0.4 ms CPU, ~64 KiB VRAM) so per-frame rendering is just a single GPU quad — zero blur cost.
pub fn build_blurred_cover_image(bytes: &[u8], monochrome: bool) -> Option<Arc<RenderImage>> {
    let dyn_img = image::load_from_memory(bytes).ok()?;
    let small = dyn_img
        .resize_to_fill(128, 128, FilterType::Triangle)
        .to_rgba8();
    // Creamy photographic blur: preserves real light beams, room walls, shadows, and color zones
    // while removing sharp text/faces behind the glass UI.
    let mut blurred = image::imageops::blur(&small, 10.5);
    for px in blurred.as_chunks_mut::<4>().0 {
        let r = px[0] as f32;
        let g = px[1] as f32;
        let b = px[2] as f32;
        let lum = 0.299 * r + 0.587 * g + 0.114 * b;
        if monochrome {
            let v = lum.round().clamp(0.0, 255.0) as u8;
            px[0] = v;
            px[1] = v;
            px[2] = v;
        } else {
            // Gentle +20% saturation lift keeps dark atmospheric covers rich under the frosted scrim.
            let sat_boost = 1.20;
            px[0] = (lum + (r - lum) * sat_boost).round().clamp(0.0, 255.0) as u8;
            px[1] = (lum + (g - lum) * sat_boost).round().clamp(0.0, 255.0) as u8;
            px[2] = (lum + (b - lum) * sat_boost).round().clamp(0.0, 255.0) as u8;
        }
        px[3] = 255;
    }
    let mut bgra = blurred.into_raw();
    rgba_to_bgra_in_place(&mut bgra);
    make_render_image_from_bgra(128, 128, bgra).ok()
}

fn make_render_image_from_bgra(width: u32, height: u32, bgra: Vec<u8>) -> Result<Arc<RenderImage>> {
    let img = RgbaImage::from_raw(width, height, bgra)
        .context("failed to build RenderImage buffer")?;
    Ok(Arc::new(RenderImage::new(vec![Frame::new(img)])))
}

fn push_frame(
    epoch: u64,
    gen_ref: &AtomicU64,
    slot: &Mutex<SharedSlot>,
    img: Arc<RenderImage>,
) {
    if gen_ref.load(Ordering::Acquire) != epoch {
        return;
    }
    let mut st = slot.lock();
    st.pending = Some((epoch, img));
}

fn load_static_image(
    path: &Path,
    epoch: u64,
    gen_ref: &AtomicU64,
    slot: &Mutex<SharedSlot>,
) -> Result<()> {
    let dyn_img = image::open(path).context(rc_ui_core::i18n::loc(
        "Failed to open wallpaper image",
        "Не удалось открыть изображение обоев",
    ))?;
    let mut rgba = dyn_img.to_rgba8();
    let (w, h) = (rgba.width(), rgba.height());
    if w > MAX_IMAGE_WIDTH || h > MAX_IMAGE_HEIGHT {
        let scale = (MAX_IMAGE_WIDTH as f32 / w.max(1) as f32)
            .min(MAX_IMAGE_HEIGHT as f32 / h.max(1) as f32);
        let nw = (w as f32 * scale).round().max(1.0) as u32;
        let nh = (h as f32 * scale).round().max(1.0) as u32;
        rgba = image::imageops::resize(&rgba, nw, nh, FilterType::Triangle);
    }
    let (fw, fh) = (rgba.width(), rgba.height());
    let mut bgra = rgba.into_raw();
    rgba_to_bgra_in_place(&mut bgra);
    let img = make_render_image_from_bgra(fw, fh, bgra)?;
    push_frame(epoch, gen_ref, slot, img);
    Ok(())
}

/// Nearest-neighbor downscale of a potentially strided/bottom-up RGB32 (BGRA) buffer
/// into a tightly-packed opaque BGRA buffer when video exceeds `MAX_VIDEO_WIDTH/HEIGHT`.
#[cfg(target_os = "windows")]
fn downscale_rgb32_with_stride(
    src: &[u8],
    sw: u32,
    sh: u32,
    dw: u32,
    dh: u32,
    stride_bytes: isize,
) -> Option<Vec<u8>> {
    let row_bytes = (sw as usize).checked_mul(4)?;
    let abs_stride = stride_bytes.unsigned_abs().max(row_bytes);
    let min_needed = (sh as usize)
        .checked_sub(1)?
        .checked_mul(abs_stride)?
        .checked_add(row_bytes)?;
    if src.len() < min_needed {
        return None;
    }
    let bottom_up = stride_bytes < 0;
    let out_len = (dw as usize).checked_mul(dh as usize)?.checked_mul(4)?;
    let mut out = vec![0u8; out_len];
    if sw == dw && sh == dh && !bottom_up && abs_stride == row_bytes {
        out.copy_from_slice(&src[..out_len]);
        for px in out.as_chunks_mut::<4>().0 {
            px[3] = 255;
        }
        return Some(out);
    }
    for y in 0..dh {
        let sy_top = ((y as u64 * sh as u64) / dh as u64).min(sh.saturating_sub(1) as u64) as usize;
        let sy = if bottom_up {
            (sh as usize - 1).saturating_sub(sy_top)
        } else {
            sy_top
        };
        let row_start = sy * abs_stride;
        let dst_row = y as usize * dw as usize * 4;
        if sw == dw {
            let dst_slice = &mut out[dst_row..dst_row + row_bytes];
            dst_slice.copy_from_slice(&src[row_start..row_start + row_bytes]);
            for px in dst_slice.as_chunks_mut::<4>().0 {
                px[3] = 255;
            }
        } else {
            for x in 0..dw {
                let sx =
                    ((x as u64 * sw as u64) / dw as u64).min(sw.saturating_sub(1) as u64) as usize;
                let si = row_start + sx * 4;
                let di = dst_row + x as usize * 4;
                out[di] = src[si];
                out[di + 1] = src[si + 1];
                out[di + 2] = src[si + 2];
                out[di + 3] = 255;
            }
        }
    }
    Some(out)
}

fn target_video_size(src_w: u32, src_h: u32) -> (u32, u32) {
    let sw = src_w.max(2);
    let sh = src_h.max(2);
    if sw <= MAX_VIDEO_WIDTH && sh <= MAX_VIDEO_HEIGHT {
        return (sw, sh);
    }
    let scale = (MAX_VIDEO_WIDTH as f32 / sw as f32).min(MAX_VIDEO_HEIGHT as f32 / sh as f32);
    let dw = ((sw as f32 * scale).round() as u32).max(2) & !1;
    let dh = ((sh as f32 * scale).round() as u32).max(2) & !1;
    (dw, dh)
}

#[cfg(target_os = "windows")]
fn run_video_loop(
    path: &Path,
    epoch: u64,
    gen_ref: &AtomicU64,
    stop: &AtomicBool,
    paused: &AtomicBool,
    playback_rate: f32,
    slot: &Mutex<SharedSlot>,
) -> Result<()> {
    use windows::Win32::Media::MediaFoundation::{
        IMFMediaBuffer, IMFMediaType, IMFSample, IMFSourceReader, MF_API_VERSION,
        MF_MT_DEFAULT_STRIDE, MF_MT_FRAME_SIZE, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE,
        MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, MF_SOURCE_READER_FIRST_VIDEO_STREAM,
        MF_SOURCE_READERF_ENDOFSTREAM, MFCreateAttributes, MFCreateMediaType,
        MFCreateSourceReaderFromURL, MFMediaType_Video, MFShutdown, MFStartup,
        MFSTARTUP_NOSOCKET, MFVideoFormat_RGB32,
    };
    use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
    use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
    use windows::core::HSTRING;

    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let hr_mf = MFStartup(MF_API_VERSION, MFSTARTUP_NOSOCKET);
        if hr_mf.is_err() {
            CoUninitialize();
            bail!("Media Foundation init failed: {hr_mf:?}");
        }

        struct MfGuard;
        impl Drop for MfGuard {
            fn drop(&mut self) {
                unsafe {
                    let _ = MFShutdown();
                    CoUninitialize();
                }
            }
        }
        let _guard = MfGuard;

        let mut attrs = None;
        let _ = MFCreateAttributes(&mut attrs, 2);
        if let Some(ref a) = attrs {
            let _ = a.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 1);
            let _ = a.SetUINT32(
                &windows::Win32::Media::MediaFoundation::MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING,
                1,
            );
        }
        let url = HSTRING::from(path.as_os_str());
        let reader: IMFSourceReader = MFCreateSourceReaderFromURL(&url, attrs.as_ref())
            .context(rc_ui_core::i18n::loc(
            "Failed to open MP4 (Media Foundation)",
            "Не удалось открыть MP4 (Media Foundation)",
        ))?;

        // Request RGB32 (BGRA layout in memory on Windows).
        let out_type: IMFMediaType = MFCreateMediaType()?;
        out_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        out_type.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)?;
        reader
            .SetCurrentMediaType(MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32, None, &out_type)
            .context(rc_ui_core::i18n::loc(
            "MP4 codec is not supported by Media Foundation",
            "MP4 кодек не поддерживается Media Foundation",
        ))?;

        let cur_type = reader.GetCurrentMediaType(MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32)?;
        let frame_size = cur_type.GetUINT64(&MF_MT_FRAME_SIZE)?;
        let src_w = (frame_size >> 32) as u32;
        let src_h = (frame_size & 0xFFFF_FFFF) as u32;
        if src_w == 0 || src_h == 0 || src_w > 7680 || src_h > 4320 {
            bail!(
            "{}: {src_w}x{src_h}",
            rc_ui_core::i18n::loc("Invalid MP4 resolution", "Некорректное разрешение MP4")
        );
        }
        let default_stride = (src_w as isize) * 4;
        let stride_bytes = cur_type
            .GetUINT32(&MF_MT_DEFAULT_STRIDE)
            .map(|v| v as i32 as isize)
            .unwrap_or(default_stride);
        let (dst_w, dst_h) = target_video_size(src_w, src_h);
        let frame_interval = Duration::from_secs_f64(1.0 / (TARGET_VIDEO_FPS * playback_rate as f64));
        let mut next_frame_at = Instant::now();
        let mut decoded_first = false;
        let mut consecutive_eof = 0u32;

        while !stop.load(Ordering::Acquire) && gen_ref.load(Ordering::Acquire) == epoch {
            if paused.load(Ordering::Acquire) && decoded_first {
                std::thread::sleep(Duration::from_millis(90));
                next_frame_at = Instant::now();
                continue;
            }

            let mut flags = 0u32;
            let mut sample: Option<IMFSample> = None;
            let hr = reader.ReadSample(
                MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32,
                0,
                None,
                Some(&mut flags),
                None,
                Some(&mut sample),
            );
            if hr.is_err() {
                break;
            }
            if (flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32) != 0 {
                consecutive_eof += 1;
                if consecutive_eof >= 3 || (!decoded_first && consecutive_eof >= 2) {
                    if !decoded_first {
                        bail!(
                            "{}",
                            rc_ui_core::i18n::loc(
                                "MP4 contains no decodable video frames",
                                "MP4 не содержит декодируемых видеокадров",
                            )
                        );
                    }
                    break;
                }
                // Loop cleanly back to start (VT_I8 = 0).
                let pos = PROPVARIANT::from(0i64);
                let _ = reader.SetCurrentPosition(&windows::core::GUID::zeroed(), &pos);
                std::thread::sleep(Duration::from_millis(16));
                continue;
            }
            let Some(sample) = sample else {
                continue;
            };
            let buffer: IMFMediaBuffer = sample.ConvertToContiguousBuffer()?;
            let mut ptr: *mut u8 = std::ptr::null_mut();
            let mut max_len = 0u32;
            let mut cur_len = 0u32;
            buffer.Lock(&mut ptr, Some(&mut max_len), Some(&mut cur_len))?;
            let maybe_bgra = if !ptr.is_null() {
                let raw = std::slice::from_raw_parts(ptr, cur_len as usize);
                downscale_rgb32_with_stride(raw, src_w, src_h, dst_w, dst_h, stride_bytes)
            } else {
                None
            };
            let _ = buffer.Unlock();
            if let Some(bgra) = maybe_bgra
                && let Ok(img) = make_render_image_from_bgra(dst_w, dst_h, bgra)
            {
                push_frame(epoch, gen_ref, slot, img);
                decoded_first = true;
                consecutive_eof = 0;
            }

            next_frame_at += frame_interval;
            let now = Instant::now();
            if next_frame_at > now {
                std::thread::sleep(next_frame_at - now);
            } else {
                next_frame_at = now;
            }
        }
    }
    Ok(())
}

#[cfg(not(target_os = "windows"))]
fn run_video_loop(
    path: &Path,
    epoch: u64,
    gen_ref: &AtomicU64,
    stop: &AtomicBool,
    paused: &AtomicBool,
    playback_rate: f32,
    slot: &Mutex<SharedSlot>,
) -> Result<()> {
    use std::io::Read;
    use std::process::{Command, Stdio};

    let (w, h) = (960u32, 540u32);
    let fps = (TARGET_VIDEO_FPS * playback_rate as f64).clamp(6.0, 30.0);
    let mut child = Command::new("ffmpeg")
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-stream_loop",
            "-1",
            "-i",
        ])
        .arg(path)
        .args([
            "-vf",
            &format!("scale={w}:{h}:force_original_aspect_ratio=increase,crop={w}:{h}"),
            "-r",
            &format!("{fps:.2}"),
            "-f",
            "rawvideo",
            "-pix_fmt",
            "bgra",
            "-",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .context(rc_ui_core::i18n::loc(
            "Install ffmpeg for live MP4 wallpapers on Linux",
            "Для живых MP4-обоев на Linux установите ffmpeg",
        ))?;

    let mut stdout = child
        .stdout
        .take()
        .context("ffmpeg stdout unavailable")?;
    let frame_bytes = (w as usize) * (h as usize) * 4;
    let frame_interval = Duration::from_secs_f64(1.0 / fps);
    let mut decoded_first = false;

    while !stop.load(Ordering::Acquire) && gen_ref.load(Ordering::Acquire) == epoch {
        if paused.load(Ordering::Acquire) && decoded_first {
            std::thread::sleep(Duration::from_millis(120));
            continue;
        }
        let mut frame = vec![0u8; frame_bytes];
        if stdout.read_exact(&mut frame).is_err() {
            break;
        }
        if let Ok(img) = make_render_image_from_bgra(w, h, frame) {
            push_frame(epoch, gen_ref, slot, img);
            decoded_first = true;
        }
        std::thread::sleep(frame_interval / 2);
    }
    let _ = child.kill();
    let _ = child.wait();
    Ok(())
}
