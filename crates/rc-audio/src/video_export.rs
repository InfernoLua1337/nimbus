//! Offline MP4 Video Snippet Exporter matching Nimbus's fullscreen Karaoke aesthetic.
//!
//! - Deterministic frame-by-frame offline render at exact fractional timestamps `t = i / fps`
//!   (no real-time recording, no `timeupdate`, no integer-second quantization).
//! - Pre-bakes all static pixels once before the frame loop into an RGB24 base buffer:
//!   deep dark cover-blurred backdrop with soft vignette & dither, compact left-aligned header
//!   (rounded cover + track title + artist), and subtle bottom `Nimbus` signature.
//! - Pre-renders left-aligned multi-line lyrics with `(adlib)` backing-vocal styling and
//!   per-word glyph alpha sprites (supports both word-synced ELRC and line-synced LRC).
//! - Renders each frame with critically-damped spring scroll (~380 ms), smooth opacity & scale
//!   transitions, pixel-accurate vertical fade mask, subpixel-smooth progress bar, and `m:ss`
//!   timestamps — streaming RGB24 frames concurrently via a recycled buffer pool into FFmpeg
//!   (auto-detected hardware H.264 encoder with automatic `libx264 -preset veryfast` fallback).

use crate::dsp::{DspConfig, DspProcessor, WsolaStretcher};
use anyhow::{Context, Result, bail};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub const VIDEO_FPS: u32 = 60;
const FADE_MS: f32 = 300.0;
const FRAME_POOL_SIZE: usize = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SnippetFormat {
    Vertical9x16,
    Square1x1,
}

