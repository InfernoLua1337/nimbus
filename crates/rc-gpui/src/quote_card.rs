//! Minimal frosted-glass Lyrics Quote Card generator (`1080px` wide PNG).
//! - Pure-Rust image synthesis using `image` + 2× supersampled Windows GDI (`Golos Text` loaded
//!   via `AddFontMemResourceEx` for razor-sharp Cyrillic & Latin typography, zero color fringing).
//! - Copies both registered `"PNG"` and bottom-up `CF_DIB` formats to the Windows clipboard so
//!   `Ctrl+V` works directly in Telegram, Discord, Slack, browsers, and image editors.
//! - Supports saving to disk via `rfd::FileDialog`.

use crate::assets::{GOLOS_BOLD, GOLOS_MEDIUM, GOLOS_REGULAR, GOLOS_SEMIBOLD};
use std::path::PathBuf;
use std::sync::Arc;

pub const CARD_WIDTH: u32 = 1080;
const CARD_MIN_HEIGHT: u32 = 1080;
const CARD_MAX_HEIGHT: u32 = 1350;

#[derive(Clone, Debug)]
pub struct QuoteCardRequest {
    pub title: String,
    pub artist: String,
    pub lines: Vec<String>,
    pub accent_rgb: [u8; 3],
    pub is_light: bool,
    pub cover_rgba: Option<(u32, u32, Arc<Vec<u8>>)>,
    /// Optional encoded image bytes (JPEG/PNG/WebP) decoded off-thread if `cover_rgba` is `None`.
    pub cover_bytes: Option<Vec<u8>>,
}