impl SnippetFormat {
    pub fn dimensions(self) -> (u32, u32) {
        match self {
            Self::Vertical9x16 => (1080, 1920),
            Self::Square1x1 => (1080, 1080),
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Vertical9x16 => "9:16",
            Self::Square1x1 => "1:1",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnippetLyricWord {
    /// Start time relative to the start of the snippet (ms; may be negative for context lines).
    pub start_ms: i64,
    /// End time relative to the start of the snippet (ms).
    pub end_ms: i64,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnippetLyricLine {
    /// Start time relative to the start of the snippet (ms; may be negative for context lines).
    pub start_ms: i64,
    /// End time relative to the start of the snippet (ms).
    pub end_ms: i64,
    pub text: String,
    /// Optional word-level timestamps (ELRC / Whisper). Empty for line-only LRC.
    pub words: Vec<SnippetLyricWord>,
}

#[derive(Debug, Clone)]
pub struct VideoExportRequest {
    pub output_path: PathBuf,
    pub format: SnippetFormat,
    pub title: String,
    pub artist: String,
    pub accent_rgb: [u8; 3],
    pub cover_rgba: Option<(u32, u32, Arc<Vec<u8>>)>,
    pub lyrics: Vec<SnippetLyricLine>,
    pub sample_rate: u32,
    pub stereo_pcm: Vec<f32>,
    pub apply_fx: bool,
    pub dsp_config: DspConfig,
    pub ffmpeg_path: PathBuf,
    pub font_family: String,
    pub font_blobs: Vec<Arc<Vec<u8>>>,
}

#[derive(Debug, Clone)]
pub enum ExportProgress {
    AudioProcessing,
    RenderingFrame { done: u32, total: u32 },
    Finalizing,
}

struct TempFileGuard(PathBuf);

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Searches for `ffmpeg.exe` in:
/// 1. The application directory (next to current executable)
/// 2. The supplied Nimbus AppData directory (`ffmpeg.exe` or `bin/ffmpeg.exe`)
/// 3. `%LOCALAPPDATA%\Nimbus` fallback
/// 4. System `PATH`
pub fn find_ffmpeg(appdata_dir: Option<&Path>) -> Option<PathBuf> {
    let exe_name = if cfg!(windows) {
        "ffmpeg.exe"
    } else {
        "ffmpeg"
    };
    let mut candidates = Vec::new();
    if let Ok(cur_exe) = std::env::current_exe()
        && let Some(dir) = cur_exe.parent()
    {
        candidates.push(dir.join(exe_name));
        candidates.push(dir.join("bin").join(exe_name));
    }
    if let Some(dir) = appdata_dir {
        candidates.push(dir.join(exe_name));
        candidates.push(dir.join("bin").join(exe_name));
        candidates.push(dir.join("ffmpeg").join(exe_name));
        candidates.push(dir.join("ffmpeg").join("bin").join(exe_name));
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        let nb = PathBuf::from(local).join("Nimbus");
        candidates.push(nb.join(exe_name));
        candidates.push(nb.join("bin").join(exe_name));
        candidates.push(nb.join("ffmpeg").join(exe_name));
    }
    for p in candidates {
        if p.is_file() {
            return Some(p);
        }
    }
    if let Some(path_var) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let p = dir.join(exe_name);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

/// Downloads a static Windows `ffmpeg.exe` build into `dest_dir` with progress reporting.
pub async fn download_ffmpeg_to_dir(
    net: &rc_net::NetClient,
    dest_dir: &Path,
    cancel: Arc<AtomicBool>,
    on_progress: impl Fn(f32, &str) + Send + Sync + 'static,
) -> Result<PathBuf> {
    let target_dir = dest_dir.join("ffmpeg");
    std::fs::create_dir_all(&target_dir).context("Failed to create ffmpeg directory")?;
    let zip_path = target_dir.join("ffmpeg-download.zip");
    let _zip_guard = TempFileGuard(zip_path.clone());

    const URLS: &[&str] = &[
        "https://www.gyan.dev/ffmpeg/builds/ffmpeg-release-essentials.zip",
        "https://github.com/BtbN/FFmpeg-Builds/releases/download/latest/ffmpeg-master-latest-win64-gpl.zip",
    ];

    let on_prog = Arc::new(on_progress);
    on_prog(0.02, rc_net::loc("Downloading FFmpeg…", "Скачивание FFmpeg…"));

    let mut downloaded = false;
    let mut last_err = None;
    for url in URLS {
        if cancel.load(Ordering::Acquire) {
            bail!("{}", rc_net::loc("Download canceled", "Загрузка отменена"));
        }
        let prog_cb = on_prog.clone();
        let cancel_cb = cancel.clone();
        let res = net
            .download_to_file(url, &zip_path, move |done, total| {
                if cancel_cb.load(Ordering::Acquire) {
                    return;
                }
                let frac = if total > 0 {
                    (done as f32 / total as f32).clamp(0.0, 1.0)
                } else {
                    0.25
                };
                prog_cb(
                    0.04 + frac * 0.78,
                    rc_net::loc("Downloading FFmpeg…", "Скачивание FFmpeg…"),
                );
            })
            .await;
        match res {
            Ok(()) => {
                downloaded = true;
                break;
            }
            Err(e) => {
                last_err = Some(e);
            }
        }
    }
    if !downloaded {
        return Err(last_err.unwrap_or_else(|| {
            anyhow::anyhow!("{}", rc_net::loc("Failed to download FFmpeg", "Не удалось скачать FFmpeg"))
        }));
    }
    if cancel.load(Ordering::Acquire) {
        bail!("{}", rc_net::loc("Download canceled", "Загрузка отменена"));
    }

    on_prog(0.86, rc_net::loc("Extracting FFmpeg…", "Распаковка FFmpeg…"));
    let final_path = target_dir.join("ffmpeg.exe");
    let _ = std::fs::remove_file(&final_path);
    extract_single_file_from_zip(&zip_path, "ffmpeg.exe", &final_path).context(rc_net::loc(
        "Failed to extract ffmpeg.exe from archive",
        "Не удалось распаковать ffmpeg.exe из архива",
    ))?;

    on_prog(1.0, rc_net::loc("FFmpeg ready", "FFmpeg готов"));
    Ok(final_path)
}

/// Pure-Rust, zero-PowerShell PKZIP extractor that locates a single file by basename
/// (e.g. `ffmpeg.exe`) inside a `.zip` archive and writes it directly to `dest_path`.
fn extract_single_file_from_zip(
    archive_path: &Path,
    target_basename: &str,
    dest_path: &Path,
) -> Result<()> {
    use flate2::read::DeflateDecoder;
    use std::io::{Read, Write};

    const MAX_ARCHIVE_BYTES: usize = 512 * 1024 * 1024;
    const MAX_UNPACKED_FILE: u64 = 512 * 1024 * 1024;
    const MAX_ENTRIES: usize = 4096;

    let data = std::fs::read(archive_path)
        .with_context(|| format!("Не удалось прочитать ZIP {}", archive_path.display()))?;
    anyhow::ensure!(
        data.len() >= 22 && data.len() <= MAX_ARCHIVE_BYTES,
        "Некорректный размер ZIP-архива"
    );

    let search_start = data.len().saturating_sub(22 + 65_535);
    let eocd_pos = (search_start..=data.len() - 22)
        .rev()
        .find(|&i| &data[i..i + 4] == b"PK\x05\x06")
        .ok_or_else(|| anyhow::anyhow!("ZIP EOCD signature not found"))?;

    let read_u16 = |off: usize| -> Result<u16> {
        let s = data
            .get(off..off + 2)
            .ok_or_else(|| anyhow::anyhow!("Truncated ZIP header"))?;
        Ok(u16::from_le_bytes([s[0], s[1]]))
    };
    let read_u32 = |off: usize| -> Result<u32> {
        let s = data
            .get(off..off + 4)
            .ok_or_else(|| anyhow::anyhow!("Truncated ZIP header"))?;
        Ok(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
    };

    let entry_count = read_u16(eocd_pos + 10)? as usize;
    anyhow::ensure!(entry_count <= MAX_ENTRIES, "Too many entries in ZIP archive");
    let cd_size = read_u32(eocd_pos + 12)? as usize;
    let cd_offset = read_u32(eocd_pos + 16)? as usize;
    anyhow::ensure!(
        cd_offset.saturating_add(cd_size) <= eocd_pos,
        "Invalid ZIP central directory bounds"
    );

    let mut cursor = cd_offset;
    for _ in 0..entry_count {
        anyhow::ensure!(
            data.get(cursor..cursor + 4) == Some(b"PK\x01\x02".as_slice()),
            "Invalid ZIP central directory signature"
        );
        let method = read_u16(cursor + 10)?;
        let comp_size = read_u32(cursor + 20)? as usize;
        let uncomp_size = read_u32(cursor + 24)? as u64;
        let name_len = read_u16(cursor + 28)? as usize;
        let extra_len = read_u16(cursor + 30)? as usize;
        let comment_len = read_u16(cursor + 32)? as usize;
        let local_off = read_u32(cursor + 42)? as usize;

        let name_start = cursor + 46;
        let name_end = name_start + name_len;
        let raw_name = std::str::from_utf8(
            data.get(name_start..name_end)
                .ok_or_else(|| anyhow::anyhow!("Truncated ZIP entry name"))?,
        )
        .context("Invalid UTF-8 in ZIP entry name")?;
        cursor = name_end + extra_len + comment_len;

        let normalized = raw_name.replace('\\', "/");
        if normalized.ends_with('/')
            || normalized.starts_with('/')
            || normalized.contains(':')
            || normalized.split('/').any(|p| p == "..")
        {
            continue;
        }
        let Some(base) = normalized.rsplit('/').next() else {
            continue;
        };
        if !base.eq_ignore_ascii_case(target_basename) {
            continue;
        }

        anyhow::ensure!(
            uncomp_size <= MAX_UNPACKED_FILE,
            "ZIP entry exceeds safety limit"
        );
        anyhow::ensure!(
            data.get(local_off..local_off + 4) == Some(b"PK\x03\x04".as_slice()),
            "Invalid ZIP local header signature"
        );
        let l_name_len = read_u16(local_off + 26)? as usize;
        let l_extra_len = read_u16(local_off + 28)? as usize;
        let payload_start = local_off + 30 + l_name_len + l_extra_len;
        let payload_end = payload_start.saturating_add(comp_size);
        let comp_slice = data
            .get(payload_start..payload_end)
            .ok_or_else(|| anyhow::anyhow!("Truncated ZIP entry payload"))?;

        if let Some(parent) = dest_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut out_file = std::fs::File::create(dest_path)?;
        match method {
            0 => {
                anyhow::ensure!(
                    comp_slice.len() as u64 == uncomp_size,
                    "ZIP stored size mismatch"
                );
                out_file.write_all(comp_slice)?;
            }
            8 => {
                let mut dec = DeflateDecoder::new(comp_slice).take(uncomp_size.saturating_add(1));
                let written = std::io::copy(&mut dec, &mut out_file)?;
                anyhow::ensure!(written == uncomp_size, "ZIP deflate size mismatch");
            }
            other => anyhow::bail!("Unsupported ZIP compression method: {other}"),
        }
        out_file.sync_all()?;
        return Ok(());
    }

    anyhow::bail!("{target_basename} не найден внутри архива")
}

// ============================================================================
// Offline Audio Render (fast bypass when FX are disabled)
// ============================================================================

/// Offline audio render through `DspProcessor` (when `apply_fx` is active) + 300 ms cosine fade-in/out.
/// Returns `(sample_rate, interleaved_stereo_pcm, per_video_frame_energy_envelope)`.
pub fn render_snippet_audio(
    stereo_pcm: &[f32],
    sample_rate: u32,
    apply_fx: bool,
    dsp_config: &DspConfig,
) -> Result<(u32, Vec<f32>, Vec<f32>)> {
    let sr = sample_rate.clamp(22_050, 192_000);
    let in_frames = stereo_pcm.len() / 2;
    if in_frames < 1024 {
        bail!("Выбранный фрагмент слишком короткий");
    }
    let usable_pcm = &stereo_pcm[..(in_frames * 2)];

    let speed = if apply_fx && dsp_config.speed.is_finite() {
        dsp_config.speed.clamp(0.5, 1.5)
    } else {
        1.0
    };
    let has_any_dsp = apply_fx
        && (dsp_config.is_fx_active()
            || dsp_config.eq_enabled
            || dsp_config.bass_boost_db.abs() > 0.05
            || dsp_config.treble_boost_db.abs() > 0.05);

    let out_frames = ((in_frames as f64) / speed as f64).round().max(1024.0) as usize;
    let fade_frames = ((FADE_MS / 1000.0) * sr as f32)
        .round()
        .clamp(64.0, (out_frames / 3).max(64) as f32);
    let samples_per_video_frame = (sr as f64) / (VIDEO_FPS as f64);
    let expected_vframes = ((out_frames as f64) / samples_per_video_frame).ceil() as usize + 1;

    // Fast path: no FX active and 1.0x speed — pure fade-in/out + lightweight RMS envelope (<2 ms).
    if !has_any_dsp && (speed - 1.0).abs() <= 0.005 {
        let mut out_pcm = Vec::with_capacity(out_frames * 2);
        let mut env_out = Vec::with_capacity(expected_vframes);
        let mut acc_sq = 0.0_f32;
        let mut acc_n = 0u32;
        let mut next_vframe = samples_per_video_frame;

        for i in 0..out_frames {
            let l_raw = usable_pcm[i * 2];
            let r_raw = usable_pcm[i * 2 + 1];
            let l0 = if l_raw.is_finite() { l_raw } else { 0.0 };
            let r0 = if r_raw.is_finite() { r_raw } else { 0.0 };
            let fi = (i as f32 / fade_frames).clamp(0.0, 1.0);
            let fo = ((out_frames - 1 - i) as f32 / fade_frames).clamp(0.0, 1.0);
            let env = (0.5 - 0.5 * (fi * std::f32::consts::PI).cos())
                .min(0.5 - 0.5 * (fo * std::f32::consts::PI).cos());
            let l = (l0 * env).clamp(-1.0, 1.0);
            let r = (r0 * env).clamp(-1.0, 1.0);
            out_pcm.push(l);
            out_pcm.push(r);

            let mono = 0.5 * (l + r);
            acc_sq += mono * mono;
            acc_n += 1;
            if (i + 1) as f64 >= next_vframe {
                let rms = (acc_sq / acc_n.max(1) as f32).sqrt().clamp(0.0, 1.0);
                env_out.push(rms);
                acc_sq = 0.0;
                acc_n = 0;
                next_vframe += samples_per_video_frame;
            }
        }
        if env_out.is_empty() || acc_n > 0 {
            let rms = (acc_sq / acc_n.max(1) as f32).sqrt().clamp(0.0, 1.0);
            env_out.push(rms);
        }
        return Ok((sr, out_pcm, env_out));
    }

    let use_wsola = apply_fx && dsp_config.preserve_pitch && (speed - 1.0).abs() > 0.01;
    let mut out_pcm = Vec::with_capacity(out_frames.saturating_mul(2));
    let mut dsp_cfg = dsp_config.clone();
    // Avoid loudness pumping on short exported clips; preserve user's tone/FX settings.
    dsp_cfg.normalize_loudness = false;
    let mut dsp = DspProcessor::new(sr, dsp_cfg);
    // FFT spectrum is not needed for offline snippet rendering; disabling avoids heavy per-block FFT.
    dsp.fft_enabled = false;

    let mut env_out = Vec::with_capacity(expected_vframes);
    let mut acc_sq = 0.0_f32;
    let mut acc_n = 0u32;
    let mut next_vframe_sample = samples_per_video_frame;

    let sample_at = |idx: isize| -> (f32, f32) {
        let clamped = idx.clamp(0, (in_frames - 1) as isize) as usize;
        let l = usable_pcm.get(clamped * 2).copied().unwrap_or(0.0);
        let r = usable_pcm.get(clamped * 2 + 1).copied().unwrap_or(0.0);
        (
            if l.is_finite() { l } else { 0.0 },
            if r.is_finite() { r } else { 0.0 },
        )
    };
    let sample_cubic = |pos: f64| -> (f32, f32) {
        let safe_pos = if pos.is_finite() { pos } else { 0.0 };
        let i = safe_pos.floor() as isize;
        let t = (safe_pos - i as f64) as f32;
        let p0 = sample_at(i - 1);
        let p1 = sample_at(i);
        let p2 = sample_at(i + 1);
        let p3 = sample_at(i + 2);
        (
            catmull_rom(p0.0, p1.0, p2.0, p3.0, t),
            catmull_rom(p0.1, p1.1, p2.1, p3.1, t),
        )
    };
    let sample_mono = |i: usize| -> Option<f32> {
        let l = usable_pcm.get(i.checked_mul(2)?)?;
        let r = usable_pcm.get(i.checked_mul(2)?.checked_add(1)?)?;
        Some(0.5 * (l + r))
    };

    let mut wsola = WsolaStretcher::new(sr);

    for i in 0..out_frames {
        let pos = (i as f64) * (speed as f64);
        let (raw_l, raw_r) = if use_wsola {
            wsola
                .process_frame(
                    pos,
                    1.0,
                    in_frames,
                    |p| Some(sample_cubic(p)),
                    sample_mono,
                )
                .unwrap_or_else(|| sample_cubic(pos))
        } else if (speed - 1.0).abs() > 0.005 {
            sample_cubic(pos)
        } else {
            let idx = i.min(in_frames - 1);
            sample_at(idx as isize)
        };

        let (mut l, mut r) = dsp.process_frame(raw_l, raw_r);

        let fi = (i as f32 / fade_frames).clamp(0.0, 1.0);
        let fo =
            ((out_frames.saturating_sub(1).saturating_sub(i)) as f32 / fade_frames).clamp(0.0, 1.0);
        let env = (0.5 - 0.5 * (fi * std::f32::consts::PI).cos())
            .min(0.5 - 0.5 * (fo * std::f32::consts::PI).cos());
        l = (l * env).clamp(-1.0, 1.0);
        r = (r * env).clamp(-1.0, 1.0);

        out_pcm.push(l);
        out_pcm.push(r);

        let mono = 0.5 * (l + r);
        acc_sq += mono * mono;
        acc_n += 1;
        if (i + 1) as f64 >= next_vframe_sample {
            let rms = (acc_sq / acc_n.max(1) as f32).sqrt().clamp(0.0, 1.0);
            env_out.push(rms);
            acc_sq = 0.0;
            acc_n = 0;
            next_vframe_sample += samples_per_video_frame;
        }
    }
    if env_out.is_empty() || acc_n > 0 {
        let rms = (acc_sq / acc_n.max(1) as f32).sqrt().clamp(0.0, 1.0);
        env_out.push(rms);
    }

    Ok((sr, out_pcm, env_out))
}

#[inline]
fn catmull_rom(p0: f32, p1: f32, p2: f32, p3: f32, t: f32) -> f32 {
    let t2 = t * t;
    let t3 = t2 * t;
    0.5 * ((2.0 * p1)
        + (-p0 + p2) * t
        + (2.0 * p0 - 5.0 * p1 + 4.0 * p2 - p3) * t2
        + (-p0 + 3.0 * p1 - 3.0 * p2 + p3) * t3)
}

fn write_wav_stereo_i16(path: &Path, sample_rate: u32, pcm: &[f32]) -> Result<()> {
    let data_bytes = (pcm.len() * 2) as u32;
    let riff_size = 36u32.saturating_add(data_bytes);
    let mut buf = Vec::with_capacity(44 + data_bytes as usize);
    buf.extend_from_slice(b"RIFF");
    buf.extend_from_slice(&riff_size.to_le_bytes());
    buf.extend_from_slice(b"WAVE");
    buf.extend_from_slice(b"fmt ");
    buf.extend_from_slice(&16u32.to_le_bytes());
    buf.extend_from_slice(&1u16.to_le_bytes());
    buf.extend_from_slice(&2u16.to_le_bytes());
    buf.extend_from_slice(&sample_rate.to_le_bytes());
    buf.extend_from_slice(&(sample_rate * 4).to_le_bytes());
    buf.extend_from_slice(&4u16.to_le_bytes());
    buf.extend_from_slice(&16u16.to_le_bytes());
    buf.extend_from_slice(b"data");
    buf.extend_from_slice(&data_bytes.to_le_bytes());
    for &s in pcm {
        let q = (s.clamp(-1.0, 1.0) * 32_767.0).round() as i16;
        buf.extend_from_slice(&q.to_le_bytes());
    }
    std::fs::write(path, buf).context("Failed to write temporary snippet WAV")?;
    Ok(())
}

// ============================================================================
// Auto-Detected Video Encoder (NVENC / QSV / AMF with libx264 fallback)
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum VideoEncoder {
    Nvenc,
    Qsv,
    Amf,
    Libx264,
}

impl VideoEncoder {
    fn ffmpeg_args(self) -> &'static [&'static str] {
        match self {
            Self::Nvenc => &[
                "-c:v",
                "h264_nvenc",
                "-preset",
                "p5",
                "-tune",
                "hq",
                "-profile:v",
                "high",
                "-rc",
                "vbr",
                "-cq",
                "16",
                "-b:v",
                "0",
                "-bf",
                "2",
                "-spatial-aq",
                "1",
                "-aq-strength",
                "8",
            ],
            Self::Qsv => &[
                "-c:v",
                "h264_qsv",
                "-preset",
                "fast",
                "-profile:v",
                "high",
                "-global_quality",
                "17",
            ],
            Self::Amf => &[
                "-c:v",
                "h264_amf",
                "-quality",
                "balanced",
                "-profile:v",
                "high",
                "-rc",
                "cqp",
                "-qp_i",
                "17",
                "-qp_p",
                "17",
            ],
            Self::Libx264 => &[
                "-c:v",
                "libx264",
                "-preset",
                "fast",
                "-profile:v",
                "high",
                "-crf",
                "17",
                "-bf",
                "2",
                "-threads",
                "0",
            ],
        }
    }

    fn probe_name(self) -> &'static str {
        match self {
            Self::Nvenc => "h264_nvenc",
            Self::Qsv => "h264_qsv",
            Self::Amf => "h264_amf",
            Self::Libx264 => "libx264",
        }
    }
}

static CACHED_ENCODER: Mutex<Option<(PathBuf, VideoEncoder)>> = Mutex::new(None);

fn detect_best_encoder(ffmpeg_path: &Path) -> VideoEncoder {
    if let Ok(guard) = CACHED_ENCODER.lock()
        && let Some((ref cached_path, enc)) = *guard
        && cached_path == ffmpeg_path
    {
        return enc;
    }

    // Query available encoders list first so we never even spawn probes for missing codecs.
    let available = {
        let mut cmd = Command::new(ffmpeg_path);
        cmd.args(["-hide_banner", "-encoders"])
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        #[cfg(windows)]
        cmd.creation_flags(CREATE_NO_WINDOW);
        cmd.output()
            .ok()
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
            .unwrap_or_default()
    };

    let mut chosen = VideoEncoder::Libx264;
    for candidate in [VideoEncoder::Nvenc, VideoEncoder::Qsv, VideoEncoder::Amf] {
        if !available.contains(candidate.probe_name()) {
            continue;
        }
        if probe_encoder_works(ffmpeg_path, candidate) {
            chosen = candidate;
            break;
        }
    }

    if let Ok(mut guard) = CACHED_ENCODER.lock() {
        *guard = Some((ffmpeg_path.to_path_buf(), chosen));
    }
    chosen
}

fn probe_encoder_works(ffmpeg_path: &Path, enc: VideoEncoder) -> bool {
    let mut cmd = Command::new(ffmpeg_path);
    cmd.args([
        "-hide_banner",
        "-loglevel",
        "error",
        "-f",
        "lavfi",
        "-i",
        "color=c=black:s=256x256:r=60:d=0.05",
        "-frames:v",
        "1",
    ])
    .args(enc.ffmpeg_args())
    .args(["-pix_fmt", "yuv420p", "-f", "null", "-"])
    .stdin(Stdio::null())
    .stdout(Stdio::null())
    .stderr(Stdio::null());
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    cmd.status().is_ok_and(|s| s.success())
}

// ============================================================================
// Public Export Entry Point
// ============================================================================

/// Generates an MP4 snippet at 60 fps (`1080×1920` or `1080×1080`) in Nimbus Karaoke style,
/// streaming RGB24 frames concurrently into FFmpeg.
pub fn export_video_snippet(
    req: &VideoExportRequest,
    cancel: Arc<AtomicBool>,
    on_progress: impl Fn(ExportProgress),
) -> Result<PathBuf> {
    if !req.ffmpeg_path.is_file() {
        bail!(
            "{}: {:?}",
            rc_net::loc("FFmpeg not found at", "FFmpeg не найден по пути"),
            req.ffmpeg_path
        );
    }
    if cancel.load(Ordering::Acquire) {
        bail!("{}", rc_net::loc("Export canceled", "Экспорт отменён"));
    }

    on_progress(ExportProgress::AudioProcessing);
    let (out_sr, audio_pcm, _rms_env) =
        render_snippet_audio(&req.stereo_pcm, req.sample_rate, req.apply_fx, &req.dsp_config)?;
    let duration_secs = (audio_pcm.len() / 2) as f64 / out_sr as f64;
    let total_frames = ((duration_secs * VIDEO_FPS as f64).round().max(1.0)) as u32;

    if cancel.load(Ordering::Acquire) {
        bail!("{}", rc_net::loc("Export canceled", "Экспорт отменён"));
    }

    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let wav_path = std::env::temp_dir().join(format!(
        "nimbus-snippet-{}-{stamp}.wav",
        std::process::id()
    ));
    write_wav_stereo_i16(&wav_path, out_sr, &audio_pcm)?;
    let _wav_guard = TempFileGuard(wav_path.clone());

    if let Some(parent) = req.output_path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent).context("Failed to create output directory")?;
    }

    // Adjust lyric timings if audio speed changed (Slowed / Nightcore).
    let speed = if req.apply_fx && req.dsp_config.speed.is_finite() {
        req.dsp_config.speed.clamp(0.5, 1.5) as f64
    } else {
        1.0
    };
    let scaled_lyrics: Vec<SnippetLyricLine> = req
        .lyrics
        .iter()
        .filter(|l| !l.text.trim().is_empty())
        .map(|l| SnippetLyricLine {
            start_ms: ((l.start_ms as f64) / speed).round() as i64,
            end_ms: ((l.end_ms as f64) / speed).round() as i64,
            text: l.text.trim().to_string(),
            words: l
                .words
                .iter()
                .filter(|w| !w.text.trim().is_empty())
                .map(|w| SnippetLyricWord {
                    start_ms: ((w.start_ms as f64) / speed).round() as i64,
                    end_ms: ((w.end_ms as f64) / speed).round() as i64,
                    text: w.text.trim().to_string(),
                })
                .collect(),
        })
        .collect();

    let (w, h) = req.format.dimensions();
    let scene = PreRenderedScene::build(req, w, h, &scaled_lyrics, duration_secs);

    let preferred_enc = detect_best_encoder(&req.ffmpeg_path);
    match run_ffmpeg_encode_pass(
        req,
        &wav_path,
        &scene,
        &scaled_lyrics,
        duration_secs,
        total_frames,
        preferred_enc,
        &cancel,
        &on_progress,
    ) {
        Ok(()) => Ok(req.output_path.clone()),
        Err(hw_err) if preferred_enc != VideoEncoder::Libx264 && !cancel.load(Ordering::Acquire) => {
            // Hardware encoder failed at runtime (e.g., driver limit / session cap) — retry cleanly on libx264.
            if let Ok(mut guard) = CACHED_ENCODER.lock() {
                *guard = Some((req.ffmpeg_path.clone(), VideoEncoder::Libx264));
            }
            let _ = std::fs::remove_file(&req.output_path);
            run_ffmpeg_encode_pass(
                req,
                &wav_path,
                &scene,
                &scaled_lyrics,
                duration_secs,
                total_frames,
                VideoEncoder::Libx264,
                &cancel,
                &on_progress,
            )
            .with_context(|| format!("Fallback libx264 failed after hardware error: {hw_err}"))?;
            Ok(req.output_path.clone())
        }
        Err(e) => Err(e),
    }
}

#[allow(clippy::too_many_arguments)]
fn run_ffmpeg_encode_pass(
    req: &VideoExportRequest,
    wav_path: &Path,
    scene: &PreRenderedScene,
    lyrics: &[SnippetLyricLine],
    duration_secs: f64,
    total_frames: u32,
    encoder: VideoEncoder,
    cancel: &Arc<AtomicBool>,
    on_progress: &impl Fn(ExportProgress),
) -> Result<()> {
    let size_arg = format!("{}x{}", scene.w, scene.h);
    let fps_arg = VIDEO_FPS.to_string();
    let dur_arg = format!("{duration_secs:.6}");

    let mut cmd = Command::new(&req.ffmpeg_path);
    cmd.args([
        "-y",
        "-hide_banner",
        "-loglevel",
        "error",
        "-f",
        "rawvideo",
        "-pix_fmt",
        "rgb24",
        "-s",
        &size_arg,
        "-r",
        &fps_arg,
        "-i",
        "pipe:0",
        "-i",
    ])
    .arg(wav_path)
    .args(["-map", "0:v:0", "-map", "1:a:0"])
    .args(encoder.ffmpeg_args())
    .args([
        "-fps_mode",
        "cfr",
        "-pix_fmt",
        "yuv420p",
        "-color_range",
        "tv",
        "-colorspace",
        "bt709",
        "-color_primaries",
        "bt709",
        "-color_trc",
        "bt709",
        "-af",
        "aresample=async=1:first_pts=0",
        "-c:a",
        "aac",
        "-b:a",
        "192k",
        "-t",
        &dur_arg,
        "-movflags",
        "+faststart",
    ])
    .arg(&req.output_path)
    .stdin(Stdio::piped())
    .stdout(Stdio::null())
    .stderr(Stdio::piped());

    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);

    let mut child = cmd
        .spawn()
        .with_context(|| format!("Не удалось запустить FFmpeg: {:?}", req.ffmpeg_path))?;
    let stdin = child
        .stdin
        .take()
        .ok_or_else(|| anyhow::anyhow!("Не удалось открыть stdin FFmpeg"))?;

    // Drain stderr on a dedicated thread so a full pipe buffer can never deadlock FFmpeg.
    let stderr_handle = child.stderr.take().map(|err_pipe| {
        std::thread::Builder::new()
            .name("nimbus-ffmpeg-stderr".into())
            .spawn(move || {
                use std::io::Read as _;
                let mut buf = Vec::new();
                let _ = err_pipe.take(64 * 1024).read_to_end(&mut buf);
                String::from_utf8_lossy(&buf).trim().to_string()
            })
            .ok()
    });

    // Double/quad-buffered concurrent writer thread so Rust frame synthesis overlaps FFmpeg encoding.
    let frame_bytes = (scene.w as usize) * (scene.h as usize) * 3;
    let (to_writer_tx, to_writer_rx) = mpsc::sync_channel::<Vec<u8>>(FRAME_POOL_SIZE);
    let (recycle_tx, recycle_rx) = mpsc::sync_channel::<Vec<u8>>(FRAME_POOL_SIZE);
    for _ in 0..FRAME_POOL_SIZE {
        let _ = recycle_tx.send(vec![0u8; frame_bytes]);
    }

    let writer_handle = std::thread::Builder::new()
        .name("nimbus-ffmpeg-writer".into())
        .spawn(move || -> std::result::Result<(), std::io::Error> {
            let mut pipe = stdin;
            while let Ok(buf) = to_writer_rx.recv() {
                pipe.write_all(&buf)?;
                let _ = recycle_tx.send(buf);
            }
            let _ = pipe.flush();
            Ok(())
        })
        .context("Failed to spawn FFmpeg pipe writer thread")?;

    let mut anim = KaraokeAnimState::new(scene, lyrics);
    let mut cancelled = false;
    let mut pipe_broken = false;
    let progress_step = (total_frames / 100).clamp(2, 8);

    for f in 0..total_frames {
        if cancel.load(Ordering::Acquire) {
            cancelled = true;
            break;
        }
        let Ok(mut frame_buf) = recycle_rx.recv() else {
            pipe_broken = true;
            break;
        };

        let t_secs = (f as f64) / (VIDEO_FPS as f64);
        let t_ms = t_secs * 1000.0;
        let progress = (t_secs / duration_secs.max(0.001)).clamp(0.0, 1.0) as f32;

        anim.step(scene, lyrics, t_ms, f == 0);
        render_frame(scene, &anim, lyrics, &mut frame_buf, t_secs, t_ms, progress);

        if to_writer_tx.send(frame_buf).is_err() {
            pipe_broken = true;
            break;
        }

        if f % progress_step == 0 || f + 1 == total_frames {
            on_progress(ExportProgress::RenderingFrame {
                done: f + 1,
                total: total_frames,
            });
        }
    }

    // Close channel so the writer thread flushes and drops FFmpeg stdin cleanly.
    drop(to_writer_tx);
    let writer_res = writer_handle
        .join()
        .unwrap_or_else(|_| Err(std::io::Error::other("writer thread panicked")));

    if cancelled {
        let _ = child.kill();
        let _ = child.wait();
        if let Some(Some(h)) = stderr_handle {
            let _ = h.join();
        }
        let _ = std::fs::remove_file(&req.output_path);
        bail!("{}", rc_net::loc("Export canceled", "Экспорт отменён"));
    }

    on_progress(ExportProgress::Finalizing);
    let status = child.wait().context("FFmpeg wait failed")?;
    let stderr = stderr_handle
        .flatten()
        .and_then(|h| h.join().ok())
        .unwrap_or_default();

    if let Err(e) = writer_res {
        let _ = std::fs::remove_file(&req.output_path);
        let detail = if e.kind() == std::io::ErrorKind::BrokenPipe {
            rc_net::loc(
                "FFmpeg closed input pipe (BrokenPipe)",
                "FFmpeg закрыл входной поток (BrokenPipe)",
            )
        } else {
            rc_net::loc(
                "Failed to write frame to FFmpeg",
                "Ошибка записи кадра в FFmpeg",
            )
        };
        if !stderr.is_empty() {
            bail!("{detail}: {e}: {stderr}");
        }
        bail!("{detail}: {e}");
    }
    if pipe_broken && !status.success() {
        let _ = std::fs::remove_file(&req.output_path);
        let msg = rc_net::loc("FFmpeg aborted the stream", "FFmpeg прервал поток");
        if !stderr.is_empty() {
            bail!("{msg} ({status}): {stderr}");
        }
        bail!("{msg} ({status})");
    }
    if !status.success() {
        let _ = std::fs::remove_file(&req.output_path);
        let msg = rc_net::loc("FFmpeg exited with error", "FFmpeg завершился с ошибкой");
        if stderr.is_empty() {
            bail!("{msg} ({status})");
        }
        bail!("{msg} ({status}): {stderr}");
    }

    Ok(())
}

// ============================================================================
// Pre-Rendered Static Scene + Compact Per-Word Alpha Sprites
// ============================================================================

#[derive(Clone)]
struct SpriteRgba {
    w: u32,
    h: u32,
    rgba: Vec<u8>,
}

/// Compact 1-channel antialiased alpha glyph bitmap (4× smaller than RGBA for fast L1 blitting).
#[derive(Clone)]
struct AlphaSprite {
    w: u32,
    h: u32,
    alpha: Vec<u8>,
}

#[derive(Clone)]
struct PreRenderedWord {
    /// X offset relative to the left edge of the lyrics column (`margin_x`).
    x: f32,
    /// Y offset relative to the top of this lyric line block.
    y: f32,
    is_adlib: bool,
    /// Index into `SnippetLyricLine::words` when word-synced timestamps are available.
    word_idx: Option<usize>,
    sprite: AlphaSprite,
}

#[derive(Clone)]
struct PreRenderedLyricLine {
    words: Vec<PreRenderedWord>,
    /// Total height of this wrapped line block in logical pixels.
    height: f32,
    /// Cumulative Y position of the top of this line in virtual scroll coordinates.
    top_y: f32,
    /// Vertical center of this line in virtual scroll coordinates.
    center_y: f32,
}

#[derive(Clone)]
struct DigitAtlas {
    /// Sprites for `'0'..'9'` (indices 0..10) and `':'` (index 10).
    glyphs: [Option<AlphaSprite>; 11],
    digit_advance: i32,
    colon_advance: i32,
}

impl DigitAtlas {
    fn empty() -> Self {
        Self {
            glyphs: std::array::from_fn(|_| None),
            digit_advance: 12,
            colon_advance: 6,
        }
    }

    fn measure_mmss(&self, text: &str) -> i32 {
        let mut total = 0;
        for ch in text.chars() {
            total += if ch == ':' {
                self.colon_advance
            } else {
                self.digit_advance
            };
        }
        total
    }

    #[allow(clippy::too_many_arguments)]
    fn blit_mmss(
        &self,
        dst: &mut [u8],
        dw: u32,
        dh: u32,
        text: &str,
        start_x: i32,
        y: i32,
        rgb: [u8; 3],
        opacity_256: u32,
    ) {
        let mut x = start_x;
        for ch in text.chars() {
            let (idx, adv) = match ch {
                '0'..='9' => ((ch as u8 - b'0') as usize, self.digit_advance),
                ':' => (10, self.colon_advance),
                _ => continue,
            };
            if let Some(ref sp) = self.glyphs[idx] {
                let gx = x + (adv - sp.w as i32) / 2;
                blit_alpha_rgb24(dst, dw, dh, sp, gx, y, rgb, opacity_256, None);
            }
            x += adv;
        }
    }
}

struct PreRenderedScene {
    w: u32,
    h: u32,
    accent_rgb: [u8; 3],
    /// Fully pre-composited static RGB24 canvas: blurred dark cover backdrop + vignette +
    /// top header (or fallback centered cover when no lyrics) + bottom Nimbus signature.
    base_frame: Vec<u8>,
    margin_x: i32,
    lyrics_top: i32,
    lyrics_bottom: i32,
    /// Upper-third anchor used at the beginning of a clip when no past lines exist yet.
    focus_anchor_top_y: f32,
    /// Classic centered anchor used once past lines fill the upper region.
    focus_anchor_y: f32,
    /// Per-scanline vertical fade mask (`0..=256` fixed-point) for the lyrics viewport.
    y_fade_lut: Vec<u16>,
    lyric_lines: Vec<PreRenderedLyricLine>,
    /// Bottom progress bar geometry.
    bar_x: u32,
    bar_y: u32,
    bar_w: u32,
    bar_h: u32,
    time_y: i32,
    total_time_str: String,
    digits: DigitAtlas,
    /// Animated Ambient Canvas cover (rounded mask + raw source RGBA for silky subpixel UV motion).
    cover_x: i32,
    cover_y: i32,
    cover_sz: u32,
    cover_mask: Vec<u8>,
    cover_src_rgba: Option<(u32, u32, Arc<Vec<u8>>)>,
    /// Per-frame smoothed audio energy (`0.0..=1.0`, 60 fps) driving subtle Ambient Canvas breathing.
    frame_energy: Vec<f32>,
}

impl PreRenderedScene {
    fn build(
        req: &VideoExportRequest,
        w: u32,
        h: u32,
        lyrics: &[SnippetLyricLine],
        duration_secs: f64,
    ) -> Self {
        let is_square = req.format == SnippetFormat::Square1x1;
        let s = w as f32 / 1080.0;
        let hs = h as f32 / if is_square { 1080.0 } else { 1920.0 };
        let has_lyrics = !lyrics.is_empty();

        // 1. Deep dark blurred cover backdrop + soft vignette + anti-banding dither.
        let mut base_frame = build_atmospheric_backdrop(
            req.cover_rgba.as_ref(),
            req.accent_rgb,
            w,
            h,
        );

        let margin_x = (80.0 * s).round() as i32;
        let content_w = (w as i32 - margin_x * 2).max(240) as u32;

        // Bottom progress bar & timings layout (lifted for Reels/TikTok/Shorts bottom safe-area).
        let bar_h = (6.0 * s).round().clamp(4.0, 10.0) as u32;
        let bar_x = margin_x as u32;
        let bar_w = content_w;
        let bar_y = if is_square {
            (h as f32 * 0.832).round() as u32
        } else {
            (h as f32 * 0.785).round() as u32
        };
        let time_y = (bar_y + bar_h) as i32 + (14.0 * s).round() as i32;
        let brand_y = if is_square {
            h as i32 - (62.0 * hs).round() as i32
        } else {
            (h as f32 * 0.835).round() as i32
        };

        // Top header geometry (compact left-aligned when lyrics exist; larger hero card if instrumental).
        let header_y = if is_square {
            (62.0 * hs).round() as i32
        } else {
            (132.0 * hs).round() as i32
        };
        let cover_sz = if has_lyrics {
            if is_square {
                (98.0 * s).round() as u32
            } else {
                (122.0 * s).round() as u32
            }
        } else if is_square {
            (460.0 * s).round() as u32
        } else {
            (580.0 * s).round() as u32
        };
        let cover_r = if has_lyrics {
            (18.0 * s).max(8.0)
        } else {
            (36.0 * s).max(16.0)
        };
        let cover_sprite = build_rounded_cover(req.cover_rgba.as_ref(), cover_sz, cover_r, req.accent_rgb);

        let header_text_x = margin_x + cover_sz as i32 + (26.0 * s).round() as i32;
        let header_text_max_w = if has_lyrics {
            (w as i32 - margin_x - header_text_x).max(120) as u32
        } else {
            content_w
        };

        // Lyrics viewport (~58–60% of frame height).
        let lyrics_top = if is_square {
            header_y + cover_sz as i32 + (30.0 * hs).round() as i32
        } else {
            header_y + cover_sz as i32 + (58.0 * hs).round() as i32
        };
        let lyrics_bottom = (bar_y as i32) - (52.0 * hs).round() as i32;
        let lyrics_h = (lyrics_bottom - lyrics_top).max(120) as f32;
        let focus_anchor_top_y = lyrics_top as f32 + lyrics_h * 0.14;
        let focus_anchor_y = lyrics_top as f32 + lyrics_h * 0.39;

        // Precompute vertical fade mask LUT (0..=256) for silky top & bottom lyric edges.
        let mut y_fade_lut = vec![0u16; h as usize];
        let top_fade_h = (lyrics_h * 0.11).max(24.0);
        let bot_fade_h = (lyrics_h * 0.19).max(38.0);
        for (y_idx, slot) in y_fade_lut.iter_mut().enumerate() {
            let y = y_idx as i32;
            if y < lyrics_top || y >= lyrics_bottom {
                *slot = 0;
                continue;
            }
            let ft = smoothstep(((y - lyrics_top) as f32 / top_fade_h).clamp(0.0, 1.0));
            let fb = smoothstep(((lyrics_bottom - 1 - y) as f32 / bot_fade_h).clamp(0.0, 1.0));
            *slot = ((ft * fb * 256.0).round() as u16).min(256);
        }

        // Pre-render all text assets ONCE via Windows GDI 2× supersampling.
        #[cfg(target_os = "windows")]
        let text_assets = gdi_text::render_scene_assets(
            req,
            s,
            is_square,
            has_lyrics,
            header_text_max_w,
            content_w,
            lyrics,
        );

        #[cfg(not(target_os = "windows"))]
        let text_assets = SceneTextAssets {
            title: None,
            artist: None,
            brand: None,
            digits: DigitAtlas::empty(),
            lyric_lines: Vec::new(),
        };

        // Bake static header (or centered fallback hero) directly into `base_frame`.
        let (cover_x, cover_y) = if has_lyrics {
            let cov_x = margin_x;
            let cov_y = header_y;
            draw_soft_rect_shadow(
                &mut base_frame,
                w,
                h,
                cov_x as f32,
                cov_y as f32 + 10.0 * s,
                cover_sz as f32,
                cover_sz as f32,
                cover_r,
                26.0 * s,
                0.42,
            );
            blit_rgba_on_rgb24(&mut base_frame, w, h, &cover_sprite, cov_x, cov_y, 256);

            // Vertically center title + artist block beside the compact cover thumbnail.
            let title_h = text_assets.title.as_ref().map_or(0, |sp| sp.h as i32);
            let artist_h = text_assets.artist.as_ref().map_or(0, |sp| sp.h as i32);
            let gap = (6.0 * s).round() as i32;
            let total_h = title_h + if artist_h > 0 { gap + artist_h } else { 0 };
            let block_top = cov_y + (cover_sz as i32 - total_h) / 2;

            if let Some(ref ts) = text_assets.title {
                blit_alpha_rgb24(
                    &mut base_frame,
                    w,
                    h,
                    ts,
                    header_text_x,
                    block_top,
                    [255, 255, 255],
                    246,
                    None,
                );
            }
            if let Some(ref ars) = text_assets.artist {
                blit_alpha_rgb24(
                    &mut base_frame,
                    w,
                    h,
                    ars,
                    header_text_x,
                    block_top + title_h + gap,
                    [235, 238, 245],
                    158,
                    None,
                );
            }
            (cov_x, cov_y)
        } else {
            // Clean atmospheric fallback when the track has no synced lyrics.
            let cov_x = (w as i32 - cover_sz as i32) / 2;
            let cov_y = if is_square {
                (145.0 * hs).round() as i32
            } else {
                (380.0 * hs).round() as i32
            };
            draw_soft_rect_shadow(
                &mut base_frame,
                w,
                h,
                cov_x as f32,
                cov_y as f32 + 24.0 * s,
                cover_sz as f32,
                cover_sz as f32,
                cover_r,
                56.0 * s,
                0.50,
            );
            blit_rgba_on_rgb24(&mut base_frame, w, h, &cover_sprite, cov_x, cov_y, 256);

            let title_y = cov_y + cover_sz as i32 + (46.0 * s).round() as i32;
            if let Some(ref ts) = text_assets.title {
                let tx = (w as i32 - ts.w as i32) / 2;
                blit_alpha_rgb24(
                    &mut base_frame,
                    w,
                    h,
                    ts,
                    tx,
                    title_y,
                    [255, 255, 255],
                    248,
                    None,
                );
            }
            if let Some(ref ars) = text_assets.artist {
                let ax = (w as i32 - ars.w as i32) / 2;
                let ay = title_y + text_assets.title.as_ref().map_or(42, |t| t.h as i32) + (10.0 * s).round() as i32;
                blit_alpha_rgb24(
                    &mut base_frame,
                    w,
                    h,
                    ars,
                    ax,
                    ay,
                    [235, 238, 245],
                    166,
                    None,
                );
            }
            (cov_x, cov_y)
        };

        let cover_mask: Vec<u8> = cover_sprite.rgba.as_chunks::<4>().0.iter().map(|c| c[3]).collect();
        let cover_src_rgba = req.cover_rgba.as_ref().and_then(|(cw, ch, buf)| {
            (*cw > 0 && *ch > 0 && buf.len() >= (*cw as usize) * (*ch as usize) * 4)
                .then(|| (*cw, *ch, Arc::clone(buf)))
        });
        let total_frames_est = ((duration_secs * VIDEO_FPS as f64).ceil() as usize).max(1) + 4;
        let frame_energy = compute_snippet_frame_energy(&req.stereo_pcm, req.sample_rate, total_frames_est);

        // Bake tiny unobtrusive Nimbus signature at the bottom.
        if let Some(ref bs) = text_assets.brand {
            let bx = (w as i32 - bs.w as i32) / 2;
            blit_alpha_rgb24(
                &mut base_frame,
                w,
                h,
                bs,
                bx,
                brand_y,
                [255, 255, 255],
                90,
                None,
            );
        }

        Self {
            w,
            h,
            accent_rgb: req.accent_rgb,
            base_frame,
            margin_x,
            lyrics_top,
            lyrics_bottom,
            focus_anchor_top_y,
            focus_anchor_y,
            y_fade_lut,
            lyric_lines: text_assets.lyric_lines,
            bar_x,
            bar_y,
            bar_w,
            bar_h,
            time_y,
            total_time_str: format_mmss(duration_secs),
            digits: text_assets.digits,
            cover_x,
            cover_y,
            cover_sz,
            cover_mask,
            cover_src_rgba,
            frame_energy,
        }
    }
}

/// Computes a smooth deterministic 60 fps low-end/RMS energy envelope from stereo PCM
/// so the exported video snippet's Ambient Canvas breathes organically with the beat.
fn compute_snippet_frame_energy(pcm: &[f32], sample_rate: u32, num_frames: usize) -> Vec<f32> {
    if pcm.len() < 2 || sample_rate == 0 || num_frames == 0 {
        return vec![0.0; num_frames];
    }
    let total_samples = pcm.len() / 2;
    let spf = (sample_rate as f64 / VIDEO_FPS as f64).max(1.0);
    let mut raw = vec![0.0_f32; num_frames];
    let mut lp = 0.0_f32;
    let lp_alpha = 0.032_f32; // gentle ~160 Hz low-pass weighting for kick/sub-bass punch
    let mut max_e = 0.001_f32;
    for (f, raw_slot) in raw.iter_mut().enumerate().take(num_frames) {
        let s0 = ((f as f64) * spf).floor() as usize;
        let s1 = (((f + 1) as f64) * spf).ceil().min(total_samples as f64) as usize;
        if s0 >= s1 || s0 >= total_samples {
            continue;
        }
        let mut sum_sq = 0.0_f32;
        let mut n = 0usize;
        for i in s0..s1 {
            let m = 0.5 * (pcm[i * 2] + pcm[i * 2 + 1]);
            lp += (m - lp) * lp_alpha;
            let e = lp * 0.78 + m * 0.22;
            sum_sq += e * e;
            n += 1;
        }
        let rms = (sum_sq / (n.max(1) as f32)).sqrt();
        *raw_slot = rms;
        if rms > max_e {
            max_e = rms;
        }
    }
    // Normalize & smooth with gentle attack/release matching `shell.rs` cover_bass feel.
    let inv = 1.0 / (max_e * 0.88).max(0.001);
    let mut env = 0.0_f32;
    let mut out = Vec::with_capacity(num_frames);
    for r in raw {
        let norm = (r * inv).clamp(0.0, 1.0).powf(1.25);
        let k = if norm > env { 0.30 } else { 0.085 };
        env += (norm - env) * k;
        out.push(env.clamp(0.0, 1.0));
    }
    out
}

struct SceneTextAssets {
    title: Option<AlphaSprite>,
    artist: Option<AlphaSprite>,
    brand: Option<AlphaSprite>,
    digits: DigitAtlas,
    lyric_lines: Vec<PreRenderedLyricLine>,
}

// ============================================================================
// Deterministic Karaoke Spring & Focus State (60 fps exact `dt = 1 / 60`)
// ============================================================================

struct KaraokeAnimState {
    scroll_y: f32,
    scroll_vel: f32,
    /// `0.0` = upper-third anchor (no past lines yet), `1.0` = centered anchor (past lines visible).
    anchor_blend: f32,
    line_focus: Vec<f32>,
    active_idx: Option<usize>,
}

impl KaraokeAnimState {
    fn new(scene: &PreRenderedScene, lyrics: &[SnippetLyricLine]) -> Self {
        let n = scene.lyric_lines.len().min(lyrics.len());
        Self {
            scroll_y: scene.lyric_lines.first().map_or(0.0, |l| l.center_y),
            scroll_vel: 0.0,
            anchor_blend: 0.0,
            line_focus: vec![0.0; n],
            active_idx: None,
        }
    }