#[derive(Clone, Debug)]
pub struct RenderedQuoteCard {
    pub png_bytes: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// Renders a `1080px`-wide minimal glass quote card (height adapts to 1–4 selected lyric lines).
pub fn render_quote_card(req: &QuoteCardRequest) -> anyhow::Result<RenderedQuoteCard> {
    let clean_lines: Vec<String> = req
        .lines
        .iter()
        .map(|s| s.trim().replace('\n', " "))
        .filter(|s| !s.is_empty())
        .take(4)
        .collect();
    if clean_lines.is_empty() {
        anyhow::bail!("No lyric lines selected for quote card");
    }

    // Resolve cover art pixels (prefer pre-decoded RGBA, fallback to decoding raw bytes).
    let owned_cover: Option<(u32, u32, Vec<u8>)> = if req.cover_rgba.is_none() {
        req.cover_bytes.as_deref().and_then(|bytes| {
            let dec = image::load_from_memory(bytes).ok()?;
            let rgba = dec
                .resize_to_fill(256, 256, image::imageops::FilterType::CatmullRom)
                .to_rgba8();
            Some((rgba.width(), rgba.height(), rgba.into_raw()))
        })
    } else {
        None
    };
    let cover_ref: Option<(u32, u32, &[u8])> = if let Some((w, h, ref buf)) = req.cover_rgba {
        Some((w, h, buf.as_slice()))
    } else {
        owned_cover
            .as_ref()
            .map(|(w, h, buf)| (*w, *h, buf.as_slice()))
    };

    #[cfg(target_os = "windows")]
    let (width, height, rgba) = win_impl::render_card_rgba(
        req.title.trim(),
        req.artist.trim(),
        &clean_lines,
        req.accent_rgb,
        req.is_light,
        cover_ref,
    )?;

    #[cfg(not(target_os = "windows"))]
    let (width, height, rgba) = fallback_render_rgba(
        req.accent_rgb,
        req.is_light,
        cover_ref,
    );

    let img_buf = image::RgbaImage::from_raw(width, height, rgba.clone())
        .ok_or_else(|| anyhow::anyhow!("Invalid RGBA buffer size for quote card"))?;
    let mut png_bytes = Vec::with_capacity(256 * 1024);
    image::DynamicImage::ImageRgba8(img_buf)
        .write_to(&mut std::io::Cursor::new(&mut png_bytes), image::ImageFormat::Png)?;

    Ok(RenderedQuoteCard {
        png_bytes,
        width,
        height,
        rgba,
    })
}

/// Convenience helper returning only the encoded PNG bytes.
pub fn render_quote_card_png(req: &QuoteCardRequest) -> anyhow::Result<Vec<u8>> {
    Ok(render_quote_card(req)?.png_bytes)
}

/// Copies a rendered quote card to the Windows clipboard as both registered `"PNG"`
/// and bottom-up `CF_DIB` so `Ctrl+V` pastes seamlessly into Telegram, Discord, Slack, and editors.
pub fn copy_png_to_clipboard(card: &RenderedQuoteCard) -> anyhow::Result<()> {
    #[cfg(target_os = "windows")]
    {
        win_impl::copy_card_to_clipboard(card)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = card;
        anyhow::bail!("Image clipboard copy is currently supported on Windows only")
    }
}

/// Opens a native save dialog and writes the rendered PNG bytes to disk.
/// Returns `Ok(Some(path))` if saved, `Ok(None)` if the user cancelled.
pub fn save_png_dialog(default_name: &str, png_bytes: &[u8]) -> anyhow::Result<Option<PathBuf>> {
    let Some(path) = rfd::FileDialog::new()
        .set_file_name(default_name)
        .add_filter("PNG Image", &["png"])
        .save_file()
    else {
        return Ok(None);
    };
    let final_path = if path.extension().is_none() {
        path.with_extension("png")
    } else {
        path
    };
    std::fs::write(&final_path, png_bytes)?;
    Ok(Some(final_path))
}

/// Builds a clean filesystem-safe default filename such as `artist-title-quote.png`.
pub fn suggested_filename(artist: &str, title: &str) -> String {
    let sanitize = |s: &str| -> String {
        s.chars()
            .map(|c| {
                if c.is_alphanumeric() || c == '-' || c == '_' || c == ' ' {
                    c
                } else {
                    ' '
                }
            })
            .collect::<String>()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join("-")
    };
    let a = sanitize(artist);
    let t = sanitize(title);
    let mut base = match (a.is_empty(), t.is_empty()) {
        (false, false) => format!("{a}-{t}-quote"),
        (true, false) => format!("{t}-quote"),
        (false, true) => format!("{a}-quote"),
        (true, true) => "nimbus-quote".to_string(),
    };
    if base.chars().count() > 64 {
        base = base.chars().take(64).collect();
    }
    format!("{base}.png")
}

// ---------------------------------------------------------------------------
// Shared SDF & color blending helpers
// ---------------------------------------------------------------------------

#[inline]
fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

#[inline]
fn lerp_rgb_f(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    [lerp(a[0], b[0], t), lerp(a[1], b[1], t), lerp(a[2], b[2], t)]
}

#[inline]
fn mix_u8(a: [u8; 3], b: [u8; 3], t: f32) -> [u8; 3] {
    let t = t.clamp(0.0, 1.0);
    [
        lerp(a[0] as f32, b[0] as f32, t).round().clamp(0.0, 255.0) as u8,
        lerp(a[1] as f32, b[1] as f32, t).round().clamp(0.0, 255.0) as u8,
        lerp(a[2] as f32, b[2] as f32, t).round().clamp(0.0, 255.0) as u8,
    ]
}

#[inline]
fn sd_rounded_box(px: f32, py: f32, w: f32, h: f32, r: f32) -> f32 {
    let r = r.min(h * 0.5).min(w * 0.5).max(0.0);
    let qx = (px - w * 0.5).abs() - (w * 0.5 - r);
    let qy = (py - h * 0.5).abs() - (h * 0.5 - r);
    let ox = qx.max(0.0);
    let oy = qy.max(0.0);
    (ox * ox + oy * oy).sqrt() + qx.max(qy).min(0.0) - r
}

#[inline]
fn blend_rgba(dst: &mut [u8], sr: u8, sg: u8, sb: u8, sa: f32) {
    if sa <= 0.002 {
        return;
    }
    let inv = 1.0 - sa;
    dst[0] = (sr as f32 * sa + dst[0] as f32 * inv).round().clamp(0.0, 255.0) as u8;
    dst[1] = (sg as f32 * sa + dst[1] as f32 * inv).round().clamp(0.0, 255.0) as u8;
    dst[2] = (sb as f32 * sa + dst[2] as f32 * inv).round().clamp(0.0, 255.0) as u8;
    dst[3] = 255;
}

/// Fast deterministic hash for subtle 1-LSB gradient dithering (eliminates banding).
#[inline]
fn dither_noise(x: u32, y: u32) -> f32 {
    let mut h = x.wrapping_mul(374_761_393).wrapping_add(y.wrapping_mul(668_265_263));
    h = (h ^ (h >> 13)).wrapping_mul(1_274_126_177);
    h ^= h >> 16;
    (h & 0xFF) as f32 / 255.0 - 0.5
}

fn fill_background_gradient(
    buf: &mut [u8],
    w: u32,
    h: u32,
    accent_rgb: [u8; 3],
    is_light: bool,
) {
    let wf = w.max(1) as f32;
    let hf = h.max(1) as f32;
    let acc_f = [accent_rgb[0] as f32, accent_rgb[1] as f32, accent_rgb[2] as f32];

    let (top_left, bot_right, bloom_a, bloom_b) = if is_light {
        (
            lerp_rgb_f([238.0, 241.0, 248.0], acc_f, 0.24),
            lerp_rgb_f([224.0, 229.0, 240.0], acc_f, 0.14),
            lerp_rgb_f(acc_f, [255.0, 255.0, 255.0], 0.26),
            lerp_rgb_f(acc_f, [186.0, 198.0, 226.0], 0.45),
        )
    } else {
        (
            lerp_rgb_f([16.0, 18.0, 26.0], acc_f, 0.34),
            lerp_rgb_f([8.0, 9.0, 14.0], acc_f, 0.12),
            lerp_rgb_f(acc_f, [255.0, 255.0, 255.0], 0.14),
            lerp_rgb_f(acc_f, [120.0, 138.0, 190.0], 0.38),
        )
    };

    for y in 0..h {
        let ny = y as f32 / hf;
        for x in 0..w {
            let nx = x as f32 / wf;
            let diag = (nx * 0.45 + ny * 0.55).clamp(0.0, 1.0);
            let mut rgb = lerp_rgb_f(top_left, bot_right, diag);

            // Soft top-left ambient accent bloom
            let d1x = nx - 0.18;
            let d1y = ny - 0.16;
            let g1 = (-(d1x * d1x + d1y * d1y) / 0.28).exp() * if is_light { 0.24 } else { 0.34 };
            rgb = lerp_rgb_f(rgb, bloom_a, g1);

            // Soft bottom-right balancing bloom
            let d2x = nx - 0.88;
            let d2y = ny - 0.84;
            let g2 = (-(d2x * d2x + d2y * d2y) / 0.32).exp() * if is_light { 0.16 } else { 0.22 };
            rgb = lerp_rgb_f(rgb, bloom_b, g2);

            // Subtle edge vignette for depth
            let vx = (nx - 0.5) * 2.0;
            let vy = (ny - 0.5) * 2.0;
            let vig = (vx * vx + vy * vy).clamp(0.0, 2.0) * if is_light { 0.03 } else { 0.16 };
            rgb = [
                rgb[0] * (1.0 - vig),
                rgb[1] * (1.0 - vig),
                rgb[2] * (1.0 - vig),
            ];

            let n = dither_noise(x, y) * 1.1;
            let i = ((y * w + x) * 4) as usize;
            buf[i] = (rgb[0] + n).round().clamp(0.0, 255.0) as u8;
            buf[i + 1] = (rgb[1] + n).round().clamp(0.0, 255.0) as u8;
            buf[i + 2] = (rgb[2] + n).round().clamp(0.0, 255.0) as u8;
            buf[i + 3] = 255;
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn fill_rounded_rect(
    buf: &mut [u8],
    stride: usize,
    x0: f32,
    y0: f32,
    w: f32,
    h: f32,
    r: f32,
    rgb: [u8; 3],
    alpha: f32,
) {
    if alpha <= 0.002 || w <= 0.0 || h <= 0.0 {
        return;
    }
    let max_y = buf.len() / (stride * 4);
    let ix0 = (x0 - 1.5).floor().max(0.0) as usize;
    let iy0 = (y0 - 1.5).floor().max(0.0) as usize;
    let ix1 = (x0 + w + 1.5).ceil().min(stride as f32) as usize;
    let iy1 = (y0 + h + 1.5).ceil().min(max_y as f32) as usize;
    for y in iy0..iy1 {
        let py = y as f32 + 0.5 - y0;
        for x in ix0..ix1 {
            let d = sd_rounded_box(x as f32 + 0.5 - x0, py, w, h, r);
            let cov = (0.5 - d).clamp(0.0, 1.0) * alpha;
            if cov > 0.002 {
                let i = (y * stride + x) * 4;
                blend_rgba(&mut buf[i..i + 4], rgb[0], rgb[1], rgb[2], cov);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn stroke_rounded_rect(
    buf: &mut [u8],
    stride: usize,
    x0: f32,
    y0: f32,
    w: f32,
    h: f32,
    r: f32,
    thickness: f32,
    rgb: [u8; 3],
    alpha: f32,
) {
    if alpha <= 0.002 || w <= 0.0 || h <= 0.0 {
        return;
    }
    let max_y = buf.len() / (stride * 4);
    let half = thickness * 0.5;
    let ix0 = (x0 - thickness - 2.0).floor().max(0.0) as usize;
    let iy0 = (y0 - thickness - 2.0).floor().max(0.0) as usize;
    let ix1 = (x0 + w + thickness + 2.0).ceil().min(stride as f32) as usize;
    let iy1 = (y0 + h + thickness + 2.0).ceil().min(max_y as f32) as usize;
    for y in iy0..iy1 {
        let py = y as f32 + 0.5 - y0;
        for x in ix0..ix1 {
            let d = sd_rounded_box(x as f32 + 0.5 - x0, py, w, h, r);
            let ring = (d + half).abs() - half;
            let cov = (0.5 - ring).clamp(0.0, 1.0) * alpha;
            if cov > 0.002 {
                let i = (y * stride + x) * 4;
                blend_rgba(&mut buf[i..i + 4], rgb[0], rgb[1], rgb[2], cov);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_glass_card(
    buf: &mut [u8],
    stride: usize,
    x0: f32,
    y0: f32,
    w: f32,
    h: f32,
    r: f32,
    accent_rgb: [u8; 3],
    is_light: bool,
) {
    let max_y = buf.len() / (stride * 4);
    let pad = 68.0_f32;
    let ix0 = (x0 - pad).floor().max(0.0) as usize;
    let iy0 = (y0 - pad * 0.7).floor().max(0.0) as usize;
    let ix1 = (x0 + w + pad).ceil().min(stride as f32) as usize;
    let iy1 = (y0 + h + pad * 1.2).ceil().min(max_y as f32) as usize;

    let inv_h = 1.0 / h.max(1.0);
    let sh_amb_sig = 32.0_f32;
    let inv_amb2 = 1.0 / (2.0 * sh_amb_sig * sh_amb_sig);
    let sh_cnt_sig = 10.0_f32;
    let inv_cnt2 = 1.0 / (2.0 * sh_cnt_sig * sh_cnt_sig);
    let sh_rgb = if is_light { [15u8, 23, 42] } else { [0, 0, 0] };
    let sh_amb_a = if is_light { 0.14 } else { 0.44 };
    let sh_cnt_a = if is_light { 0.08 } else { 0.28 };

    let body_rgb = if is_light {
        mix_u8([255, 255, 255], accent_rgb, 0.04)
    } else {
        mix_u8([20, 22, 32], accent_rgb, 0.08)
    };
    let body_a = if is_light { 0.68 } else { 0.50 };
    let rim_w = 1.6_f32;

    for y in iy0..iy1 {
        let py = y as f32 + 0.5 - y0;
        let ty = (py * inv_h).clamp(0.0, 1.0);
        for x in ix0..ix1 {
            let px = x as f32 + 0.5 - x0;
            let d = sd_rounded_box(px, py, w, h, r);
            let i = (y * stride + x) * 4;

            if d > -1.0 {
                let d_amb = sd_rounded_box(px, py - 24.0, w, h, r).max(0.0);
                let d_cnt = sd_rounded_box(px, py - 6.0, w, h, r).max(0.0);
                let a_amb = (-d_amb * d_amb * inv_amb2).exp() * sh_amb_a;
                let a_cnt = (-d_cnt * d_cnt * inv_cnt2).exp() * sh_cnt_a;
                let sa = (a_amb + a_cnt - a_amb * a_cnt).clamp(0.0, 0.72);
                if sa > 0.002 {
                    blend_rgba(&mut buf[i..i + 4], sh_rgb[0], sh_rgb[1], sh_rgb[2], sa);
                }
            }

            let cov = (0.5 - d).clamp(0.0, 1.0);
            if cov <= 0.002 {
                continue;
            }
            blend_rgba(&mut buf[i..i + 4], body_rgb[0], body_rgb[1], body_rgb[2], body_a * cov);

            // Delicate top-down glass sheen (pure neutral white tint)
            let sheen = (1.0 - ty).powi(2) * if is_light { 0.24 } else { 0.085 } * cov;
            if sheen > 0.002 {
                blend_rgba(&mut buf[i..i + 4], 255, 255, 255, sheen);
            }

            // Directional 1.6px specular rim
            if d >= -rim_w - 0.6 && d <= 0.6 {
                let center = d + rim_w * 0.5;
                let rc = (0.5 - (center.abs() - rim_w * 0.5)).clamp(0.0, 1.0) * cov;
                if rc > 0.002 {
                    let tx = (px / w.max(1.0)).clamp(0.0, 1.0);
                    let spec = ((1.0 - ty) * 0.65 + (1.0 - tx) * 0.35).clamp(0.0, 1.0);
                    if is_light {
                        // Crisp white top highlight + gentle dark bottom edge
                        let w_a = (0.28 + spec * 0.42) * rc;
                        blend_rgba(&mut buf[i..i + 4], 255, 255, 255, w_a);
                        let b_a = (0.04 + (1.0 - spec) * 0.06) * rc;
                        blend_rgba(&mut buf[i..i + 4], 15, 23, 42, b_a);
                    } else {
                        let w_a = (0.075 + spec * 0.16) * rc;
                        blend_rgba(&mut buf[i..i + 4], 255, 255, 255, w_a);
                    }
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_cover_art(
    buf: &mut [u8],
    stride: usize,
    dx: f32,
    dy: f32,
    size: f32,
    radius: f32,
    accent_rgb: [u8; 3],
    is_light: bool,
    cover: Option<(u32, u32, &[u8])>,
) {
    // Contact shadow under cover thumbnail
    fill_rounded_rect(
        buf,
        stride,
        dx,
        dy + 8.0,
        size,
        size,
        radius,
        if is_light { [15, 23, 42] } else { [0, 0, 0] },
        if is_light { 0.14 } else { 0.38 },
    );

    let max_y = buf.len() / (stride * 4);
    let ix0 = (dx - 1.5).floor().max(0.0) as usize;
    let iy0 = (dy - 1.5).floor().max(0.0) as usize;
    let ix1 = (dx + size + 1.5).ceil().min(stride as f32) as usize;
    let iy1 = (dy + size + 1.5).ceil().min(max_y as f32) as usize;

    if let Some((cw, ch, rgba)) = cover
        && cw > 0
        && ch > 0
        && rgba.len() >= (cw as usize * ch as usize * 4)
    {
        let cw_f = (cw - 1) as f32;
        let ch_f = (ch - 1) as f32;
        let cw_u = cw as usize;
        let ch_u = ch as usize;
        let inv_sz = 1.0 / size.max(1.0);
        for y in iy0..iy1 {
            let ly = y as f32 + 0.5 - dy;
            let v = (ly * inv_sz * ch_f).clamp(0.0, ch_f);
            let y0 = v.floor() as usize;
            let y1 = (y0 + 1).min(ch_u - 1);
            let fy = v - y0 as f32;
            for x in ix0..ix1 {
                let lx = x as f32 + 0.5 - dx;
                let d = sd_rounded_box(lx, ly, size, size, radius);
                let cov = (0.5 - d).clamp(0.0, 1.0);
                if cov <= 0.002 {
                    continue;
                }
                let u = (lx * inv_sz * cw_f).clamp(0.0, cw_f);
                let x0 = u.floor() as usize;
                let x1 = (x0 + 1).min(cw_u - 1);
                let fx = u - x0 as f32;

                let i00 = (y0 * cw_u + x0) * 4;
                let i10 = (y0 * cw_u + x1) * 4;
                let i01 = (y1 * cw_u + x0) * 4;
                let i11 = (y1 * cw_u + x1) * 4;

                let w00 = (1.0 - fx) * (1.0 - fy);
                let w10 = fx * (1.0 - fy);
                let w01 = (1.0 - fx) * fy;
                let w11 = fx * fy;

                let r = rgba[i00] as f32 * w00
                    + rgba[i10] as f32 * w10
                    + rgba[i01] as f32 * w01
                    + rgba[i11] as f32 * w11;
                let g = rgba[i00 + 1] as f32 * w00
                    + rgba[i10 + 1] as f32 * w10
                    + rgba[i01 + 1] as f32 * w01
                    + rgba[i11 + 1] as f32 * w11;
                let b = rgba[i00 + 2] as f32 * w00
                    + rgba[i10 + 2] as f32 * w10
                    + rgba[i01 + 2] as f32 * w01
                    + rgba[i11 + 2] as f32 * w11;

                let di = (y * stride + x) * 4;
                blend_rgba(&mut buf[di..di + 4], r as u8, g as u8, b as u8, cov);
            }
        }
    } else {
        // Minimal neutral glass placeholder with subtle equalizer mark
        let bg = if is_light { [15, 23, 42] } else { [255, 255, 255] };
        fill_rounded_rect(buf, stride, dx, dy, size, size, radius, bg, 0.10);
        let mcx = dx + size * 0.5;
        let mcy = dy + size * 0.5;
        let bw = size * 0.08;
        let gap = bw * 1.1;
        for (k, hf) in [0.26f32, 0.48, 0.34].iter().enumerate() {
            let bh = size * hf;
            let bx = mcx + (k as f32 - 1.0) * (bw + gap) - bw * 0.5;
            fill_rounded_rect(buf, stride, bx, mcy - bh * 0.5, bw, bh, bw * 0.5, accent_rgb, 0.85);
        }
    }

    // Subtle hairline rim so dark covers separate crisply from dark glass
    let rim_rgb = if is_light { [15, 23, 42] } else { [255, 255, 255] };
    stroke_rounded_rect(
        buf,
        stride,
        dx,
        dy,
        size,
        size,
        radius,
        1.4,
        rim_rgb,
        if is_light { 0.08 } else { 0.16 },
    );
}

/// Renders the delicate monochrome Nimbus cloud + halo mark via smooth SDF geometry.
fn draw_nimbus_mark(
    buf: &mut [u8],
    stride: usize,
    x0: f32,
    y0: f32,
    mark_w: f32,
    rgb: [u8; 3],
    alpha: f32,
) {
    let scale = mark_w / 64.0;
    let mark_h = 44.0 * scale;
    let max_y = buf.len() / (stride * 4);
    let ix0 = (x0 - 2.0).floor().max(0.0) as usize;
    let iy0 = (y0 - 2.0).floor().max(0.0) as usize;
    let ix1 = (x0 + mark_w + 2.0).ceil().min(stride as f32) as usize;
    let iy1 = (y0 + mark_h + 2.0).ceil().min(max_y as f32) as usize;

    // Cloud base pill + two soft domes + subtle tilted halo arc above
    let inv_s = 1.0 / scale.max(0.001);
    let ang = -0.19_f32;
    let cos_a = ang.cos();
    let sin_a = ang.sin();

    for y in iy0..iy1 {
        let vy = (y as f32 + 0.5 - y0) * inv_s;
        for x in ix0..ix1 {
            let vx = (x as f32 + 0.5 - x0) * inv_s;

            // Cloud body (normalized in 64x44 viewBox)
            let d_base = sd_rounded_box(vx - 11.0, vy - 24.5, 42.0, 15.5, 7.75);
            let d_c1 = ((vx - 26.5) * (vx - 26.5) + (vy - 25.5) * (vy - 25.5)).sqrt() - 10.6;
            let d_c2 = ((vx - 40.5) * (vx - 40.5) + (vy - 24.5) * (vy - 24.5)).sqrt() - 11.4;
            let d_cloud = d_base.min(d_c1).min(d_c2);

            // Delicate tilted halo arc above the cloud
            let hx = vx - 31.8;
            let hy = vy - 12.2;
            let rx = hx * cos_a - hy * sin_a;
            let ry = hx * sin_a + hy * cos_a;
            let er = ((rx / 21.8).powi(2) + (ry / 4.2).powi(2)).sqrt();
            let d_halo_full = (er - 1.0) * 4.2;
            // Only keep upper crescent of halo arc
            let d_halo = if ry < 0.8 {
                d_halo_full.abs() - 1.35
            } else {
                99.0
            };

            let cov_cloud = (0.5 - d_cloud * scale).clamp(0.0, 1.0);
            let cov_halo = (0.5 - d_halo * scale).clamp(0.0, 1.0) * 0.86;
            let cov = cov_cloud.max(cov_halo) * alpha;
            if cov > 0.004 {
                let i = (y * stride + x) * 4;
                blend_rgba(&mut buf[i..i + 4], rgb[0], rgb[1], rgb[2], cov);
            }
        }
    }
}

#[cfg(not(target_os = "windows"))]
fn fallback_render_rgba(
    accent_rgb: [u8; 3],
    is_light: bool,
    cover: Option<(u32, u32, &[u8])>,
) -> (u32, u32, Vec<u8>) {
    let w = CARD_WIDTH;
    let h = CARD_MIN_HEIGHT;
    let mut buf = vec![0u8; (w * h * 4) as usize];
    fill_background_gradient(&mut buf, w, h, accent_rgb, is_light);
    draw_glass_card(&mut buf, w as usize, 76.0, 76.0, (w - 152) as f32, (h - 152) as f32, 36.0, accent_rgb, is_light);
    draw_cover_art(&mut buf, w as usize, 140.0, 140.0, 112.0, 20.0, accent_rgb, is_light, cover);
    draw_nimbus_mark(&mut buf, w as usize, (w - 196) as f32, (h - 168) as f32, 46.0, if is_light { [15, 23, 42] } else { [255, 255, 255] }, 0.45);
    (w, h, buf)
}

// ---------------------------------------------------------------------------
// Windows GDI 2× supersampled text renderer + PNG/CF_DIB clipboard writer
// ---------------------------------------------------------------------------

#[cfg(target_os = "windows")]
mod win_impl {
    use super::*;
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::{COLORREF, GlobalFree, HANDLE, RECT, SIZE};
    use windows_sys::Win32::Graphics::Gdi::{
        AddFontMemResourceEx, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CLEARTYPE_NATURAL_QUALITY,
        CreateCompatibleDC, CreateDIBSection, CreateFontW, DIB_RGB_COLORS, DT_END_ELLIPSIS,
        DT_LEFT, DT_NOPREFIX, DT_RIGHT, DT_SINGLELINE, DT_VCENTER, DeleteDC, DeleteObject,
        DrawTextW, FW_BOLD, FW_MEDIUM, FW_SEMIBOLD, GetDC, GetTextExtentPoint32W, HDC, HFONT,
        HGDIOBJ, ReleaseDC, RemoveFontMemResourceEx, SelectObject, SetBkColor, SetBkMode,
        SetTextColor, TRANSPARENT,
    };
    use windows_sys::Win32::System::Memory::{
        GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock,
    };

    const CF_DIB: u32 = 8;

    unsafe extern "system" {
        fn OpenClipboard(hwnd_new_owner: *mut core::ffi::c_void) -> i32;
        fn CloseClipboard() -> i32;
        fn EmptyClipboard() -> i32;
        fn SetClipboardData(
            u_format: u32,
            h_mem: *mut core::ffi::c_void,
        ) -> *mut core::ffi::c_void;
        fn RegisterClipboardFormatW(lpsz_format: *const u16) -> u32;
    }

    fn to_wide(s: &str) -> Vec<u16> {
        OsStr::new(s).encode_wide().chain(Some(0)).collect()
    }

    struct LoadedFonts {
        handles: Vec<HANDLE>,
        family: String,
    }

    impl LoadedFonts {
        unsafe fn register_bundled() -> Self {
            let mut handles = Vec::with_capacity(4);
            for bytes in [GOLOS_REGULAR, GOLOS_MEDIUM, GOLOS_SEMIBOLD, GOLOS_BOLD] {
                let mut count: u32 = 0;
                let h = unsafe {
                    AddFontMemResourceEx(
                        bytes.as_ptr() as *const core::ffi::c_void,
                        bytes.len() as u32,
                        std::ptr::null(),
                        core::ptr::addr_of_mut!(count),
                    )
                };
                if !h.is_null() {
                    handles.push(h);
                }
            }
            let family = if !handles.is_empty() {
                "Golos Text".to_string()
            } else {
                "Segoe UI Variable Display".to_string()
            };
            Self { handles, family }
        }
    }

    impl Drop for LoadedFonts {
        fn drop(&mut self) {
            for h in self.handles.drain(..) {
                unsafe {
                    RemoveFontMemResourceEx(h);
                }
            }
        }
    }

    struct TextScratch {
        dc: HDC,
        hbm: HGDIOBJ,
        old_bm: HGDIOBJ,
        bits: *mut u8,
        w: i32, // 2× width
        h: i32, // 2× height
    }

    impl TextScratch {
        unsafe fn new(max_logical_w: i32, max_logical_h: i32) -> Option<Self> {
            unsafe {
                let screen = GetDC(std::ptr::null_mut());
                let dc = CreateCompatibleDC(screen);
                if !screen.is_null() {
                    ReleaseDC(std::ptr::null_mut(), screen);
                }
                if dc.is_null() {
                    return None;
                }
                let w = (max_logical_w * 2).max(64);
                let h = (max_logical_h * 2).max(64);
                let mut bi: BITMAPINFO = std::mem::zeroed();
                bi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
                bi.bmiHeader.biWidth = w;
                bi.bmiHeader.biHeight = -h;
                bi.bmiHeader.biPlanes = 1;
                bi.bmiHeader.biBitCount = 32;
                bi.bmiHeader.biCompression = BI_RGB;
                let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
                let hbm =
                    CreateDIBSection(dc, &bi, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0);
                if hbm.is_null() || bits.is_null() {
                    if !hbm.is_null() {
                        DeleteObject(hbm);
                    }
                    DeleteDC(dc);
                    return None;
                }
                let old_bm = SelectObject(dc, hbm);
                SetBkMode(dc, TRANSPARENT as i32);
                SetBkColor(dc, COLORREF::from(0u32));
                SetTextColor(dc, 0x00FF_FFFF);
                Some(Self {
                    dc,
                    hbm,
                    old_bm,
                    bits: bits as *mut u8,
                    w,
                    h,
                })
            }
        }

        unsafe fn make_font(family: &str, logical_px: f32, weight: u32) -> HFONT {
            let fname = to_wide(family);
            let h_px = -((logical_px * 2.0).round() as i32).max(12);
            unsafe {
                CreateFontW(
                    h_px,
                    0,
                    0,
                    0,
                    weight as i32,
                    0,
                    0,
                    0,
                    1, // DEFAULT_CHARSET
                    0,
                    0,
                    CLEARTYPE_NATURAL_QUALITY,
                    0,
                    fname.as_ptr(),
                )
            }
        }

        unsafe fn measure_width(&self, font: HFONT, text: &str) -> f32 {
            if text.is_empty() {
                return 0.0;
            }
            let wtxt = to_wide(text);
            let mut sz = SIZE { cx: 0, cy: 0 };
            unsafe {
                let old_f = SelectObject(self.dc, font as HGDIOBJ);
                GetTextExtentPoint32W(
                    self.dc,
                    wtxt.as_ptr(),
                    (wtxt.len() - 1) as i32,
                    &mut sz,
                );
                SelectObject(self.dc, old_f);
            }
            sz.cx as f32 * 0.5
        }

        unsafe fn wrap_line(&self, font: HFONT, line: &str, max_w: f32) -> Vec<String> {
            let words: Vec<&str> = line.split_whitespace().collect();
            if words.is_empty() {
                return Vec::new();
            }
            let mut out = Vec::new();
            let mut cur = String::new();
            for word in words {
                let candidate = if cur.is_empty() {
                    word.to_string()
                } else {
                    format!("{cur} {word}")
                };
                if !cur.is_empty() && unsafe { self.measure_width(font, &candidate) } > max_w {
                    out.push(std::mem::take(&mut cur));
                    cur.push_str(word);
                } else {
                    cur = candidate;
                }
            }
            if !cur.is_empty() {
                out.push(cur);
            }
            out
        }

        #[allow(clippy::too_many_arguments)]
        unsafe fn draw(
            &self,
            dst: &mut [u8],
            stride: usize,
            x: f32,
            y: f32,
            w: f32,
            h: f32,
            text: &str,
            font: HFONT,
            rgb: [u8; 3],
            alpha: f32,
            align_right: bool,
            on_light_bg: bool,
        ) {
            if alpha <= 0.006 || text.is_empty() {
                return;
            }
            let out_w = (w.round() as i32).min(self.w / 2);
            let out_h = (h.round() as i32).min(self.h / 2);
            if out_w <= 2 || out_h <= 2 {
                return;
            }
            let sw = out_w * 2;
            let sh = out_h * 2;
            let dx0 = x.round() as isize;
            let dy0 = y.round() as isize;

            unsafe {
                let row_bytes = (self.w as usize) * 4;
                let slice =
                    std::slice::from_raw_parts_mut(self.bits, row_bytes * self.h as usize);
                slice[..(sh as usize * row_bytes)].fill(0);

                let old_f = SelectObject(self.dc, font as HGDIOBJ);
                let mut rc = RECT {
                    left: 0,
                    top: 0,
                    right: sw,
                    bottom: sh,
                };
                let mut wtxt = to_wide(text);
                let flags = (if align_right { DT_RIGHT } else { DT_LEFT })
                    | DT_VCENTER
                    | DT_SINGLELINE
                    | DT_END_ELLIPSIS
                    | DT_NOPREFIX;
                DrawTextW(
                    self.dc,
                    wtxt.as_mut_ptr(),
                    (wtxt.len() - 1) as i32,
                    &mut rc,
                    flags,
                );
                SelectObject(self.dc, old_f);

                // Calibrate stem density to match DirectWrite rendering.
                let gamma = if on_light_bg { 0.94f32 } else { 1.18f32 };
                let max_dy = dst.len() / (stride * 4);
                let self_w_u = self.w as usize;

                for oy in 0..out_h as usize {
                    let dy = dy0 + oy as isize;
                    if dy < 0 || dy as usize >= max_dy {
                        continue;
                    }
                    let sy0 = oy * 2;
                    let sy1 = sy0 + 1;
                    let row0 = sy0 * self_w_u;
                    let row1 = sy1 * self_w_u;
                    for ox in 0..out_w as usize {
                        let dx = dx0 + ox as isize;
                        if dx < 0 || dx as usize >= stride {
                            continue;
                        }
                        let sx0 = ox * 2;
                        let sx1 = sx0 + 1;
                        let p00 = (row0 + sx0) * 4;
                        let p10 = (row0 + sx1) * 4;
                        let p01 = (row1 + sx0) * 4;
                        let p11 = (row1 + sx1) * 4;

                        let sum = slice[p00] as u32
                            + slice[p00 + 1] as u32
                            + slice[p00 + 2] as u32
                            + slice[p10] as u32
                            + slice[p10 + 1] as u32
                            + slice[p10 + 2] as u32
                            + slice[p01] as u32
                            + slice[p01 + 1] as u32
                            + slice[p01 + 2] as u32
                            + slice[p11] as u32
                            + slice[p11 + 1] as u32
                            + slice[p11 + 2] as u32;
                        if sum == 0 {
                            continue;
                        }
                        let raw = sum as f32 / (12.0 * 255.0);
                        let cov = raw.powf(gamma) * alpha;
                        if cov > 0.006 {
                            let di = (dy as usize * stride + dx as usize) * 4;
                            blend_rgba(&mut dst[di..di + 4], rgb[0], rgb[1], rgb[2], cov);
                        }
                    }
                }
            }
        }
    }

    impl Drop for TextScratch {
        fn drop(&mut self) {
            unsafe {
                SelectObject(self.dc, self.old_bm);
                DeleteObject(self.hbm);
                DeleteDC(self.dc);
            }
        }
    }

    pub fn render_card_rgba(
        title: &str,
        artist: &str,
        lines: &[String],
        accent_rgb: [u8; 3],
        is_light: bool,
        cover: Option<(u32, u32, &[u8])>,
    ) -> anyhow::Result<(u32, u32, Vec<u8>)> {
        let w = CARD_WIDTH;
        let outer_pad = 72.0_f32;
        let card_x = outer_pad;
        let card_w = w as f32 - outer_pad * 2.0; // 936
        let inner_pad_x = 64.0_f32;
        let inner_pad_top = 60.0_f32;
        let inner_pad_bot = 52.0_f32;
        let content_x = card_x + inner_pad_x;
        let content_w = card_w - inner_pad_x * 2.0; // 808

        let cover_sz = 108.0_f32;
        let header_h = cover_sz;
        let footer_h = 44.0_f32;

        unsafe {
            let fonts = LoadedFonts::register_bundled();
            let scratch = TextScratch::new(content_w.ceil() as i32 + 16, 160)
                .ok_or_else(|| anyhow::anyhow!("Failed to create GDI scratch surface"))?;

            // Pick harmonious lyric font size based on total character count / line count
            let total_chars: usize = lines.iter().map(|s| s.chars().count()).sum();
            let lyric_px: f32 = if lines.len() <= 2 && total_chars <= 70 {
                58.0
            } else if lines.len() <= 3 && total_chars <= 135 {
                52.0
            } else {
                46.0
            };

            let f_title = TextScratch::make_font(&fonts.family, 34.0, FW_SEMIBOLD);
            let f_artist = TextScratch::make_font(&fonts.family, 25.0, FW_MEDIUM);
            let f_lyric = TextScratch::make_font(&fonts.family, lyric_px, FW_BOLD);
            let f_brand = TextScratch::make_font(&fonts.family, 22.0, FW_SEMIBOLD);
            let f_quote_glyph = TextScratch::make_font(&fonts.family, 88.0, FW_BOLD);

            // Wrap each selected stanza line cleanly on word boundaries
            let mut wrapped: Vec<Vec<String>> = Vec::with_capacity(lines.len());
            let mut total_visual_lines = 0usize;
            for ln in lines {
                let wl = scratch.wrap_line(f_lyric, ln, content_w);
                total_visual_lines += wl.len();
                wrapped.push(wl);
            }
            let stanza_gap = 18.0_f32;
            let visual_lh = (lyric_px * 1.32).round();
            let quote_block_h = total_visual_lines as f32 * visual_lh
                + wrapped.len().saturating_sub(1) as f32 * stanza_gap;

            // Adaptive vertical height centered with generous breathing room
            let divider_space = 44.0 + 1.0 + 44.0;
            let footer_gap = 48.0;
            let min_inner = inner_pad_top + header_h + divider_space + quote_block_h + footer_gap + footer_h + inner_pad_bot;
            let desired_card_h = min_inner.max((CARD_MIN_HEIGHT as f32) - outer_pad * 2.0);
            let h = ((desired_card_h + outer_pad * 2.0).round() as u32)
                .clamp(CARD_MIN_HEIGHT, CARD_MAX_HEIGHT + 160);
            let card_y = outer_pad;
            let card_h = h as f32 - outer_pad * 2.0;

            let mut buf = vec![0u8; (w as usize) * (h as usize) * 4];
            fill_background_gradient(&mut buf, w, h, accent_rgb, is_light);
            draw_glass_card(
                &mut buf,
                w as usize,
                card_x,
                card_y,
                card_w,
                card_h,
                38.0,
                accent_rgb,
                is_light,
            );

            // Text palette (pure neutral inks for effortless legibility on any cover)
            let ink_primary = if is_light {
                [16u8, 20, 32]
            } else {
                [246u8, 248, 252]
            };
            let ink_secondary = if is_light {
                [66u8, 76, 98]
            } else {
                [192u8, 200, 218]
            };
            let ink_muted = if is_light {
                [98u8, 108, 128]
            } else {
                [150u8, 160, 182]
            };

            // 1. Header: rounded cover thumbnail + Track Title + Artist
            let cov_y = card_y + inner_pad_top;
            draw_cover_art(
                &mut buf,
                w as usize,
                content_x,
                cov_y,
                cover_sz,
                20.0,
                accent_rgb,
                is_light,
                cover,
            );
            let meta_x = content_x + cover_sz + 30.0;
            let meta_w = content_w - cover_sz - 30.0;
            scratch.draw(
                &mut buf,
                w as usize,
                meta_x,
                cov_y + 16.0,
                meta_w,
                44.0,
                if title.is_empty() { "Nimbus" } else { title },
                f_title,
                ink_primary,
                0.98,
                false,
                is_light,
            );
            if !artist.is_empty() {
                scratch.draw(
                    &mut buf,
                    w as usize,
                    meta_x,
                    cov_y + 60.0,
                    meta_w,
                    36.0,
                    artist,
                    f_artist,
                    ink_secondary,
                    0.82,
                    false,
                    is_light,
                );
            }

            // 2. Delicate hairline divider (neutral alpha)
            let div_y = cov_y + header_h + 44.0;
            let div_rgb = if is_light { [15u8, 23, 42] } else { [255, 255, 255] };
            fill_rounded_rect(
                &mut buf,
                w as usize,
                content_x,
                div_y,
                content_w,
                1.5,
                0.75,
                div_rgb,
                if is_light { 0.10 } else { 0.12 },
            );

            // 3. Vertically centered quote block inside space between divider and footer
            let body_top = div_y + 28.0;
            let footer_y = card_y + card_h - inner_pad_bot - footer_h;
            let avail_h = (footer_y - 28.0 - body_top).max(quote_block_h);
            let mut cur_y = body_top + ((avail_h - quote_block_h) * 0.46).max(0.0);

            // Subtle decorative opening quote glyph hovering quietly above first line
            let q_rgb = if is_light {
                mix_u8(accent_rgb, [16, 20, 32], 0.35)
            } else {
                mix_u8(accent_rgb, [255, 255, 255], 0.45)
            };
            scratch.draw(
                &mut buf,
                w as usize,
                content_x - 4.0,
                (cur_y - 68.0).max(div_y + 8.0),
                120.0,
                76.0,
                "“",
                f_quote_glyph,
                q_rgb,
                if is_light { 0.34 } else { 0.36 },
                false,
                is_light,
            );

            for (si, stanza) in wrapped.iter().enumerate() {
                if si > 0 {
                    cur_y += stanza_gap;
                }
                for vline in stanza {
                    scratch.draw(
                        &mut buf,
                        w as usize,
                        content_x,
                        cur_y,
                        content_w,
                        visual_lh + 8.0,
                        vline,
                        f_lyric,
                        ink_primary,
                        0.98,
                        false,
                        is_light,
                    );
                    cur_y += visual_lh;
                }
            }

            // 4. Footer: delicate Nimbus mark & wordmark in bottom-right corner
            let mark_w = 42.0_f32;
            let word = "Nimbus";
            let word_w = scratch.measure_width(f_brand, word);
            let total_brand_w = mark_w + 10.0 + word_w;
            let bx = content_x + content_w - total_brand_w;
            let mark_y = footer_y + (footer_h - 44.0 * (mark_w / 64.0)) * 0.5 - 1.0;
            draw_nimbus_mark(
                &mut buf,
                w as usize,
                bx,
                mark_y,
                mark_w,
                ink_muted,
                if is_light { 0.72 } else { 0.62 },
            );
            scratch.draw(
                &mut buf,
                w as usize,
                bx + mark_w + 10.0,
                footer_y + 6.0,
                word_w + 12.0,
                32.0,
                word,
                f_brand,
                ink_muted,
                if is_light { 0.74 } else { 0.64 },
                false,
                is_light,
            );

            DeleteObject(f_title as HGDIOBJ);
            DeleteObject(f_artist as HGDIOBJ);
            DeleteObject(f_lyric as HGDIOBJ);
            DeleteObject(f_brand as HGDIOBJ);
            DeleteObject(f_quote_glyph as HGDIOBJ);

            Ok((w, h, buf))
        }
    }

    fn alloc_global_copy(bytes: &[u8]) -> anyhow::Result<*mut core::ffi::c_void> {
        unsafe {
            let hmem = GlobalAlloc(GMEM_MOVEABLE, bytes.len());
            if hmem.is_null() {
                anyhow::bail!("GlobalAlloc failed for clipboard payload");
            }
            let ptr = GlobalLock(hmem) as *mut u8;
            if ptr.is_null() {
                GlobalFree(hmem);
                anyhow::bail!("GlobalLock failed for clipboard payload");
            }
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, bytes.len());
            GlobalUnlock(hmem);
            Ok(hmem)
        }
    }

    pub fn copy_card_to_clipboard(card: &RenderedQuoteCard) -> anyhow::Result<()> {
        let w = card.width as usize;
        let h = card.height as usize;
        if card.rgba.len() < w * h * 4 {
            anyhow::bail!("Invalid RGBA buffer for clipboard DIB");
        }

        // Build standard 32-bit bottom-up BI_RGB DIB for universal paste (Telegram/Discord/Paint)
        let hdr_len = std::mem::size_of::<BITMAPINFOHEADER>();
        let px_bytes = w * h * 4;
        let mut dib = Vec::with_capacity(hdr_len + px_bytes);
        let bi = BITMAPINFOHEADER {
            biSize: hdr_len as u32,
            biWidth: card.width as i32,
            biHeight: card.height as i32, // Positive = bottom-up (widest app compatibility)
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            biSizeImage: px_bytes as u32,
            biXPelsPerMeter: 0,
            biYPelsPerMeter: 0,
            biClrUsed: 0,
            biClrImportant: 0,
        };
        unsafe {
            let hdr_slice =
                std::slice::from_raw_parts(&bi as *const BITMAPINFOHEADER as *const u8, hdr_len);
            dib.extend_from_slice(hdr_slice);
        }
        dib.resize(hdr_len + px_bytes, 255);
        for y in 0..h {
            let src_y = h - 1 - y;
            let src_row = src_y * w * 4;
            let dst_row = hdr_len + y * w * 4;
            for x in 0..w {
                let si = src_row + x * 4;
                let di = dst_row + x * 4;
                dib[di] = card.rgba[si + 2]; // B
                dib[di + 1] = card.rgba[si + 1]; // G
                dib[di + 2] = card.rgba[si]; // R
                dib[di + 3] = 255; // A
            }
        }

        let png_fmt_name = to_wide("PNG");
        unsafe {
            let png_fmt = RegisterClipboardFormatW(png_fmt_name.as_ptr());
            if OpenClipboard(std::ptr::null_mut()) == 0 {
                anyhow::bail!("OpenClipboard failed");
            }
            let result = (|| -> anyhow::Result<()> {
                if EmptyClipboard() == 0 {
                    anyhow::bail!("EmptyClipboard failed");
                }
                let mut set_any = false;
                if png_fmt != 0
                    && let Ok(h_png) = alloc_global_copy(&card.png_bytes)
                {
                    if SetClipboardData(png_fmt, h_png).is_null() {
                        GlobalFree(h_png);
                    } else {
                        set_any = true;
                    }
                }
                if let Ok(h_dib) = alloc_global_copy(&dib) {
                    if SetClipboardData(CF_DIB, h_dib).is_null() {
                        GlobalFree(h_dib);
                    } else {
                        set_any = true;
                    }
                }
                if !set_any {
                    anyhow::bail!("Failed to set clipboard image formats");
                }
                Ok(())
            })();
            CloseClipboard();
            result
        }
    }
}