    fn target_anchor_blend(active_idx: Option<usize>) -> f32 {
        match active_idx {
            None | Some(0) => 0.0,
            Some(1) => 0.55,
            Some(_) => 1.0,
        }
    }

    fn step(
        &mut self,
        scene: &PreRenderedScene,
        lyrics: &[SnippetLyricLine],
        t_ms: f64,
        is_first_frame: bool,
    ) {
        let n = scene.lyric_lines.len().min(lyrics.len());
        if n == 0 {
            return;
        }

        // 170 ms anticipation lead-in matching Nimbus live Karaoke so the ~380 ms spring
        // lands squarely on the beat when the vocal hits. Real ELRC word fills stay at exact `t_ms`.
        let eff_ms = t_ms + 170.0;
        let active_idx = lyrics[..n]
            .iter()
            .rposition(|l| eff_ms >= l.start_ms as f64);

        let focus_idx = active_idx.unwrap_or(0);
        self.active_idx = active_idx;
        let target_y = scene.lyric_lines[focus_idx].center_y;
        let target_anchor = Self::target_anchor_blend(active_idx);

        if is_first_frame {
            self.scroll_y = target_y;
            self.scroll_vel = 0.0;
            self.anchor_blend = target_anchor;
            for (i, f) in self.line_focus.iter_mut().enumerate() {
                *f = if active_idx == Some(i) { 1.0 } else { 0.0 };
            }
            return;
        }

        const DT: f32 = 1.0 / (VIDEO_FPS as f32);
        // Critically-damped spring (ω ≈ 10.8 rad/s, ζ = 1.0) => ~380 ms silky glide, zero overshoot.
        const STIFFNESS: f32 = 116.64;
        const DAMPING: f32 = 21.6;
        let diff = target_y - self.scroll_y;
        if diff.abs() > 0.02 || self.scroll_vel.abs() > 0.05 {
            let accel = diff * STIFFNESS - self.scroll_vel * DAMPING;
            self.scroll_vel += accel * DT;
            self.scroll_y += self.scroll_vel * DT;
        } else {
            self.scroll_y = target_y;
            self.scroll_vel = 0.0;
        }

        // Smoothly lower anchor from upper-third to centered as previous lines appear above.
        let anchor_k = 1.0 - (-5.5 * DT).exp();
        let adiff = target_anchor - self.anchor_blend;
        if adiff.abs() > 0.001 {
            self.anchor_blend += adiff * anchor_k;
        } else {
            self.anchor_blend = target_anchor;
        }

        // Smooth continuous opacity & scale transition (~300 ms).
        let focus_k = 1.0 - (-9.5 * DT).exp();
        for (i, f) in self.line_focus.iter_mut().enumerate() {
            let target = if active_idx == Some(i) { 1.0 } else { 0.0 };
            let d = target - *f;
            if d.abs() > 0.001 {
                *f += d * focus_k;
            } else {
                *f = target;
            }
        }
    }
}

// ============================================================================
// Hot Per-Frame Compositor (memcpy base + dynamic lyrics + smooth bar + m:ss)
// ============================================================================

fn render_frame(
    scene: &PreRenderedScene,
    anim: &KaraokeAnimState,
    lyrics: &[SnippetLyricLine],
    out: &mut [u8],
    t_secs: f64,
    t_ms: f64,
    progress: f32,
) {
    // 1. Copy pre-baked static background, header & watermark in one fast memcpy.
    out.copy_from_slice(&scene.base_frame);

    // 1b. Live Ambient Canvas motion on the cover artwork (matching Nimbus Now Playing & Karaoke):
    // subpixel bilinear zoom + organic sinusoidal drift + audio-reactive bass/RMS pulse.
    if let Some((cw, ch, ref src_buf)) = scene.cover_src_rgba {
        let f_idx = ((t_secs * VIDEO_FPS as f64).round() as usize)
            .min(scene.frame_energy.len().saturating_sub(1));
        let energy = scene.frame_energy.get(f_idx).copied().unwrap_or(0.0);
        let ken_phase = (t_secs as f32) * 0.52;
        let scale = (1.086 + (ken_phase * 0.74).sin() * 0.015 + energy * 0.044).clamp(1.06, 1.16);
        let drift_u = (ken_phase * 0.48).sin() * (0.013 + energy * 0.005)
            + (ken_phase * 0.24 + 1.1).cos() * 0.005;
        let drift_v = (ken_phase * 0.40 + 0.7).cos() * (0.011 + energy * 0.004)
            + (ken_phase * 0.20 + 2.4).sin() * 0.004;
        let max_shift = (0.5 - 0.5 / scale - 0.004).max(0.0);
        let off_u = drift_u.clamp(-max_shift, max_shift);
        let off_v = drift_v.clamp(-max_shift, max_shift);

        let sz = scene.cover_sz as usize;
        let cw_f = cw as f32;
        let ch_f = ch as f32;
        let base_crop = cw_f.min(ch_f);
        let vis_side = base_crop / scale;
        let cx_src = cw_f * 0.5 + off_u * cw_f - vis_side * 0.5;
        let cy_src = ch_f * 0.5 + off_v * ch_f - vis_side * 0.5;
        let inv_sz = vis_side / (sz as f32).max(1.0);
        let w_i = scene.w as i32;
        let h_i = scene.h as i32;
        let max_u = (cw_f - 1.001).max(0.0);
        let max_v = (ch_f - 1.001).max(0.0);

        for row in 0..sz {
            let dy = scene.cover_y + row as i32;
            if dy < 0 || dy >= h_i {
                continue;
            }
            let sy = (cy_src + (row as f32 + 0.5) * inv_sz - 0.5).clamp(0.0, max_v);
            let y0 = sy.floor() as u32;
            let y1 = (y0 + 1).min(ch - 1);
            let fy = sy - y0 as f32;
            let ify = 1.0 - fy;
            let mask_row = row * sz;
            let dst_row = (dy as usize) * (scene.w as usize) * 3;
            for col in 0..sz {
                let a = scene.cover_mask[mask_row + col];
                if a == 0 {
                    continue;
                }
                let dx = scene.cover_x + col as i32;
                if dx < 0 || dx >= w_i {
                    continue;
                }
                let sx = (cx_src + (col as f32 + 0.5) * inv_sz - 0.5).clamp(0.0, max_u);
                let x0 = sx.floor() as u32;
                let x1 = (x0 + 1).min(cw - 1);
                let fx = sx - x0 as f32;
                let ifx = 1.0 - fx;
                let i00 = ((y0 * cw + x0) * 4) as usize;
                let i10 = ((y0 * cw + x1) * 4) as usize;
                let i01 = ((y1 * cw + x0) * 4) as usize;
                let i11 = ((y1 * cw + x1) * 4) as usize;
                let w00 = ifx * ify;
                let w10 = fx * ify;
                let w01 = ifx * fy;
                let w11 = fx * fy;
                let r = src_buf[i00] as f32 * w00
                    + src_buf[i10] as f32 * w10
                    + src_buf[i01] as f32 * w01
                    + src_buf[i11] as f32 * w11;
                let g = src_buf[i00 + 1] as f32 * w00
                    + src_buf[i10 + 1] as f32 * w10
                    + src_buf[i01 + 1] as f32 * w01
                    + src_buf[i11 + 1] as f32 * w11;
                let b = src_buf[i00 + 2] as f32 * w00
                    + src_buf[i10 + 2] as f32 * w10
                    + src_buf[i01 + 2] as f32 * w01
                    + src_buf[i11 + 2] as f32 * w11;
                let di = dst_row + (dx as usize) * 3;
                if a == 255 {
                    out[di] = r.round().clamp(0.0, 255.0) as u8;
                    out[di + 1] = g.round().clamp(0.0, 255.0) as u8;
                    out[di + 2] = b.round().clamp(0.0, 255.0) as u8;
                } else {
                    let af = a as f32 / 255.0;
                    let iaf = 1.0 - af;
                    out[di] = (r * af + out[di] as f32 * iaf).round().clamp(0.0, 255.0) as u8;
                    out[di + 1] = (g * af + out[di + 1] as f32 * iaf).round().clamp(0.0, 255.0) as u8;
                    out[di + 2] = (b * af + out[di + 2] as f32 * iaf).round().clamp(0.0, 255.0) as u8;
                }
            }
        }
    }

    // 2. Scrolling multi-line Karaoke block with vertical fade mask, adlibs & word highlighting.
    let n = scene.lyric_lines.len().min(lyrics.len());
    if n > 0 {
        let active_ref = anim.active_idx.unwrap_or(0) as f32;
        let cur_anchor_y = scene.focus_anchor_top_y
            + (scene.focus_anchor_y - scene.focus_anchor_top_y) * anim.anchor_blend.clamp(0.0, 1.0);
        for i in 0..n {
            let line_geo = &scene.lyric_lines[i];
            let line_top = cur_anchor_y + (line_geo.top_y - anim.scroll_y);
            let line_bot = line_top + line_geo.height;
            if line_bot < (scene.lyrics_top as f32 - 8.0)
                || line_top > (scene.lyrics_bottom as f32 + 8.0)
            {
                continue;
            }

            let focus = anim.line_focus[i].clamp(0.0, 1.0);
            let dist = (i as f32 - active_ref).abs();
            // Past & future lines sit softly at ~0.30–0.36 opacity; active line shines crisp #FFFFFF.
            let inactive_alpha = (0.36 - (dist - 1.0).max(0.0) * 0.025).clamp(0.28, 0.36);
            let line_alpha = inactive_alpha + (1.0 - inactive_alpha) * focus;

            // Gentle expressive scale pop on active line, anchored cleanly at the left edge.
            let scale = 0.935 + 0.065 * focus;
            let line_center_screen = line_top + line_geo.height * 0.5;
            let lyric_data = &lyrics[i];
            let has_word_sync = !lyric_data.words.is_empty();

            for w_item in &line_geo.words {
                let mut word_alpha = line_alpha;
                let rgb = if w_item.is_adlib {
                    word_alpha *= 0.72;
                    [218, 224, 238]
                } else {
                    [255, 255, 255]
                };

                // Smooth word-by-word highlight when real ELRC / Whisper word timings exist.
                if has_word_sync
                    && focus > 0.02
                    && let Some(wi) = w_item.word_idx
                    && let Some(word_ts) = lyric_data.words.get(wi)
                {
                    let dur = (word_ts.end_ms - word_ts.start_ms).max(90) as f64;
                    let raw = ((t_ms - word_ts.start_ms as f64) / dur).clamp(0.0, 1.0) as f32;
                    let fill = smoothstep(raw);
                    let active_word_mult = 0.42 + 0.58 * fill;
                    word_alpha *= 1.0 + (active_word_mult - 1.0) * focus;
                }

                let op_256 = (word_alpha.clamp(0.0, 1.0) * 256.0).round() as u32;
                if op_256 == 0 {
                    continue;
                }

                if (scale - 1.0).abs() < 0.004 {
                    let dx = scene.margin_x + w_item.x.round() as i32;
                    let dy = (line_top + w_item.y).round() as i32;
                    blit_alpha_rgb24(
                        out,
                        scene.w,
                        scene.h,
                        &w_item.sprite,
                        dx,
                        dy,
                        rgb,
                        op_256,
                        Some(&scene.y_fade_lut),
                    );
                } else {
                    // Scale around `(margin_x, line_center_screen)` so left alignment never drifts.
                    let rel_y = (w_item.y - line_geo.height * 0.5) * scale;
                    let dx = scene.margin_x as f32 + w_item.x * scale;
                    let dy = line_center_screen + rel_y;
                    blit_alpha_scaled_rgb24(
                        out,
                        scene.w,
                        scene.h,
                        &w_item.sprite,
                        dx,
                        dy,
                        scale,
                        rgb,
                        op_256,
                        &scene.y_fade_lut,
                    );
                }
            }
        }
    }

    // 3. Subpixel-smooth capsule progress bar with gradient fill & soft leading-edge glow.
    draw_progress_bar_rgb24(
        out,
        scene.w,
        scene.h,
        scene.bar_x,
        scene.bar_y,
        scene.bar_w,
        scene.bar_h,
        progress,
        scene.accent_rgb,
    );

    // 4. Crisp `m:ss` elapsed & total timings directly under the progress bar.
    let elapsed_str = format_mmss(t_secs);
    let time_rgb = [235, 238, 245];
    let time_op = 148; // ~0.58 opacity
    scene.digits.blit_mmss(
        out,
        scene.w,
        scene.h,
        &elapsed_str,
        scene.bar_x as i32,
        scene.time_y,
        time_rgb,
        time_op,
    );
    let right_w = scene.digits.measure_mmss(&scene.total_time_str);
    let right_x = (scene.bar_x + scene.bar_w) as i32 - right_w;
    scene.digits.blit_mmss(
        out,
        scene.w,
        scene.h,
        &scene.total_time_str,
        right_x,
        scene.time_y,
        time_rgb,
        time_op,
    );
}

// ============================================================================
// Backdrop Synthesis (Deep Dark Cover Blur + Vignette + Anti-Banding Dither)
// ============================================================================

fn build_atmospheric_backdrop(
    cover_rgba: Option<&(u32, u32, Arc<Vec<u8>>)>,
    accent_rgb: [u8; 3],
    w: u32,
    h: u32,
) -> Vec<u8> {
    let bw = (w / 4).max(120) as usize;
    let bh = (h / 4).max(120) as usize;
    let mut small = vec![[0.0_f32; 3]; bw * bh];

    let has_cover = cover_rgba.is_some_and(|(cw, ch, buf)| {
        *cw > 0 && *ch > 0 && buf.len() >= (*cw as usize) * (*ch as usize) * 4
    });

    if let Some((cw, ch, buf)) = cover_rgba
        && has_cover
    {
        let cw_f = *cw as f32;
        let ch_f = *ch as f32;
        let bw_f = bw as f32;
        let bh_f = bh as f32;
        // Aspect-preserving center cover-crop so the blurred backdrop is never stretched.
        let scale = (bw_f / cw_f).max(bh_f / ch_f);
        let vis_w = bw_f / scale;
        let vis_h = bh_f / scale;
        let off_x = (cw_f - vis_w) * 0.5;
        let off_y = (ch_f - vis_h) * 0.5;

        for y in 0..bh {
            let v = (off_y + ((y as f32 + 0.5) / bh_f) * vis_h - 0.5).clamp(0.0, cw_f.max(ch_f));
            let v = v.clamp(0.0, ch_f - 1.0);
            let y0 = v.floor() as u32;
            let y1 = (y0 + 1).min(*ch - 1);
            let fy = v - y0 as f32;
            for x in 0..bw {
                let u = (off_x + ((x as f32 + 0.5) / bw_f) * vis_w - 0.5).clamp(0.0, cw_f - 1.0);
                let x0 = u.floor() as u32;
                let x1 = (x0 + 1).min(*cw - 1);
                let fx = u - x0 as f32;
                let i00 = ((y0 * *cw + x0) * 4) as usize;
                let i10 = ((y0 * *cw + x1) * 4) as usize;
                let i01 = ((y1 * *cw + x0) * 4) as usize;
                let i11 = ((y1 * *cw + x1) * 4) as usize;
                let mut px = [0.0_f32; 3];
                for c in 0..3 {
                    let top = buf[i00 + c] as f32 * (1.0 - fx) + buf[i10 + c] as f32 * fx;
                    let bot = buf[i01 + c] as f32 * (1.0 - fx) + buf[i11 + c] as f32 * fx;
                    px[c] = top * (1.0 - fy) + bot * fy;
                }
                small[y * bw + x] = px;
            }
        }

        // 3-pass separable box blur ≈ wide Gaussian blur (smooth, zero artifacts, <4 ms).
        let radius = ((bw as f32) * 0.14).round().clamp(16.0, 44.0) as usize;
        let mut tmp = vec![[0.0_f32; 3]; bw * bh];
        for _ in 0..3 {
            box_blur_h(&small, &mut tmp, bw, bh, radius);
            box_blur_v(&tmp, &mut small, bw, bh, radius);
        }
    } else {
        // Fallback when no cover image is available: deep moody obsidian gradient tinted subtly by accent.
        let acc = [
            accent_rgb[0] as f32,
            accent_rgb[1] as f32,
            accent_rgb[2] as f32,
        ];
        for y in 0..bh {
            let ny = y as f32 / (bh - 1).max(1) as f32;
            for x in 0..bw {
                let nx = x as f32 / (bw - 1).max(1) as f32;
                let d = ((nx - 0.35).powi(2) + (ny - 0.28).powi(2)).sqrt();
                let glow = (-d * d * 2.8).exp() * 0.55;
                small[y * bw + x] = [
                    (acc[0] * (0.28 + glow)).clamp(0.0, 255.0),
                    (acc[1] * (0.28 + glow)).clamp(0.0, 255.0),
                    (acc[2] * (0.32 + glow)).clamp(0.0, 255.0),
                ];
            }
        }
    }

    // Adaptive luminance normalization so bright/neon covers stay deeply atmospheric and dark covers still breathe.
    let mut sum_luma = 0.0_f64;
    for px in &small {
        sum_luma += (0.299 * px[0] + 0.587 * px[1] + 0.114 * px[2]) as f64;
    }
    let mean_luma = (sum_luma / (bw * bh) as f64) as f32;
    let adaptive_gain = if mean_luma > 150.0 {
        0.25
    } else if mean_luma > 95.0 {
        0.31
    } else if mean_luma > 45.0 {
        0.38
    } else {
        0.48
    };

    // Grade to deep Karaoke atmosphere: gentle saturation control + vertical depth + soft radial vignette.
    for y in 0..bh {
        let ny = (y as f32 + 0.5) / bh as f32;
        // Slightly deeper toward the bottom where the progress bar sits.
        let vert_grade = 1.08 - 0.34 * ny;
        for x in 0..bw {
            let nx = (x as f32 + 0.5) / bw as f32;
            let px = &mut small[y * bw + x];
            let luma = 0.299 * px[0] + 0.587 * px[1] + 0.114 * px[2];
            // Soft highlight roll-off + slight desaturation prevents acid/neon blowouts.
            let compress = 1.0 / (1.0 + (luma / 255.0) * 0.55);
            let sat = 0.88;
            let r = (luma + (px[0] - luma) * sat) * compress;
            let g = (luma + (px[1] - luma) * sat) * compress;
            let b = (luma + (px[2] - luma) * sat) * compress;

            let vx = (nx - 0.50) * 1.38;
            let vy = (ny - 0.43) * 1.24;
            let vig = (1.0 - (vx * vx + vy * vy) * 0.44).clamp(0.40, 1.0);
            let k = adaptive_gain * vert_grade * vig;

            // Deep obsidian floor matching Nimbus Karaoke (`[8..10, 9..11, 13..16]`).
            px[0] = (7.5 + r * k).clamp(4.0, 86.0);
            px[1] = (8.5 + g * k).clamp(5.0, 86.0);
            px[2] = (12.0 + b * k).clamp(8.0, 96.0);
        }
    }

    // Bilinear upscale ONCE into full-resolution RGB24 with subtle noise dither to prevent banding.
    let mut out = vec![0u8; (w as usize) * (h as usize) * 3];
    let sx_step = bw as f32 / w as f32;
    let sy_step = bh as f32 / h as f32;
    for y in 0..h {
        let sy = ((y as f32 + 0.5) * sy_step - 0.5).clamp(0.0, (bh - 1) as f32);
        let y0 = sy.floor() as usize;
        let y1 = (y0 + 1).min(bh - 1);
        let fy = sy - y0 as f32;
        let wy0 = 1.0 - fy;
        let r0 = y0 * bw;
        let r1 = y1 * bw;
        let out_row = (y * w * 3) as usize;
        for x in 0..w {
            let sx = ((x as f32 + 0.5) * sx_step - 0.5).clamp(0.0, (bw - 1) as f32);
            let x0 = sx.floor() as usize;
            let x1 = (x0 + 1).min(bw - 1);
            let fx = sx - x0 as f32;
            let wx0 = 1.0 - fx;
            let p00 = small[r0 + x0];
            let p10 = small[r0 + x1];
            let p01 = small[r1 + x0];
            let p11 = small[r1 + x1];
            // Fast deterministic hash dither in [-0.45, +0.45] LSB.
            let hval = (x.wrapping_mul(374_761_393) ^ y.wrapping_mul(668_265_263))
                .wrapping_mul(1_274_126_177);
            let dither = ((hval >> 24) as f32 * (1.0 / 255.0) - 0.5) * 0.9;
            let oi = out_row + (x * 3) as usize;
            for c in 0..3 {
                let top = p00[c] * wx0 + p10[c] * fx;
                let bot = p01[c] * wx0 + p11[c] * fx;
                out[oi + c] = (top * wy0 + bot * fy + dither).round().clamp(0.0, 255.0) as u8;
            }
        }
    }
    out
}

fn box_blur_h(src: &[[f32; 3]], dst: &mut [[f32; 3]], w: usize, h: usize, radius: usize) {
    let inv = 1.0 / (radius * 2 + 1) as f32;
    for y in 0..h {
        let row = y * w;
        let mut acc = [0.0_f32; 3];
        for k in -(radius as isize)..=(radius as isize) {
            let cx = k.clamp(0, (w - 1) as isize) as usize;
            let p = src[row + cx];
            acc[0] += p[0];
            acc[1] += p[1];
            acc[2] += p[2];
        }
        for x in 0..w {
            dst[row + x] = [acc[0] * inv, acc[1] * inv, acc[2] * inv];
            let rem_x = (x as isize - radius as isize).clamp(0, (w - 1) as isize) as usize;
            let add_x = (x as isize + radius as isize + 1).clamp(0, (w - 1) as isize) as usize;
            let pr = src[row + rem_x];
            let pa = src[row + add_x];
            acc[0] += pa[0] - pr[0];
            acc[1] += pa[1] - pr[1];
            acc[2] += pa[2] - pr[2];
        }
    }
}

fn box_blur_v(src: &[[f32; 3]], dst: &mut [[f32; 3]], w: usize, h: usize, radius: usize) {
    let inv = 1.0 / (radius * 2 + 1) as f32;
    for x in 0..w {
        let mut acc = [0.0_f32; 3];
        for k in -(radius as isize)..=(radius as isize) {
            let cy = k.clamp(0, (h - 1) as isize) as usize;
            let p = src[cy * w + x];
            acc[0] += p[0];
            acc[1] += p[1];
            acc[2] += p[2];
        }
        for y in 0..h {
            dst[y * w + x] = [acc[0] * inv, acc[1] * inv, acc[2] * inv];
            let rem_y = (y as isize - radius as isize).clamp(0, (h - 1) as isize) as usize;
            let add_y = (y as isize + radius as isize + 1).clamp(0, (h - 1) as isize) as usize;
            let pr = src[rem_y * w + x];
            let pa = src[add_y * w + x];
            acc[0] += pa[0] - pr[0];
            acc[1] += pa[1] - pr[1];
            acc[2] += pa[2] - pr[2];
        }
    }
}

fn build_rounded_cover(
    cover_rgba: Option<&(u32, u32, Arc<Vec<u8>>)>,
    size: u32,
    radius: f32,
    accent_u8: [u8; 3],
) -> SpriteRgba {
    let accent = [accent_u8[0] as f32, accent_u8[1] as f32, accent_u8[2] as f32];
    let mut out = vec![0u8; (size as usize) * (size as usize) * 4];
    let half = size as f32 * 0.5;
    let r = radius.min(half);
    for y in 0..size {
        for x in 0..size {
            let px = (x as f32 + 0.5 - half).abs() - (half - r);
            let py = (y as f32 + 0.5 - half).abs() - (half - r);
            let dist = px.max(0.0).hypot(py.max(0.0)) + px.max(py).min(0.0) - r;
            let cov = (0.5 - dist).clamp(0.0, 1.0);
            if cov <= 0.001 {
                continue;
            }
            let (sr, sg, sb) = if let Some((cw, ch, buf)) = cover_rgba {
                if *cw > 0 && *ch > 0 && buf.len() >= (*cw as usize) * (*ch as usize) * 4 {
                    let u = ((x as f32 + 0.5) / size as f32 * (*cw as f32) - 0.5)
                        .clamp(0.0, (*cw - 1) as f32);
                    let v = ((y as f32 + 0.5) / size as f32 * (*ch as f32) - 0.5)
                        .clamp(0.0, (*ch - 1) as f32);
                    let x0 = u.floor() as u32;
                    let y0 = v.floor() as u32;
                    let x1 = (x0 + 1).min(*cw - 1);
                    let y1 = (y0 + 1).min(*ch - 1);
                    let fx = u - x0 as f32;
                    let fy = v - y0 as f32;
                    let idx = |xx: u32, yy: u32| ((yy * *cw + xx) * 4) as usize;
                    let c00 = idx(x0, y0);
                    let c10 = idx(x1, y0);
                    let c01 = idx(x0, y1);
                    let c11 = idx(x1, y1);
                    let bilerp = |ch_off: usize| -> u8 {
                        let top = buf[c00 + ch_off] as f32 * (1.0 - fx)
                            + buf[c10 + ch_off] as f32 * fx;
                        let bot = buf[c01 + ch_off] as f32 * (1.0 - fx)
                            + buf[c11 + ch_off] as f32 * fx;
                        (top * (1.0 - fy) + bot * fy).round().clamp(0.0, 255.0) as u8
                    };
                    (bilerp(0), bilerp(1), bilerp(2))
                } else {
                    fallback_cover_px(x, y, size, accent)
                }
            } else {
                fallback_cover_px(x, y, size, accent)
            };

            // Subtle 1.5px translucent glass rim matching Karaoke artwork cards.
            let rim = if dist > -1.6 && dist <= 0.0 {
                (1.0 - (dist.abs() / 1.6)) * 0.16
            } else {
                0.0
            };
            let rr = (sr as f32 + (255.0 - sr as f32) * rim).round() as u8;
            let rg = (sg as f32 + (255.0 - sg as f32) * rim).round() as u8;
            let rb = (sb as f32 + (255.0 - sb as f32) * rim).round() as u8;

            let o = ((y * size + x) * 4) as usize;
            out[o] = rr;
            out[o + 1] = rg;
            out[o + 2] = rb;
            out[o + 3] = (cov * 255.0).round() as u8;
        }
    }
    SpriteRgba {
        w: size,
        h: size,
        rgba: out,
    }
}

fn fallback_cover_px(x: u32, y: u32, size: u32, accent: [f32; 3]) -> (u8, u8, u8) {
    let t = (x as f32 + y as f32) / (2.0 * size as f32);
    let r = (accent[0] * (0.35 + 0.45 * t) + 12.0).clamp(0.0, 255.0) as u8;
    let g = (accent[1] * (0.30 + 0.40 * (1.0 - t)) + 14.0).clamp(0.0, 255.0) as u8;
    let b = (accent[2] * (0.40 + 0.45 * t) + 18.0).clamp(0.0, 255.0) as u8;
    (r, g, b)
}

#[allow(clippy::too_many_arguments)]
fn draw_soft_rect_shadow(
    dst: &mut [u8],
    dw: u32,
    dh: u32,
    rx: f32,
    ry: f32,
    rw: f32,
    rh: f32,
    radius: f32,
    blur: f32,
    max_alpha: f32,
) {
    let pad = blur.ceil() as i32;
    let x0 = (rx.floor() as i32 - pad).max(0) as u32;
    let y0 = (ry.floor() as i32 - pad).max(0) as u32;
    let x1 = ((rx + rw).ceil() as i32 + pad).min(dw as i32) as u32;
    let y1 = ((ry + rh).ceil() as i32 + pad).min(dh as i32) as u32;
    let cx = rx + rw * 0.5;
    let cy = ry + rh * 0.5;
    let hx = rw * 0.5 - radius;
    let hy = rh * 0.5 - radius;
    let inv_blur = 1.0 / blur.max(1.0);

    for y in y0..y1 {
        let py = (y as f32 + 0.5 - cy).abs() - hy;
        let row = (y * dw * 3) as usize;
        for x in x0..x1 {
            let px = (x as f32 + 0.5 - cx).abs() - hx;
            let dist = px.max(0.0).hypot(py.max(0.0)) + px.max(py).min(0.0) - radius;
            let t = (1.0 - (dist.max(0.0) * inv_blur)).clamp(0.0, 1.0);
            if t <= 0.002 {
                continue;
            }
            let a = t * t * max_alpha;
            let keep = 1.0 - a;
            let oi = row + (x * 3) as usize;
            dst[oi] = (dst[oi] as f32 * keep) as u8;
            dst[oi + 1] = (dst[oi + 1] as f32 * keep) as u8;
            dst[oi + 2] = (dst[oi + 2] as f32 * keep) as u8;
        }
    }
}

// ============================================================================
// Fast Integer RGB24 Blitters & Subpixel-Smooth Progress Bar
// ============================================================================

#[inline]
fn smoothstep(x: f32) -> f32 {
    let t = x.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn format_mmss(secs: f64) -> String {
    let total = secs.max(0.0).floor() as u64;
    let m = total / 60;
    let s = total % 60;
    format!("{m}:{s:02}")
}

fn blit_rgba_on_rgb24(
    dst: &mut [u8],
    dw: u32,
    dh: u32,
    sp: &SpriteRgba,
    dx: i32,
    dy: i32,
    opacity_256: u32,
) {
    if opacity_256 == 0 {
        return;
    }
    let sx0 = (-dx).max(0) as u32;
    let sy0 = (-dy).max(0) as u32;
    let ex = ((dw as i32 - dx).max(0) as u32).min(sp.w);
    let ey = ((dh as i32 - dy).max(0) as u32).min(sp.h);
    if sx0 >= ex || sy0 >= ey {
        return;
    }
    for sy in sy0..ey {
        let oy = (dy + sy as i32) as u32;
        let srow = (sy * sp.w * 4) as usize;
        let drow = (oy * dw * 3) as usize;
        for sx in sx0..ex {
            let si = srow + (sx * 4) as usize;
            let sa = sp.rgba[si + 3] as u32;
            if sa == 0 {
                continue;
            }
            let a = (sa * opacity_256 + 128) >> 8;
            if a == 0 {
                continue;
            }
            let ox = (dx + sx as i32) as u32;
            let di = drow + (ox * 3) as usize;
            if a >= 255 {
                dst[di] = sp.rgba[si];
                dst[di + 1] = sp.rgba[si + 1];
                dst[di + 2] = sp.rgba[si + 2];
            } else {
                let inv = 255 - a;
                dst[di] = ((dst[di] as u32 * inv + sp.rgba[si] as u32 * a + 127) / 255) as u8;
                dst[di + 1] =
                    ((dst[di + 1] as u32 * inv + sp.rgba[si + 1] as u32 * a + 127) / 255) as u8;
                dst[di + 2] =
                    ((dst[di + 2] as u32 * inv + sp.rgba[si + 2] as u32 * a + 127) / 255) as u8;
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn blit_alpha_rgb24(
    dst: &mut [u8],
    dw: u32,
    dh: u32,
    sp: &AlphaSprite,
    dx: i32,
    dy: i32,
    rgb: [u8; 3],
    opacity_256: u32,
    y_fade_lut: Option<&[u16]>,
) {
    if opacity_256 == 0 || sp.w == 0 || sp.h == 0 {
        return;
    }
    let sx0 = (-dx).max(0) as u32;
    let sy0 = (-dy).max(0) as u32;
    let ex = ((dw as i32 - dx).max(0) as u32).min(sp.w);
    let ey = ((dh as i32 - dy).max(0) as u32).min(sp.h);
    if sx0 >= ex || sy0 >= ey {
        return;
    }
    let sr = rgb[0] as u32;
    let sg = rgb[1] as u32;
    let sb = rgb[2] as u32;

    for sy in sy0..ey {
        let oy = (dy + sy as i32) as u32;
        let row_op = if let Some(lut) = y_fade_lut {
            let f = lut[oy as usize] as u32;
            if f == 0 {
                continue;
            }
            (opacity_256 * f + 128) >> 8
        } else {
            opacity_256
        };
        if row_op == 0 {
            continue;
        }
        let srow = (sy * sp.w) as usize;
        let drow = (oy * dw * 3) as usize;
        let ox_base = (dx + sx0 as i32) as usize * 3;
        let s_slice = &sp.alpha[(srow + sx0 as usize)..(srow + ex as usize)];
        let d_slice = &mut dst[(drow + ox_base)..(drow + ox_base + (ex - sx0) as usize * 3)];

        for (i, &cov) in s_slice.iter().enumerate() {
            if cov == 0 {
                continue;
            }
            let a = (cov as u32 * row_op + 128) >> 8;
            if a == 0 {
                continue;
            }
            let di = i * 3;
            let inv = 256 - a.min(256);
            d_slice[di] = ((d_slice[di] as u32 * inv + sr * a + 128) >> 8).min(255) as u8;
            d_slice[di + 1] = ((d_slice[di + 1] as u32 * inv + sg * a + 128) >> 8).min(255) as u8;
            d_slice[di + 2] = ((d_slice[di + 2] as u32 * inv + sb * a + 128) >> 8).min(255) as u8;
        }
    }
}

/// Fast 16.16 fixed-point bilinear blit for smoothly scaled 1-channel word sprites.
#[allow(clippy::too_many_arguments)]
fn blit_alpha_scaled_rgb24(
    dst: &mut [u8],
    dw: u32,
    dh: u32,
    sp: &AlphaSprite,
    dst_x: f32,
    dst_y: f32,
    scale: f32,
    rgb: [u8; 3],
    opacity_256: u32,
    y_fade_lut: &[u16],
) {
    if opacity_256 == 0 || scale <= 0.05 || sp.w == 0 || sp.h == 0 {
        return;
    }
    let tw = (sp.w as f32 * scale).ceil() as i32;
    let th = (sp.h as f32 * scale).ceil() as i32;
    let x0 = dst_x.floor() as i32;
    let y0 = dst_y.floor() as i32;
    let cx0 = x0.max(0);
    let cy0 = y0.max(0);
    let cx1 = (x0 + tw).min(dw as i32);
    let cy1 = (y0 + th).min(dh as i32);
    if cx0 >= cx1 || cy0 >= cy1 {
        return;
    }

    let inv_s = 1.0 / scale;
    let step_fp = (inv_s * 65_536.0).round() as i32;
    let max_sx_fp = ((sp.w.saturating_sub(1)) as i32) << 16;
    let max_sy_fp = ((sp.h.saturating_sub(1)) as i32) << 16;
    let sr = rgb[0] as u32;
    let sg = rgb[1] as u32;
    let sb = rgb[2] as u32;

    let start_sx_fp = (((cx0 as f32 + 0.5 - dst_x) * inv_s - 0.5) * 65_536.0).round() as i32;
    let mut sy_fp = (((cy0 as f32 + 0.5 - dst_y) * inv_s - 0.5) * 65_536.0).round() as i32;

    for oy in cy0..cy1 {
        let f_lut = y_fade_lut[oy as usize] as u32;
        if f_lut == 0 {
            sy_fp += step_fp;
            continue;
        }
        let row_op = (opacity_256 * f_lut + 128) >> 8;
        if row_op == 0 {
            sy_fp += step_fp;
            continue;
        }
        let sy_c = sy_fp.clamp(0, max_sy_fp);
        let sy0 = (sy_c >> 16) as u32;
        let fy = ((sy_c & 0xFFFF) >> 8) as u32; // 0..255
        let ify = 256 - fy;
        let sy1 = (sy0 + 1).min(sp.h - 1);
        let srow0 = (sy0 * sp.w) as usize;
        let srow1 = (sy1 * sp.w) as usize;
        let drow = ((oy as u32) * dw * 3) as usize;

        let mut sx_fp = start_sx_fp;
        for ox in cx0..cx1 {
            let sx_c = sx_fp.clamp(0, max_sx_fp);
            let sx0 = (sx_c >> 16) as u32;
            let fx = ((sx_c & 0xFFFF) >> 8) as u32;
            let ifx = 256 - fx;
            let sx1 = (sx0 + 1).min(sp.w - 1);

            let c00 = sp.alpha[srow0 + sx0 as usize] as u32;
            let c10 = sp.alpha[srow0 + sx1 as usize] as u32;
            let c01 = sp.alpha[srow1 + sx0 as usize] as u32;
            let c11 = sp.alpha[srow1 + sx1 as usize] as u32;
            if (c00 | c10 | c01 | c11) != 0 {
                let top = (c00 * ifx + c10 * fx + 128) >> 8;
                let bot = (c01 * ifx + c11 * fx + 128) >> 8;
                let cov = (top * ify + bot * fy + 128) >> 8;
                let a = (cov * row_op + 128) >> 8;
                if a > 0 {
                    let di = drow + (ox as usize) * 3;
                    let inv = 256 - a.min(256);
                    dst[di] = ((dst[di] as u32 * inv + sr * a + 128) >> 8).min(255) as u8;
                    dst[di + 1] = ((dst[di + 1] as u32 * inv + sg * a + 128) >> 8).min(255) as u8;
                    dst[di + 2] = ((dst[di + 2] as u32 * inv + sb * a + 128) >> 8).min(255) as u8;
                }
            }
            sx_fp += step_fp;
        }
        sy_fp += step_fp;
    }
}

/// Renders a sleek pill-rounded capsule progress bar matching Nimbus's new scrubber:
/// muted translucent track, accent-tinted gradient fill with subpixel anti-aliased edge,
/// and a delicate soft radial glow at the leading tip.
#[allow(clippy::too_many_arguments)]
fn draw_progress_bar_rgb24(
    dst: &mut [u8],
    dw: u32,
    dh: u32,
    bx: u32,
    by: u32,
    bw: u32,
    bh: u32,
    progress: f32,
    accent_rgb: [u8; 3],
) {
    let r = bh as f32 * 0.5;
    let p = progress.clamp(0.0, 1.0);
    let fill_x = bx as f32 + bw as f32 * p;
    let cy = by as f32 + r;
    let left_cx = bx as f32 + r;
    let right_cx = (bx + bw) as f32 - r;

    // Gradient endpoints matching `render_timeline_scrubber` (dark mode):
    let left_col = [
        (accent_rgb[0] as f32 * 0.52 + 100.0).clamp(0.0, 255.0),
        (accent_rgb[1] as f32 * 0.52 + 100.0).clamp(0.0, 255.0),
        (accent_rgb[2] as f32 * 0.52 + 100.0).clamp(0.0, 255.0),
    ];
    let tip_col = [
        (accent_rgb[0] as f32 * 0.28 + 184.0).clamp(0.0, 255.0),
        (accent_rgb[1] as f32 * 0.28 + 184.0).clamp(0.0, 255.0),
        (accent_rgb[2] as f32 * 0.28 + 184.0).clamp(0.0, 255.0),
    ];
    let glow_col = [
        (accent_rgb[0] as f32 * 0.35 + 165.0).clamp(0.0, 255.0),
        (accent_rgb[1] as f32 * 0.35 + 165.0).clamp(0.0, 255.0),
        (accent_rgb[2] as f32 * 0.35 + 165.0).clamp(0.0, 255.0),
    ];

    // 1. Delicate radial halo glow right around the leading tip.
    let glow_r = (bh as f32 * 2.8).max(12.0);
    if p > 0.005 {
        let gx0 = (fill_x - glow_r).floor().max(0.0) as u32;
        let gx1 = (fill_x + glow_r).ceil().min(dw as f32) as u32;
        let gy0 = (cy - glow_r).floor().max(0.0) as u32;
        let gy1 = (cy + glow_r).ceil().min(dh as f32) as u32;
        let inv_gr2 = 1.0 / (glow_r * glow_r);
        for y in gy0..gy1 {
            let dy = (y as f32 + 0.5) - cy;
            let dy2 = dy * dy;
            let row = (y * dw * 3) as usize;
            for x in gx0..gx1 {
                let dx = (x as f32 + 0.5) - fill_x;
                let d2 = dx * dx + dy2;
                if d2 >= glow_r * glow_r {
                    continue;
                }
                let fall = 1.0 - d2 * inv_gr2;
                let a = fall * fall * 0.32;
                let oi = row + (x * 3) as usize;
                let inv = 1.0 - a;
                dst[oi] = (dst[oi] as f32 * inv + glow_col[0] * a).round().min(255.0) as u8;
                dst[oi + 1] =
                    (dst[oi + 1] as f32 * inv + glow_col[1] * a).round().min(255.0) as u8;
                dst[oi + 2] =
                    (dst[oi + 2] as f32 * inv + glow_col[2] * a).round().min(255.0) as u8;
            }
        }
    }

    // 2. Crisp capsule track + gradient fill.
    let y_end = (by + bh + 1).min(dh);
    let x_end = (bx + bw + 1).min(dw);
    let y_start = by.saturating_sub(1);
    let x_start = bx.saturating_sub(1);
    let inv_bw = 1.0 / bw.max(1) as f32;

    for y in y_start..y_end {
        let dy = (y as f32 + 0.5) - cy;
        let row = (y * dw * 3) as usize;
        for x in x_start..x_end {
            let fx = x as f32 + 0.5;
            let cx = fx.clamp(left_cx, right_cx);
            let dist = (fx - cx).hypot(dy) - r;
            let pill_cov = (0.5 - dist).clamp(0.0, 1.0);
            if pill_cov <= 0.002 {
                continue;
            }
            let fill_cov = (fill_x - (x as f32)).clamp(0.0, 1.0);
            let track_a = pill_cov * 0.17;
            let oi = row + (x * 3) as usize;
            let mut dr = dst[oi] as f32 * (1.0 - track_a) + 255.0 * track_a;
            let mut dg = dst[oi + 1] as f32 * (1.0 - track_a) + 255.0 * track_a;
            let mut db = dst[oi + 2] as f32 * (1.0 - track_a) + 255.0 * track_a;
            if fill_cov > 0.002 {
                let u = ((fx - bx as f32) * inv_bw / p.max(0.001)).clamp(0.0, 1.0);
                let fr = left_col[0] + (tip_col[0] - left_col[0]) * u;
                let fg = left_col[1] + (tip_col[1] - left_col[1]) * u;
                let fb = left_col[2] + (tip_col[2] - left_col[2]) * u;
                let fa = pill_cov * fill_cov * 0.96;
                let inv_f = 1.0 - fa;
                dr = dr * inv_f + fr * fa;
                dg = dg * inv_f + fg * fa;
                db = db * inv_f + fb * fa;
            }
            dst[oi] = dr.round().clamp(0.0, 255.0) as u8;
            dst[oi + 1] = dg.round().clamp(0.0, 255.0) as u8;
            dst[oi + 2] = db.round().clamp(0.0, 255.0) as u8;
        }
    }
}

/// Copies a file path to the Windows clipboard using `CF_HDROP` so `Ctrl+V` pastes the `.mp4`
/// directly into Telegram, Discord, Explorer, etc.
#[cfg(target_os = "windows")]
pub fn copy_file_to_clipboard_hdrop(path: &Path) -> Result<()> {
    use windows_sys::Win32::Foundation::GlobalFree;
    use windows_sys::Win32::System::Memory::{
        GMEM_MOVEABLE, GMEM_ZEROINIT, GlobalAlloc, GlobalLock, GlobalUnlock,
    };

    unsafe extern "system" {
        fn OpenClipboard(hwnd_new_owner: *mut core::ffi::c_void) -> i32;
        fn CloseClipboard() -> i32;
        fn EmptyClipboard() -> i32;
        fn SetClipboardData(
            u_format: u32,
            h_mem: *mut core::ffi::c_void,
        ) -> *mut core::ffi::c_void;
    }

    const CF_HDROP: u32 = 15;
    #[repr(C)]
    struct DropFiles {
        p_files: u32,
        pt_x: i32,
        pt_y: i32,
        f_nc: i32,
        f_wide: i32,
    }

    let abs = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let wide_str = abs.to_string_lossy();
    let clean = wide_str.strip_prefix(r"\\?\").unwrap_or(&wide_str);
    let mut wide: Vec<u16> = clean.encode_utf16().collect();
    wide.push(0);
    wide.push(0);

    let header_size = core::mem::size_of::<DropFiles>();
    let total_bytes = header_size + wide.len() * 2;

    // SAFETY: Standard Win32 clipboard + GlobalAlloc(GMEM_MOVEABLE) CF_HDROP protocol.
    unsafe {
        let hmem = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, total_bytes);
        if hmem.is_null() {
            bail!("GlobalAlloc failed for CF_HDROP");
        }
        let ptr = GlobalLock(hmem) as *mut u8;
        if ptr.is_null() {
            GlobalFree(hmem);
            bail!("GlobalLock failed for CF_HDROP");
        }
        let header = DropFiles {
            p_files: header_size as u32,
            pt_x: 0,
            pt_y: 0,
            f_nc: 0,
            f_wide: 1,
        };
        core::ptr::copy_nonoverlapping(&header as *const DropFiles as *const u8, ptr, header_size);
        core::ptr::copy_nonoverlapping(
            wide.as_ptr() as *const u8,
            ptr.add(header_size),
            wide.len() * 2,
        );
        GlobalUnlock(hmem);

        if OpenClipboard(core::ptr::null_mut()) == 0 {
            GlobalFree(hmem);
            bail!("OpenClipboard failed");
        }
        EmptyClipboard();
        let ok = SetClipboardData(CF_HDROP, hmem);
        CloseClipboard();
        if ok.is_null() {
            GlobalFree(hmem);
            bail!("SetClipboardData(CF_HDROP) failed");
        }
    }
    Ok(())
}

#[cfg(not(target_os = "windows"))]
pub fn copy_file_to_clipboard_hdrop(_path: &Path) -> Result<()> {
    bail!("CF_HDROP clipboard copy is only supported on Windows")
}

/// Opens Windows Explorer with the exported `.mp4` selected.
pub fn reveal_in_explorer(path: &Path) {
    #[cfg(target_os = "windows")]
    {
        let mut cmd = Command::new("explorer.exe");
        cmd.arg(format!("/select,{}", path.display()));
        let _ = cmd.spawn();
    }
    #[cfg(target_os = "linux")]
    {
        let target = path.parent().unwrap_or(path);
        let _ = Command::new("xdg-open").arg(target).spawn();
    }
    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    let _ = path;
}

// ============================================================================
// Windows GDI 3× Supersampled Grayscale Typography & Safe Word-Wrap Engine
// ============================================================================

#[cfg(target_os = "windows")]
mod gdi_text {
    use super::{
        AlphaSprite, DigitAtlas, PreRenderedLyricLine, PreRenderedWord, SceneTextAssets,
        SnippetLyricLine, VideoExportRequest,
    };
    use windows_sys::Win32::Foundation::{RECT, SIZE};
    use windows_sys::Win32::Graphics::Gdi::{
        AddFontMemResourceEx, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC,
        CreateDIBSection, CreateFontW, DIB_RGB_COLORS, DT_CENTER, DT_END_ELLIPSIS, DT_LEFT,
        DT_NOCLIP, DT_NOPREFIX, DT_SINGLELINE, DT_TOP, DeleteDC, DeleteObject, DrawTextW,
        FW_BOLD, FW_MEDIUM, FW_SEMIBOLD, GetDC, GetTextExtentPoint32W, GetTextFaceW,
        GetTextMetricsW, HDC, HFONT, HGDIOBJ, ReleaseDC, RemoveFontMemResourceEx, SelectObject,
        SetBkColor, SetBkMode, SetTextColor, TEXTMETRICW, TRANSPARENT,
    };

    const ANTIALIASED_QUALITY_VAL: u32 = 4;
    const SS: i32 = 3;
    const SS_F: f32 = SS as f32;

    fn to_wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    struct FontHandles {
        handles: Vec<*mut core::ffi::c_void>,
        family: String,
    }

    impl FontHandles {
        unsafe fn load(blobs: &[std::sync::Arc<Vec<u8>>], family_hint: &str) -> Self {
            let mut handles = Vec::new();
            let mut loaded_faces: u32 = 0;
            for b in blobs {
                let mut count: u32 = 0;
                // SAFETY: `b` remains valid during the call; handles stay loaded until Drop.
                let h = unsafe {
                    AddFontMemResourceEx(
                        b.as_ptr().cast(),
                        b.len() as u32,
                        core::ptr::null(),
                        core::ptr::addr_of_mut!(count),
                    )
                };
                if !h.is_null() {
                    loaded_faces = loaded_faces.saturating_add(count);
                    handles.push(h);
                }
            }
            let family = if !handles.is_empty() && loaded_faces > 0 && !family_hint.trim().is_empty()
            {
                family_hint.trim().to_string()
            } else {
                "Segoe UI".to_string()
            };
            Self { handles, family }
        }
    }

    impl Drop for FontHandles {
        fn drop(&mut self) {
            for h in self.handles.drain(..) {
                // SAFETY: Each handle was returned by `AddFontMemResourceEx`.
                unsafe { RemoveFontMemResourceEx(h) };
            }
        }
    }

    struct DibSurface {
        dc: HDC,
        hbm: HGDIOBJ,
        old_bm: HGDIOBJ,
        bits: *mut u8,
        w: i32,
        h: i32,
    }

    impl DibSurface {
        unsafe fn new(w: i32, h: i32) -> Option<Self> {
            // SAFETY: Standard Win32 top-down 32-bit DIB creation.
            unsafe {
                let screen = GetDC(core::ptr::null_mut());
                let dc = CreateCompatibleDC(screen);
                if dc.is_null() {
                    ReleaseDC(core::ptr::null_mut(), screen);
                    return None;
                }
                let bmi = BITMAPINFO {
                    bmiHeader: BITMAPINFOHEADER {
                        biSize: core::mem::size_of::<BITMAPINFOHEADER>() as u32,
                        biWidth: w,
                        biHeight: -h,
                        biPlanes: 1,
                        biBitCount: 32,
                        biCompression: BI_RGB,
                        biSizeImage: 0,
                        biXPelsPerMeter: 0,
                        biYPelsPerMeter: 0,
                        biClrUsed: 0,
                        biClrImportant: 0,
                    },
                    bmiColors: [core::mem::zeroed(); 1],
                };
                let mut bits: *mut core::ffi::c_void = core::ptr::null_mut();
                let hbm = CreateDIBSection(
                    dc,
                    &bmi,
                    DIB_RGB_COLORS,
                    &mut bits,
                    core::ptr::null_mut(),
                    0,
                );
                ReleaseDC(core::ptr::null_mut(), screen);
                if hbm.is_null() || bits.is_null() {
                    DeleteDC(dc);
                    return None;
                }
                let old_bm = SelectObject(dc, hbm as HGDIOBJ);
                SetBkMode(dc, TRANSPARENT as i32);
                SetBkColor(dc, 0);
                Some(Self {
                    dc,
                    hbm: hbm as HGDIOBJ,
                    old_bm,
                    bits: bits as *mut u8,
                    w,
                    h,
                })
            }
        }

        unsafe fn make_font(family: &str, px_ss: f32, weight: u32) -> HFONT {
            let wname = to_wide(family);
            // SAFETY: Pure grayscale ANTIALIASED_QUALITY (4) avoids ClearType RGB subpixel fringes
            // so the red channel holds exact antialiasing coverage for clean 3× downsampling.
            unsafe {
                CreateFontW(
                    -(px_ss.round() as i32),
                    0,
                    0,
                    0,
                    weight as i32,
                    0,
                    0,
                    0,
                    1,
                    0,
                    0,
                    ANTIALIASED_QUALITY_VAL,
                    0,
                    wname.as_ptr(),
                )
            }
        }

        unsafe fn resolved_face_name(&self, font: HFONT) -> String {
            let mut buf = [0u16; 64];
            // SAFETY: `self.dc` and `font` are live Win32 handles.
            unsafe {
                let old = SelectObject(self.dc, font as HGDIOBJ);
                let n = GetTextFaceW(self.dc, buf.len() as i32, buf.as_mut_ptr());
                SelectObject(self.dc, old);
                if n > 0 {
                    String::from_utf16_lossy(&buf[..(n as usize).min(buf.len())])
                        .trim_end_matches('\0')
                        .to_string()
                } else {
                    String::new()
                }
            }
        }

        unsafe fn font_metrics(&self, font: HFONT) -> (i32, i32) {
            // SAFETY: `self.dc` and `font` are live Win32 handles.
            unsafe {
                let old = SelectObject(self.dc, font as HGDIOBJ);
                let mut tm: TEXTMETRICW = core::mem::zeroed();
                GetTextMetricsW(self.dc, &mut tm);
                SelectObject(self.dc, old);
                (tm.tmAscent.max(1), tm.tmHeight.max(2))
            }
        }

        unsafe fn measure_2x(&self, font: HFONT, text: &str) -> (i32, i32) {
            let wide: Vec<u16> = text.encode_utf16().collect();
            if wide.is_empty() {
                return (0, 0);
            }
            // SAFETY: `self.dc` and `font` are live Win32 handles.
            unsafe {
                let old = SelectObject(self.dc, font as HGDIOBJ);
                let mut sz = SIZE { cx: 0, cy: 0 };
                GetTextExtentPoint32W(self.dc, wide.as_ptr(), wide.len() as i32, &mut sz);
                SelectObject(self.dc, old);
                (sz.cx.max(0), sz.cy.max(0))
            }
        }

        unsafe fn downsample_ss_alpha(&self, w_ss: i32, h_ss: i32) -> AlphaSprite {
            let ow = (w_ss / SS).max(0) as u32;
            let oh = (h_ss / SS).max(0) as u32;
            let mut alpha = vec![0u8; (ow * oh) as usize];
            let row_bytes = (self.w * 4) as usize;
            // SAFETY: Caller cleared `[0..w_ss, 0..h_ss]` inside `self.w * self.h * 4` DIB.
            unsafe {
                for y in 0..oh {
                    let sy_base = y as usize * SS as usize;
                    let r0 = self.bits.add(sy_base * row_bytes);
                    let r1 = self.bits.add((sy_base + 1) * row_bytes);
                    let r2 = self.bits.add((sy_base + 2) * row_bytes);
                    for x in 0..ow {
                        let c0 = x as usize * (SS as usize * 4) + 2;
                        let c1 = c0 + 4;
                        let c2 = c0 + 8;
                        let sum = *r0.add(c0) as u32
                            + *r0.add(c1) as u32
                            + *r0.add(c2) as u32
                            + *r1.add(c0) as u32
                            + *r1.add(c1) as u32
                            + *r1.add(c2) as u32
                            + *r2.add(c0) as u32
                            + *r2.add(c1) as u32
                            + *r2.add(c2) as u32;
                        alpha[(y * ow + x) as usize] = ((sum + 4) / 9).min(255) as u8;
                    }
                }
            }
            AlphaSprite {
                w: ow,
                h: oh,
                alpha,
            }
        }

        unsafe fn render_single_line_alpha(
            &mut self,
            font: HFONT,
            text: &str,
            max_w_logical: u32,
            h_logical: u32,
            centered: bool,
        ) -> Option<AlphaSprite> {
            let trimmed = text.trim();
            if trimmed.is_empty() {
                return None;
            }
            let (meas_w, meas_h) = unsafe { self.measure_2x(font, trimmed) };
            let cap_w = ((max_w_logical as i32) * SS).min(self.w);
            let raw_w = if centered {
                (meas_w + 8 * SS).min(cap_w).max(SS)
            } else {
                (meas_w + 6 * SS).min(cap_w).max(SS)
            };
            let w_ss = ((raw_w + SS - 1) / SS) * SS;
            let raw_h = ((h_logical as i32) * SS).max(meas_h + 3 * SS).min(self.h);
            let h_ss = (raw_h / SS) * SS;
            if w_ss <= 0 || h_ss <= 0 || w_ss > self.w || h_ss > self.h {
                return None;
            }

            // SAFETY: `self.bits` covers `self.w * self.h * 4` bytes; `font` is live.
            unsafe {
                let row_bytes = (self.w * 4) as usize;
                for y in 0..h_ss as usize {
                    core::ptr::write_bytes(self.bits.add(y * row_bytes), 0, (w_ss * 4) as usize);
                }
                let old_f = SelectObject(self.dc, font as HGDIOBJ);
                SetTextColor(self.dc, 0x00FF_FFFF);
                let pad = if centered { 2 * SS } else { SS };
                let mut rect = RECT {
                    left: pad,
                    top: 0,
                    right: (w_ss - pad).max(pad + 1),
                    bottom: h_ss,
                };
                let wide: Vec<u16> = trimmed.encode_utf16().collect();
                let align = if centered { DT_CENTER } else { DT_LEFT };
                let flags = align | DT_TOP | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS;
                DrawTextW(self.dc, wide.as_ptr(), wide.len() as i32, &mut rect, flags);
                SelectObject(self.dc, old_f);
                Some(self.downsample_ss_alpha(w_ss, h_ss))
            }
        }

        unsafe fn render_word_alpha(
            &mut self,
            font: HFONT,
            word: &str,
            max_w_logical: u32,
            height_ss: i32,
        ) -> Option<(AlphaSprite, f32)> {
            if word.is_empty() {
                return None;
            }
            let (meas_w, _) = unsafe { self.measure_2x(font, word) };
            let cap_w = ((max_w_logical as i32) * SS).min(self.w);
            let raw_w = (meas_w + 4 * SS).min(cap_w).max(SS);
            let w_ss = ((raw_w + SS - 1) / SS) * SS;
            let raw_h = (height_ss + 3 * SS).min(self.h);
            let h_ss = (raw_h / SS) * SS;
            if w_ss <= 0 || h_ss <= 0 || w_ss > self.w || h_ss > self.h {
                return None;
            }
            // SAFETY: `self.bits` covers `self.w * self.h * 4` bytes; `font` is live.
            unsafe {
                let row_bytes = (self.w * 4) as usize;
                for y in 0..h_ss as usize {
                    core::ptr::write_bytes(self.bits.add(y * row_bytes), 0, (w_ss * 4) as usize);
                }
                let old_f = SelectObject(self.dc, font as HGDIOBJ);
                SetTextColor(self.dc, 0x00FF_FFFF);
                let mut rect = RECT {
                    left: SS,
                    top: 0,
                    right: (w_ss - SS).max(SS + 1),
                    bottom: h_ss,
                };
                let wide: Vec<u16> = word.encode_utf16().collect();
                let flags = DT_LEFT | DT_TOP | DT_SINGLELINE | DT_NOPREFIX | DT_NOCLIP;
                DrawTextW(self.dc, wide.as_ptr(), wide.len() as i32, &mut rect, flags);
                SelectObject(self.dc, old_f);
                Some((
                    self.downsample_ss_alpha(w_ss, h_ss),
                    meas_w as f32 / SS_F,
                ))
            }
        }
    }

    impl Drop for DibSurface {
        fn drop(&mut self) {
            // SAFETY: Clean up GDI handles owned by `DibSurface`.
            unsafe {
                SelectObject(self.dc, self.old_bm);
                DeleteObject(self.hbm);
                DeleteDC(self.dc);
            }
        }
    }

    pub fn render_scene_assets(
        req: &VideoExportRequest,
        scale: f32,
        is_square: bool,
        has_lyrics: bool,
        header_text_max_w: u32,
        lyrics_max_w: u32,
        lyrics: &[SnippetLyricLine],
    ) -> SceneTextAssets {
        // SAFETY: All Win32 GDI handles are created and destroyed within this scope.
        unsafe {
            let fonts = FontHandles::load(&req.font_blobs, &req.font_family);
            let dib_w = ((lyrics_max_w.max(header_text_max_w) + 48) as i32) * SS;
            let dib_h = ((120.0 * scale).round().max(90.0) as i32) * SS;
            let Some(mut surf) = DibSurface::new(dib_w, dib_h) else {
                return SceneTextAssets {
                    title: None,
                    artist: None,
                    brand: None,
                    digits: DigitAtlas::empty(),
                    lyric_lines: Vec::new(),
                };
            };

            let title_logical = if has_lyrics {
                if is_square { 32.0 } else { 38.0 }
            } else if is_square {
                42.0
            } else {
                48.0
            } * scale;
            let artist_logical = if has_lyrics {
                if is_square { 24.0 } else { 28.0 }
            } else if is_square {
                28.0
            } else {
                32.0
            } * scale;
            let lyric_logical = if is_square { 42.0 } else { 52.0 } * scale;
            let adlib_logical = lyric_logical * 0.78;
            let time_logical = (22.0 * scale).max(14.0);
            let brand_logical = (21.0 * scale).max(14.0);

            let mut f_lyric = DibSurface::make_font(&fonts.family, lyric_logical * SS_F, FW_BOLD);
            let actual_face = surf.resolved_face_name(f_lyric);
            let active_family = if !actual_face.is_empty()
                && actual_face.eq_ignore_ascii_case(&fonts.family)
            {
                fonts.family.clone()
            } else if !fonts.handles.is_empty() && fonts.family != "Segoe UI" {
                // Retry with explicit Segoe UI only if requested embedded family didn't resolve.
                if actual_face.eq_ignore_ascii_case("Arial")
                    || actual_face.eq_ignore_ascii_case("MS Sans Serif")
                {
                    DeleteObject(f_lyric as HGDIOBJ);
                    f_lyric = DibSurface::make_font("Segoe UI", lyric_logical * SS_F, FW_BOLD);
                    "Segoe UI".to_string()
                } else {
                    tracing::debug!("video_export font resolved as '{actual_face}'");
                    fonts.family.clone()
                }
            } else {
                fonts.family.clone()
            };

            let f_title = DibSurface::make_font(&active_family, title_logical * SS_F, FW_BOLD);
            let f_artist = DibSurface::make_font(&active_family, artist_logical * SS_F, FW_MEDIUM);
            let f_adlib = DibSurface::make_font(&active_family, adlib_logical * SS_F, FW_MEDIUM);
            let f_time = DibSurface::make_font(&active_family, time_logical * SS_F, FW_MEDIUM);
            let f_brand = DibSurface::make_font(&active_family, brand_logical * SS_F, FW_SEMIBOLD);

            let title_sp = surf.render_single_line_alpha(
                f_title,
                req.title.trim(),
                header_text_max_w,
                (title_logical * 1.25).ceil() as u32,
                !has_lyrics,
            );
            let artist_sp = surf.render_single_line_alpha(
                f_artist,
                req.artist.trim(),
                header_text_max_w,
                (artist_logical * 1.25).ceil() as u32,
                !has_lyrics,
            );
            let brand_sp = surf.render_single_line_alpha(
                f_brand,
                "Nimbus",
                (260.0 * scale).round() as u32,
                (brand_logical * 1.35).ceil() as u32,
                true,
            );

            // Build pre-cached tabular digit & colon sprites for zero-cost `m:ss` labels.
            let mut digits = DigitAtlas::empty();
            let (_, time_h_ss) = surf.font_metrics(f_time);
            let mut max_dig_w = 0.0_f32;
            for (d, glyph_slot) in digits.glyphs.iter_mut().enumerate().take(10) {
                let s_ch = char::from(b'0' + d as u8).to_string();
                if let Some((sp, adv)) = surf.render_word_alpha(f_time, &s_ch, 64, time_h_ss) {
                    max_dig_w = max_dig_w.max(adv);
                    *glyph_slot = Some(sp);
                }
            }
            if let Some((sp, adv)) = surf.render_word_alpha(f_time, ":", 64, time_h_ss) {
                digits.colon_advance = (adv.ceil() as i32).max(5);
                digits.glyphs[10] = Some(sp);
            }
            digits.digit_advance = (max_dig_w.ceil() as i32).max(8);

            // Pre-render left-aligned multi-line lyrics with baseline-aligned `(adlib)` styling.
            let (lyric_asc_ss, lyric_h_ss) = surf.font_metrics(f_lyric);
            let (adlib_asc_ss, adlib_h_ss) = surf.font_metrics(f_adlib);
            let adlib_y_off = ((lyric_asc_ss - adlib_asc_ss) as f32 / SS_F).max(0.0);
            let (space_lyric_ss, _) = surf.measure_2x(f_lyric, " ");
            let (space_adlib_ss, _) = surf.measure_2x(f_adlib, " ");
            let space_lyric = (space_lyric_ss as f32 / SS_F).max(lyric_logical * 0.24);
            let space_adlib = (space_adlib_ss as f32 / SS_F).max(adlib_logical * 0.24);

            let row_pitch = (lyric_logical * 1.24).round();
            let line_gap = if is_square { 34.0 } else { 44.0 } * scale;
            // Small safety margin prevents bold glyph overhangs on the right edge.
            let max_w_f = (lyrics_max_w as f32 - 10.0 * scale).max(160.0);

            let mut lyric_lines = Vec::with_capacity(lyrics.len());
            let mut cur_y = 0.0_f32;

            for line in lyrics {
                // Collect `(token, optional_word_idx)` from ELRC words when present, else whitespace split.
                let tokens: Vec<(&str, Option<usize>)> = if !line.words.is_empty() {
                    line.words
                        .iter()
                        .enumerate()
                        .filter_map(|(wi, w)| {
                            let t = w.text.trim();
                            (!t.is_empty()).then_some((t, Some(wi)))
                        })
                        .collect()
                } else {
                    line.text
                        .split_whitespace()
                        .map(|t| (t, None))
                        .collect()
                };

                let mut words_out = Vec::with_capacity(tokens.len());
                let mut cursor_x = 0.0_f32;
                let mut row_idx = 0usize;
                let mut paren_depth: usize = 0;

                for (tok, wi) in tokens {
                    let opens = tok.chars().filter(|&c| c == '(').count();
                    let closes = tok.chars().filter(|&c| c == ')').count();
                    let is_adlib =
                        paren_depth > 0 || (tok.starts_with('(') && tok.contains(')')) || opens > 0;
                    paren_depth = paren_depth.saturating_add(opens).saturating_sub(closes);

                    let (font, h_ss, y_adj, sp_w) = if is_adlib {
                        (f_adlib, adlib_h_ss, adlib_y_off, space_adlib)
                    } else {
                        (f_lyric, lyric_h_ss, 0.0, space_lyric)
                    };

                    // Split overlong single words by char boundary so fast rap lines never clip on the right.
                    let (tok_w_ss, _) = surf.measure_2x(font, tok);
                    let tok_w = tok_w_ss as f32 / SS_F;
                    if tok_w > max_w_f && tok.chars().count() > 2 {
                        let mut chunk = String::new();
                        for ch in tok.chars() {
                            chunk.push(ch);
                            let (cw_ss, _) = surf.measure_2x(font, &chunk);
                            if cw_ss as f32 / SS_F > max_w_f && chunk.chars().count() > 1 {
                                let last = chunk.pop().unwrap();
                                if let Some((sprite, adv_w)) =
                                    surf.render_word_alpha(font, &chunk, lyrics_max_w, h_ss)
                                {
                                    if cursor_x > 0.5 {
                                        row_idx += 1;
                                        cursor_x = 0.0;
                                    }
                                    words_out.push(PreRenderedWord {
                                        x: cursor_x,
                                        y: row_idx as f32 * row_pitch + y_adj,
                                        is_adlib,
                                        word_idx: wi,
                                        sprite,
                                    });
                                    row_idx += 1;
                                    cursor_x = 0.0;
                                    let _ = adv_w;
                                }
                                chunk.clear();
                                chunk.push(last);
                            }
                        }
                        if !chunk.is_empty()
                            && let Some((sprite, adv_w)) =
                                surf.render_word_alpha(font, &chunk, lyrics_max_w, h_ss)
                        {
                            if cursor_x > 0.5 && cursor_x + adv_w > max_w_f {
                                row_idx += 1;
                                cursor_x = 0.0;
                            }
                            words_out.push(PreRenderedWord {
                                x: cursor_x,
                                y: row_idx as f32 * row_pitch + y_adj,
                                is_adlib,
                                word_idx: wi,
                                sprite,
                            });
                            cursor_x += adv_w + sp_w;
                        }
                    } else if let Some((sprite, adv_w)) =
                        surf.render_word_alpha(font, tok, lyrics_max_w, h_ss)
                    {
                        if cursor_x > 0.5 && cursor_x + adv_w > max_w_f {
                            row_idx += 1;
                            cursor_x = 0.0;
                        }
                        words_out.push(PreRenderedWord {
                            x: cursor_x,
                            y: row_idx as f32 * row_pitch + y_adj,
                            is_adlib,
                            word_idx: wi,
                            sprite,
                        });
                        cursor_x += adv_w + sp_w;
                    }
                }

                let num_rows = (row_idx + 1).max(1);
                let block_h = num_rows as f32 * row_pitch;
                let top_y = cur_y;
                let center_y = top_y + block_h * 0.5;
                lyric_lines.push(PreRenderedLyricLine {
                    words: words_out,
                    height: block_h,
                    top_y,
                    center_y,
                });
                cur_y += block_h + line_gap;
            }

            DeleteObject(f_title as HGDIOBJ);
            DeleteObject(f_artist as HGDIOBJ);
            DeleteObject(f_lyric as HGDIOBJ);
            DeleteObject(f_adlib as HGDIOBJ);
            DeleteObject(f_time as HGDIOBJ);
            DeleteObject(f_brand as HGDIOBJ);

            SceneTextAssets {
                title: title_sp,
                artist: artist_sp,
                brand: brand_sp,
                digits,
                lyric_lines,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offline_snippet_audio_applies_fx_fade_and_fast_bypass() {
        let sr = 44_100u32;
        let frames = sr as usize * 2;
        let mut pcm = Vec::with_capacity(frames * 2);
        for i in 0..frames {
            let t = i as f32 / sr as f32;
            let s = (2.0 * std::f32::consts::PI * 60.0 * t).sin() * 0.6;
            pcm.push(s);
            pcm.push(s);
        }
        // Fast bypass path (no FX)
        let (sr_dry, pcm_dry, env_dry) =
            render_snippet_audio(&pcm, sr, false, &DspConfig::default()).unwrap();
        assert_eq!(sr_dry, sr);
        assert_eq!(pcm_dry.len(), frames * 2);
        assert!(env_dry.len() >= 115);
        assert!(pcm_dry[0].abs() < 0.01 && pcm_dry[pcm_dry.len() - 1].abs() < 0.01);

        // DSP path (with FX)
        let cfg = DspConfig {
            muffled_amount: 0.7,
            vinyl_amount: 0.4,
            ..Default::default()
        };
        let (out_sr, out_pcm, env_fx) = render_snippet_audio(&pcm, sr, true, &cfg).unwrap();
        assert_eq!(out_sr, sr);
        assert_eq!(out_pcm.len(), frames * 2);
        assert!(env_fx.len() >= 115);
        assert!(out_pcm[0].abs() < 0.01 && out_pcm[out_pcm.len() - 1].abs() < 0.01);
    }

    #[test]
    fn snippet_format_dimensions_match_spec() {
        assert_eq!(SnippetFormat::Vertical9x16.dimensions(), (1080, 1920));
        assert_eq!(SnippetFormat::Square1x1.dimensions(), (1080, 1080));
    }

    #[test]
    fn renders_karaoke_frames_smooth_scroll_adlibs_and_word_sync() {
        let sr = 44_100u32;
        let frames = sr as usize * 2;
        let mut pcm = Vec::with_capacity(frames * 2);
        for i in 0..frames {
            let t = i as f32 / sr as f32;
            let s = (2.0 * std::f32::consts::PI * 80.0 * t).sin() * 0.5;
            pcm.push(s);
            pcm.push(s);
        }
        let cover_w = 128u32;
        let cover_h = 128u32;
        let mut cover_bytes = Vec::with_capacity((cover_w * cover_h * 4) as usize);
        for y in 0..cover_h {
            for x in 0..cover_w {
                cover_bytes.push(((x * 2) % 255) as u8);
                cover_bytes.push(((y * 2) % 255) as u8);
                cover_bytes.push(190);
                cover_bytes.push(255);
            }
        }
        let lyrics = vec![
            SnippetLyricLine {
                start_ms: -2000,
                end_ms: 0,
                text: "Прошлая строка для контекста".into(),
                words: Vec::new(),
            },
            SnippetLyricLine {
                start_ms: 0,
                end_ms: 1000,
                text: "Тестовая строка (Фр-фр) прямо здесь".into(),
                words: vec![
                    SnippetLyricWord { start_ms: 0, end_ms: 300, text: "Тестовая".into() },
                    SnippetLyricWord { start_ms: 300, end_ms: 600, text: "строка".into() },
                    SnippetLyricWord { start_ms: 600, end_ms: 800, text: "(Фр-фр)".into() },
                    SnippetLyricWord { start_ms: 800, end_ms: 1000, text: "прямо".into() },
                    SnippetLyricWord { start_ms: 900, end_ms: 1000, text: "здесь".into() },
                ],
            },
            SnippetLyricLine {
                start_ms: 1000,
                end_ms: 2000,
                text: "Следующая строка (Ха-ха)".into(),
                words: Vec::new(),
            },
        ];

        let req = VideoExportRequest {
            output_path: std::env::temp_dir().join("nimbus-noop.mp4"),
            format: SnippetFormat::Vertical9x16,
            title: "Тестовый трек".into(),
            artist: "Nimbus Artist".into(),
            accent_rgb: [96, 132, 244],
            cover_rgba: Some((cover_w, cover_h, Arc::new(cover_bytes))),
            lyrics: lyrics.clone(),
            sample_rate: sr,
            stereo_pcm: pcm.clone(),
            apply_fx: false,
            dsp_config: DspConfig::default(),
            ffmpeg_path: PathBuf::new(),
            font_family: "Segoe UI".into(),
            font_blobs: Vec::new(),
        };

        let (w, h) = req.format.dimensions();
        let scene = PreRenderedScene::build(&req, w, h, &lyrics, 2.0);
        assert_eq!(scene.base_frame.len(), (w * h * 3) as usize);
        // Deep dark backdrop check: corners must not be bright/acid.
        assert!(scene.base_frame[0] < 90 && scene.base_frame[1] < 90 && scene.base_frame[2] < 100);

        let mut anim = KaraokeAnimState::new(&scene, &lyrics);
        let mut frame_buf = vec![0u8; (w as usize) * (h as usize) * 3];
        let mut prev_scroll_y = 0.0_f32;
        let mut saw_smooth_step = false;

        for f in 0..120u32 {
            let t_secs = f as f64 / VIDEO_FPS as f64;
            let t_ms = t_secs * 1000.0;
            anim.step(&scene, &lyrics, t_ms, f == 0);
            if f > 60 && f < 85 && (anim.scroll_y - prev_scroll_y).abs() > 0.2 {
                saw_smooth_step = true;
            }
            prev_scroll_y = anim.scroll_y;
            if f % 20 == 0 {
                render_frame(
                    &scene,
                    &anim,
                    &lyrics,
                    &mut frame_buf,
                    t_secs,
                    t_ms,
                    (t_secs / 2.0) as f32,
                );
            }
        }
        assert!(saw_smooth_step, "scroll spring must smoothly glide between lines");
        assert!(frame_buf.iter().any(|&b| b > 180), "crisp white active text should render");
        assert!(render_snippet_audio(&[0.0; 10], sr, true, &DspConfig::default()).is_err());
    }

    #[test]
    #[ignore = "Requires local ffmpeg in PATH; run with -- --ignored --nocapture to benchmark"]
    fn benchmark_15s_vertical_karaoke_export() {
        let Some(ffmpeg_path) = find_ffmpeg(None) else {
            eprintln!("ffmpeg not found, skipping benchmark");
            return;
        };
        let sr = 44_100u32;
        let secs = 15usize;
        let frames = sr as usize * secs;
        let mut pcm = Vec::with_capacity(frames * 2);
        for i in 0..frames {
            let t = i as f32 / sr as f32;
            let s = (2.0 * std::f32::consts::PI * 220.0 * t).sin() * 0.25;
            pcm.push(s);
            pcm.push(s);
        }
        let cover_w = 512u32;
        let cover_h = 512u32;
        let mut cover_bytes = Vec::with_capacity((cover_w * cover_h * 4) as usize);
        for y in 0..cover_h {
            for x in 0..cover_w {
                let r = ((x as f32 / cover_w as f32) * 190.0 + 30.0) as u8;
                let g = ((y as f32 / cover_h as f32) * 80.0 + 20.0) as u8;
                let b = (160.0 - (x as f32 / cover_w as f32) * 90.0) as u8;
                cover_bytes.extend_from_slice(&[r, g, b, 255]);
            }
        }
        let lyrics = vec![
            SnippetLyricLine {
                start_ms: -4200,
                end_ms: -1800,
                text: "Ночной город за стеклом молчит".into(),
                words: Vec::new(),
            },
            SnippetLyricLine {
                start_ms: -1800,
                end_ms: 0,
                text: "Неоновый свет на мокром асфальте (Е-е)".into(),
                words: Vec::new(),
            },
            SnippetLyricLine {
                start_ms: 0,
                end_ms: 2800,
                text: "Мы летим сквозь тишину на полной скорости (Фр-фр)".into(),
                words: Vec::new(),
            },
            SnippetLyricLine {
                start_ms: 2800,
                end_ms: 5600,
                text: "Каждый бит отражается в окнах высоток".into(),
                words: Vec::new(),
            },
            SnippetLyricLine {
                start_ms: 5600,
                end_ms: 8500,
                text: "Забирай этот момент пока горит рассвет (Ха-ха)".into(),
                words: Vec::new(),
            },
            SnippetLyricLine {
                start_ms: 8500,
                end_ms: 11800,
                text: "И пусть весь мир замрёт на эти пятнадцать секунд".into(),
                words: Vec::new(),
            },
            SnippetLyricLine {
                start_ms: 11800,
                end_ms: 15000,
                text: "Только музыка, тёмный экран и чистый звук".into(),
                words: Vec::new(),
            },
            SnippetLyricLine {
                start_ms: 15000,
                end_ms: 18200,
                text: "Уносимся дальше за горизонт (Оу-е)".into(),
                words: Vec::new(),
            },
            SnippetLyricLine {
                start_ms: 18200,
                end_ms: 21000,
                text: "Эхо остаётся в наушниках до утра".into(),
                words: Vec::new(),
            },
        ];

        let fonts_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../rc-app/assets/fonts");
        let font_blobs: Vec<Arc<Vec<u8>>> = [
            "GolosText-Regular.ttf",
            "GolosText-Medium.ttf",
            "GolosText-SemiBold.ttf",
            "GolosText-Bold.ttf",
        ]
        .into_iter()
        .filter_map(|name| std::fs::read(fonts_dir.join(name)).ok().map(Arc::new))
        .collect();
        let font_family = if font_blobs.is_empty() {
            "Segoe UI".into()
        } else {
            "Golos Text".into()
        };

        let out_path = std::env::temp_dir().join("nimbus-bench-15s.mp4");
        let req = VideoExportRequest {
            output_path: out_path.clone(),
            format: SnippetFormat::Vertical9x16,
            title: "Ночной Горизонт (feat. Shadow)".into(),
            artist: "Nimbus Collective".into(),
            accent_rgb: [124, 92, 246],
            cover_rgba: Some((cover_w, cover_h, Arc::new(cover_bytes))),
            lyrics,
            sample_rate: sr,
            stereo_pcm: pcm,
            apply_fx: false,
            dsp_config: DspConfig::default(),
            ffmpeg_path,
            font_family,
            font_blobs,
        };

        let t0 = std::time::Instant::now();
        let res = export_video_snippet(&req, Arc::new(AtomicBool::new(false)), |_| {}).unwrap();
        let elapsed = t0.elapsed();
        let meta = std::fs::metadata(&res).unwrap();
        eprintln!(
            "BENCH 15s 1080x1920@60fps: {:.2}s, output={} bytes, encoder={:?}",
            elapsed.as_secs_f64(),
            meta.len(),
            detect_best_encoder(&req.ffmpeg_path)
        );
        assert!(meta.len() > 100_000);
    }
}
