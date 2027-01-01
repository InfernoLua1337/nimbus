use crate::app::NimbusGpuiApp;
use crate::assets::icon_svg;
use crate::theme::{GpuiPalette, rgba_u8};
use crate::views::{
    action_pill, artwork_box, borderless_playlist_tile_arc, borderless_track_tile,
    horizontal_shelf_scroll, hover_key, hover_key_str, hover_progress, icon_btn_smooth,
    lerp_rgba, set_hover_state, shelf_header_with_arrows, unavailable_badge,
};
use gpui::{
    AnyElement, Context, FontWeight, MouseButton, Rgba, div, linear_color_stop, linear_gradient,
    prelude::*, px,
};
use parking_lot::Mutex;
use rc_audio::PlaybackSnapshot;
use rc_core::{Track, WaveCharacter, WaveLanguage, WaveMood};
use rc_ui_core::i18n::loc;
use rc_ui_core::theme::{CoverColorClass, CoverPalette};
use std::collections::HashSet;
use std::hash::{Hash, Hasher};
use std::sync::{Arc, OnceLock};
use std::time::Instant;

struct WaveUpNextAnim {
    was_visible: bool,
    signature: u64,
    swap_t: f32,
    section_t: f32,
    last_tick: Instant,
}

impl Default for WaveUpNextAnim {
    fn default() -> Self {
        Self {
            was_visible: false,
            signature: 0,
            swap_t: 1.0,
            section_t: 0.0,
            last_tick: Instant::now(),
        }
    }
}

static WAVE_UPNEXT_ANIM: OnceLock<Mutex<WaveUpNextAnim>> = OnceLock::new();
static WAVE_UPNEXT_ANIM_ACTIVE: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

fn wave_upnext_store() -> &'static Mutex<WaveUpNextAnim> {
    WAVE_UPNEXT_ANIM.get_or_init(|| Mutex::new(WaveUpNextAnim::default()))
}

pub fn is_wave_upnext_animating() -> bool {
    WAVE_UPNEXT_ANIM_ACTIVE.load(std::sync::atomic::Ordering::Acquire)
}

#[inline]
fn wave_ease_out(t: f32) -> f32 {
    let inv = 1.0 - t.clamp(0.0, 1.0);
    1.0 - inv * inv * inv
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct LavaPalette {
    pub liquid_top: [f32; 3],
    pub liquid_bot: [f32; 3],
    pub wax_hot: [f32; 3],
    pub wax_cool: [f32; 3],
    pub bulb_glow: [f32; 3],
}

impl LavaPalette {
    fn lerp(a: Self, b: Self, t: f32) -> Self {
        Self {
            liquid_top: lerp_rgb3(a.liquid_top, b.liquid_top, t),
            liquid_bot: lerp_rgb3(a.liquid_bot, b.liquid_bot, t),
            wax_hot: lerp_rgb3(a.wax_hot, b.wax_hot, t),
            wax_cool: lerp_rgb3(a.wax_cool, b.wax_cool, t),
            bulb_glow: lerp_rgb3(a.bulb_glow, b.bulb_glow, t),
        }
    }

    #[inline]
    pub fn liquid_top_norm(self) -> [f32; 3] {
        norm_rgb(self.liquid_top)
    }

    #[inline]
    pub fn liquid_bot_norm(self) -> [f32; 3] {
        norm_rgb(self.liquid_bot)
    }

    #[inline]
    pub fn wax_hot_norm(self) -> [f32; 3] {
        norm_rgb(self.wax_hot)
    }

    #[inline]
    pub fn wax_cool_norm(self) -> [f32; 3] {
        norm_rgb(self.wax_cool)
    }

    #[inline]
    pub fn bulb_glow_norm(self) -> [f32; 3] {
        norm_rgb(self.bulb_glow)
    }
}

#[inline]
fn norm_rgb(c: [f32; 3]) -> [f32; 3] {
    [
        (c[0] / 255.0).clamp(0.0, 1.0),
        (c[1] / 255.0).clamp(0.0, 1.0),
        (c[2] / 255.0).clamp(0.0, 1.0),
    ]
}

#[inline]
fn lerp_rgb3(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    let t = t.clamp(0.0, 1.0);
    [
        a[0] + (b[0] - a[0]) * t,
        a[1] + (b[1] - a[1]) * t,
        a[2] + (b[2] - a[2]) * t,
    ]
}

#[inline]
fn rgb3_to_rgba(c: [f32; 3], alpha: u8) -> Rgba {
    rgba_u8(
        c[0].round().clamp(0.0, 255.0) as u8,
        c[1].round().clamp(0.0, 255.0) as u8,
        c[2].round().clamp(0.0, 255.0) as u8,
        alpha,
    )
}

fn rgb_to_hsl(rgb: [f32; 3]) -> (f32, f32, f32) {
    let r = (rgb[0] / 255.0).clamp(0.0, 1.0);
    let g = (rgb[1] / 255.0).clamp(0.0, 1.0);
    let b = (rgb[2] / 255.0).clamp(0.0, 1.0);
    let max_c = r.max(g).max(b);
    let min_c = r.min(g).min(b);
    let l = 0.5 * (max_c + min_c);
    let d = max_c - min_c;
    if d <= 1e-5 {
        return (0.0, 0.0, l);
    }
    let s = if l > 0.5 {
        d / (2.0 - max_c - min_c).max(1e-5)
    } else {
        d / (max_c + min_c).max(1e-5)
    };
    let h = if (max_c - r).abs() <= 1e-5 {
        ((g - b) / d).rem_euclid(6.0) / 6.0
    } else if (max_c - g).abs() <= 1e-5 {
        ((b - r) / d + 2.0) / 6.0
    } else {
        ((r - g) / d + 4.0) / 6.0
    };
    (h.rem_euclid(1.0), s.clamp(0.0, 1.0), l.clamp(0.0, 1.0))
}

fn hsl_to_rgb255(h: f32, s: f32, l: f32) -> [f32; 3] {
    let h = h.rem_euclid(1.0);
    let s = s.clamp(0.0, 1.0);
    let l = l.clamp(0.0, 1.0);
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let h6 = h * 6.0;
    let x = c * (1.0 - (h6.rem_euclid(2.0) - 1.0).abs());
    let m = l - c * 0.5;
    let (r, g, b) = if h6 < 1.0 {
        (c, x, 0.0)
    } else if h6 < 2.0 {
        (x, c, 0.0)
    } else if h6 < 3.0 {
        (0.0, c, x)
    } else if h6 < 4.0 {
        (0.0, x, c)
    } else if h6 < 5.0 {
        (x, 0.0, c)
    } else {
        (c, 0.0, x)
    };
    [
        ((r + m) * 255.0).clamp(0.0, 255.0),
        ((g + m) * 255.0).clamp(0.0, 255.0),
        ((b + m) * 255.0).clamp(0.0, 255.0),
    ]
}

/// Pure pearl-silver / light-graphite palette for white and light-monochrome covers (`R == G == B`).
/// Peak brightness stays restrained so clean white typography reads sharply without any box.
fn monochrome_light_lava_palette() -> LavaPalette {
    LavaPalette {
        liquid_top: [44.0, 44.0, 44.0],
        liquid_bot: [68.0, 68.0, 68.0],
        wax_cool: [116.0, 116.0, 116.0],
        wax_hot: [168.0, 168.0, 168.0],
        bulb_glow: [204.0, 204.0, 204.0],
    }
}

/// Pure smoky-silver / moon-grey palette for dark B&W covers (`R == G == B`).
fn monochrome_dark_lava_palette() -> LavaPalette {
    LavaPalette {
        liquid_top: [22.0, 22.0, 22.0],
        liquid_bot: [42.0, 42.0, 42.0],
        wax_cool: [78.0, 78.0, 78.0],
        wax_hot: [128.0, 128.0, 128.0],
        bulb_glow: [172.0, 172.0, 172.0],
    }
}

/// Builds an analogous lava-lamp palette derived strictly from a chromatic track cover accent hue
/// (staying within ~±0.03–0.05 hue so cool blues stay sapphire/cobalt/cyan and never drift
/// through violet into pink/magenta, and pinks/reds stay true without shifting orange).
/// Saturation scales **proportionally** to the cover's real HSL saturation so muted/warm/beige
/// artwork stays noble and calm (~0.32–0.50) instead of blowing up into acid orange.
fn cover_lava_palette(accent: [u8; 3]) -> LavaPalette {
    let rgb = [accent[0] as f32, accent[1] as f32, accent[2] as f32];
    let (h, s, l) = rgb_to_hsl(rgb);
    if s < 0.14 {
        return if l >= 0.56 {
            monochrome_light_lava_palette()
        } else {
            monochrome_dark_lava_palette()
        };
    }
    // Keep analogous offsets tight on muted covers so warm beige/taupe stays true to its backdrop hue.
    let off_scale = (s / 0.55).clamp(0.35, 1.0);
    let dir = if (0.40..=0.82).contains(&h) || h >= 0.86 {
        -1.0
    } else {
        1.0
    };
    let h_liq_top = (h - dir * 0.022 * off_scale).rem_euclid(1.0);
    let h_liq_bot = (h + dir * 0.010 * off_scale).rem_euclid(1.0);
    let h_hot = (h + dir * 0.028 * off_scale).rem_euclid(1.0);
    let h_bulb = (h + dir * 0.042 * off_scale).rem_euclid(1.0);

    // Proportional saturation: muted covers stay ~0.30–0.48, vivid covers reach ~0.70–0.82.
    let liq_top_s = (0.08 + s * 0.58).clamp(0.16, 0.56);
    let liq_bot_s = (0.10 + s * 0.64).clamp(0.18, 0.62);
    let wax_cool_s = (0.14 + s * 0.86).clamp(0.24, 0.80);
    let wax_hot_s = (0.16 + s * 0.88).clamp(0.26, 0.82);
    let bulb_s = (0.14 + s * 0.80).clamp(0.24, 0.78);

    LavaPalette {
        liquid_top: hsl_to_rgb255(h_liq_top, liq_top_s, 0.11),
        liquid_bot: hsl_to_rgb255(h_liq_bot, liq_bot_s, 0.19),
        wax_cool: hsl_to_rgb255(h, wax_cool_s, 0.39),
        wax_hot: hsl_to_rgb255(h_hot, wax_hot_s, 0.50),
        bulb_glow: hsl_to_rgb255(h_bulb, bulb_s, 0.59),
    }
}

/// Computes a Mathmos-inspired volumetric lava-lamp palette:
/// - When the active track has a **loaded cover**, derives the palette strictly from
///   `CoverColorClass` (chromatic cover hue, pearl-silver for white/light mono, smoky-silver for
///   dark B&W) — NEVER falling back to `WaveMood::Aggressive` orange!
/// - Falls back to `WaveMood` + `WaveCharacter` ONLY when no track/cover is loaded (`None`).
///
/// Builds a multi-hue lava-lamp palette from a 3-color `CoverPalette` when the cover carries
/// distinct hues (e.g. gold + crimson + emerald), or smoothly falls back to `cover_lava_palette`.
fn cover_lava_palette_multi(accent: [u8; 3], cover_palette: Option<CoverPalette>) -> LavaPalette {
    let Some(cp) = cover_palette.filter(|p| !p.is_neutral()) else {
        return cover_lava_palette(accent);
    };
    let (h1, s1, _) = rgb_to_hsl([cp.primary[0] as f32, cp.primary[1] as f32, cp.primary[2] as f32]);
    let (h2, s2, _) = rgb_to_hsl([cp.secondary[0] as f32, cp.secondary[1] as f32, cp.secondary[2] as f32]);
    let (h3, s3, _) = rgb_to_hsl([cp.tertiary[0] as f32, cp.tertiary[1] as f32, cp.tertiary[2] as f32]);
    let hue_dist = |a: f32, b: f32| {
        let d = (a - b).abs();
        d.min(1.0 - d)
    };
    // Only engage multi-color lava mapping when secondary/tertiary are genuinely distinct hues.
    if hue_dist(h1, h2) < 0.08 && hue_dist(h1, h3) < 0.08 {
        return cover_lava_palette(accent);
    }
    let liq_top_s = (0.08 + s2 * 0.48).clamp(0.14, 0.48);
    let liq_bot_s = (0.10 + s2 * 0.54).clamp(0.16, 0.54);
    let wax_cool_s = (0.14 + s3 * 0.66).clamp(0.20, 0.64);
    let wax_hot_s = (0.16 + s1 * 0.68).clamp(0.22, 0.66);
    let bulb_s = (0.12 + (s1 + s3) * 0.30).clamp(0.18, 0.60);
    let bulb_h = {
        let mut dh = h3 - h1;
        if dh > 0.5 {
            dh -= 1.0;
        } else if dh < -0.5 {
            dh += 1.0;
        }
        (h1 + dh * 0.32).rem_euclid(1.0)
    };
    LavaPalette {
        liquid_top: hsl_to_rgb255(h2, liq_top_s, 0.085),
        liquid_bot: hsl_to_rgb255(h2, liq_bot_s, 0.145),
        wax_cool: hsl_to_rgb255(h3, wax_cool_s, 0.30),
        wax_hot: hsl_to_rgb255(h1, wax_hot_s, 0.41),
        bulb_glow: hsl_to_rgb255(bulb_h, bulb_s, 0.50),
    }
}

pub(crate) fn wave_lava_palette(
    mood: WaveMood,
    character: WaveCharacter,
    cover_class: Option<CoverColorClass>,
) -> LavaPalette {
    wave_lava_palette_with_palette(mood, character, cover_class, None)
}

pub(crate) fn wave_lava_palette_with_palette(
    mood: WaveMood,
    character: WaveCharacter,
    cover_class: Option<CoverColorClass>,
    cover_palette: Option<CoverPalette>,
) -> LavaPalette {
    if let Some(cls) = cover_class {
        return match cls {
            CoverColorClass::MonochromeLight => monochrome_light_lava_palette(),
            CoverColorClass::MonochromeDark => monochrome_dark_lava_palette(),
            CoverColorClass::Chromatic(rgb) => cover_lava_palette_multi(rgb, cover_palette),
        };
    }

    let mut pal = match mood {
        // Classic Mathmos Astro: deep violet-purple liquid + fiery crimson/orange wax + warm amber-yellow bulb.
        WaveMood::Aggressive => LavaPalette {
            liquid_top: [22.0, 10.0, 44.0],
            liquid_bot: [68.0, 18.0, 48.0],
            wax_hot: [250.0, 96.0, 30.0],
            wax_cool: [184.0, 28.0, 46.0],
            bulb_glow: [255.0, 206.0, 68.0],
        },
        WaveMood::Any => LavaPalette {
            liquid_top: [26.0, 12.0, 50.0],
            liquid_bot: [74.0, 22.0, 54.0],
            wax_hot: [252.0, 108.0, 38.0],
            wax_cool: [194.0, 36.0, 64.0],
            bulb_glow: [255.0, 214.0, 78.0],
        },
        // Calm: deep indigo liquid + luminous turquoise-lilac wax.
        WaveMood::Calm => LavaPalette {
            liquid_top: [12.0, 16.0, 48.0],
            liquid_bot: [20.0, 48.0, 82.0],
            wax_hot: [54.0, 208.0, 212.0],
            wax_cool: [132.0, 86.0, 212.0],
            bulb_glow: [148.0, 240.0, 244.0],
        },
        // Energetic: dark plum liquid + vivid coral-pink wax.
        WaveMood::Energetic => LavaPalette {
            liquid_top: [36.0, 11.0, 42.0],
            liquid_bot: [84.0, 22.0, 50.0],
            wax_hot: [255.0, 116.0, 86.0],
            wax_cool: [216.0, 48.0, 128.0],
            bulb_glow: [255.0, 200.0, 124.0],
        },
        // Happy: deep royal berry liquid + sunny coral-amber wax.
        WaveMood::Happy => LavaPalette {
            liquid_top: [30.0, 13.0, 52.0],
            liquid_bot: [78.0, 28.0, 46.0],
            wax_hot: [255.0, 162.0, 52.0],
            wax_cool: [228.0, 68.0, 88.0],
            bulb_glow: [255.0, 228.0, 108.0],
        },
        // Sad: deep midnight blue liquid + periwinkle-cerulean wax.
        WaveMood::Sad => LavaPalette {
            liquid_top: [10.0, 14.0, 38.0],
            liquid_bot: [24.0, 40.0, 74.0],
            wax_hot: [66.0, 158.0, 218.0],
            wax_cool: [94.0, 82.0, 186.0],
            bulb_glow: [158.0, 210.0, 255.0],
        },
    };

    match character {
        WaveCharacter::Favorite => {
            pal.wax_cool = lerp_rgb3(pal.wax_cool, [224.0, 62.0, 124.0], 0.14);
        }
        WaveCharacter::Balanced => {}
        WaveCharacter::Discovery => {
            pal.liquid_top = lerp_rgb3(pal.liquid_top, [14.0, 30.0, 62.0], 0.16);
            pal.wax_hot = lerp_rgb3(pal.wax_hot, [72.0, 192.0, 220.0], 0.12);
        }
        WaveCharacter::Freshmen => {
            pal.liquid_top = lerp_rgb3(pal.liquid_top, [14.0, 42.0, 38.0], 0.16);
            pal.wax_hot = lerp_rgb3(pal.wax_hot, [112.0, 232.0, 152.0], 0.14);
            pal.bulb_glow = lerp_rgb3(pal.bulb_glow, [186.0, 255.0, 168.0], 0.12);
        }
    }

    pal
}

struct LavaPaletteState {
    initialized: bool,
    cur: LavaPalette,
}

impl Default for LavaPaletteState {
    fn default() -> Self {
        Self {
            initialized: false,
            cur: wave_lava_palette(WaveMood::Any, WaveCharacter::Balanced, None),
        }
    }
}

fn lava_palette_store() -> &'static Mutex<LavaPaletteState> {
    static STORE: OnceLock<Mutex<LavaPaletteState>> = OnceLock::new();
    STORE.get_or_init(|| Mutex::new(LavaPaletteState::default()))
}

pub(crate) fn current_lava_palette() -> LavaPalette {
    lava_palette_store().lock().cur
}

pub(crate) fn step_lava_palette(
    dt_s: f32,
    mood: WaveMood,
    character: WaveCharacter,
    cover_class: Option<CoverColorClass>,
    cover_palette: Option<CoverPalette>,
    animate_palette: bool,
    snap_instant: bool,
) -> LavaPalette {
    let target = wave_lava_palette_with_palette(mood, character, cover_class, cover_palette);
    let mut st = lava_palette_store().lock();
    if !st.initialized || snap_instant {
        st.cur = target;
        st.initialized = true;
    } else if animate_palette && dt_s > 0.0 {
        // Calm ~800ms exponential lerp matching the ambient backdrop transition;
        // holds `st.cur` untouched on minimize/unfocus so colors never snap-reset.
        let k = 1.0 - (-dt_s.clamp(0.0, 0.05) / 0.80).exp();
        st.cur = LavaPalette::lerp(st.cur, target, k);
    }
    st.cur
}

pub fn render_home(
    app: &mut NimbusGpuiApp,
    snap: &PlaybackSnapshot,
    pal: &GpuiPalette,
    cx: &mut Context<NimbusGpuiApp>,
) -> AnyElement {
    let wf = app.wave_filter;
    // High-contrast light-on-dark hero typography & adaptive-tinted controls in BOTH Dark and Light themes.
    let hero_title_fg = rgba_u8(255, 255, 255, 255);
    let hero_sub_fg = rgba_u8(242, 242, 242, 224);
    let active_play_bg = rgba_u8(255, 255, 255, 248);
    let active_play_fg = rgba_u8(18, 18, 18, 255);
    let pill_rgb = rc_ui_core::theme::adaptive_tint_rgb(20, pal.accent_rgb, 0.12, None);
    let pill_hov_rgb = rc_ui_core::theme::adaptive_tint_rgb(38, pal.accent_rgb, 0.15, None);
    let pill_act_rgb = rc_ui_core::theme::adaptive_tint_rgb(54, pal.accent_rgb, 0.16, None);
    let pill_rim_rgb = rc_ui_core::theme::adaptive_tint_rgb(248, pal.accent_rgb, 0.10, None);
    let hero_pill_bg = rgba_u8(pill_rgb[0], pill_rgb[1], pill_rgb[2], 128);
    let hero_pill_hover = rgba_u8(pill_hov_rgb[0], pill_hov_rgb[1], pill_hov_rgb[2], 162);
    let hero_pill_active = rgba_u8(pill_act_rgb[0], pill_act_rgb[1], pill_act_rgb[2], 184);
    let hero_pill_rim = rgba_u8(pill_rim_rgb[0], pill_rim_rgb[1], pill_rim_rgb[2], 74);
    let hero_pill_fg = rgba_u8(255, 255, 255, 248);
    let hero_pill_muted = rgba_u8(240, 240, 240, 226);
    let wave_playing = snap.personal_wave && snap.state.is_active();
    let calm_energy = app.lava_energy.clamp(0.0, 1.0);

    let stage_w = (app.viewport_size[0] - app.stage_insets[0] - app.stage_insets[1]).max(320.0);
    let pad_x = if stage_w < 860.0 { 16.0 } else { 28.0 };

    let home_scroll_h = app.smooth_scroll.handle("home_scroll");
    let mut body_inner = div()
        .w_full()
        .min_w_0()
        .min_h_full()
        .overflow_x_hidden()
        .px(px(pad_x))
        .pt(px(76.0))
        .pb(px(132.0))
        .flex()
        .flex_col()
        .gap(px(26.0))
        .on_scroll(cx.listener(|this, ev: &gpui::ScrollEvent, _, cx| {
            let dy = f32::from(ev.delta.pixel_delta(px(52.0)).y);
            this.smooth_scroll
                .push_scroll_y("home_scroll", dy, ev.delta.precise(), None);
            cx.stop_propagation();
            cx.notify();
        }));

    let anim_on = app.hub.prefs.animations_enabled && !app.hub.prefs.performance_profile.is_lite();
    // Smooth subpixel beat envelope (no `.round()` stepping, no hard translucent box popping on/off).
    let beat_mix = if anim_on && snap.personal_wave {
        app.lava_play_mix.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let beat_pulse = (app.cover_bass.clamp(0.0, 1.0) * 0.65 + calm_energy * 0.35) * beat_mix;
    let lang_lbl = match wf.language {
        WaveLanguage::All => loc("All", "Все"),
        WaveLanguage::Russian => "RU",
        WaveLanguage::English => "EN",
    };
    let wave_loader_t: f32 = if snap.wave_loading && anim_on {
        static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
        START.get_or_init(std::time::Instant::now).elapsed().as_secs_f32()
    } else {
        0.0
    };
    const WAVE_PHRASE_PERIOD_S: f32 = 1.65;
    let (wave_loading_phrase, wave_phrase_alpha, wave_phrase_y) = {
        const PHRASES_RU: [&str; 6] = [
            "Подбираем треки под твой вайб…",
            "Слушаем лучшие варианты…",
            "Сверяемся с текстом и звуком…",
            "Отсеиваем мимо и ремиксы…",
            "Ищем скрытые жемчужины…",
            "Настраиваем идеальный поток…",
        ];
        const PHRASES_EN: [&str; 6] = [
            "Matching tracks to your vibe…",
            "Auditioning the best picks…",
            "Checking sound and lyrics…",
            "Filtering out misses and remixes…",
            "Digging for hidden gems…",
            "Tuning the perfect flow…",
        ];
        let cycle = wave_loader_t / WAVE_PHRASE_PERIOD_S;
        let idx = (cycle.floor() as usize) % PHRASES_RU.len();
        let p = cycle.fract();
        let (alpha, y_off) = if !anim_on {
            (1.0f32, 0.0f32)
        } else if p < 0.22 {
            let u = (p / 0.22).clamp(0.0, 1.0);
            let e = 1.0 - (1.0 - u).powi(3);
            (e, (1.0 - e) * 7.0)
        } else if p > 0.80 {
            let u = ((p - 0.80) / 0.20).clamp(0.0, 1.0);
            let e = u * u * u;
            (1.0 - e, -e * 6.0)
        } else {
            (1.0, 0.0)
        };
        (loc(PHRASES_EN[idx], PHRASES_RU[idx]), alpha, y_off)
    };
    let wave_status = if snap.wave_loading {
        wave_loading_phrase.to_string()
    } else {
        format!(
            "{} · {} · {}",
            loc(wf.character.label_en(), wf.character.label_ru()),
            loc(wf.mood.label_en(), wf.mood.label_ru()),
            lang_lbl
        )
    };

    let active_filters_count = app.hub.blocklist.blocked_tags.len()
        + app.hub.blocklist.hidden_channels.len();

    let transp = rgba_u8(0, 0, 0, 0);
    let wave_play_hkey = hover_key_str("home_wave_play");
    let wave_play_ht = hover_progress(wave_play_hkey, 140.0, anim_on);
    let (wp_dip, wp_flash) = crate::views::btn_press_envelope(wave_play_hkey, anim_on);
    let wave_play_w = (76.0 + wave_play_ht * 4.0 + beat_pulse * 4.5 + wp_dip * 6.0).clamp(66.0, 88.0);
    let wave_play_h = (66.0 + wave_play_ht * 3.0 + beat_pulse * 3.8 + wp_dip * 5.0).clamp(58.0, 78.0);
    let wave_play_r = (22.0 + beat_pulse * 1.6 + wp_dip * 2.5).clamp(18.0, 27.0);
    let wave_acc = pal.accent_rgb;
    let wave_play_bg: gpui::Background = if pal.is_light {
        let top_c = rc_ui_core::theme::adaptive_tint_rgb(38, wave_acc, 0.24, None);
        let bot_c = rc_ui_core::theme::adaptive_tint_rgb(16, wave_acc, 0.18, None);
        gpui::linear_gradient(
            145.0,
            gpui::linear_color_stop(
                rgba_u8(top_c[0], top_c[1], top_c[2], (196.0 + wave_play_ht * 34.0 + wp_flash * 25.0).min(255.0) as u8),
                0.0,
            ),
            gpui::linear_color_stop(
                rgba_u8(bot_c[0], bot_c[1], bot_c[2], (220.0 + wave_play_ht * 24.0 + wp_flash * 20.0).min(255.0) as u8),
                1.0,
            ),
        )
    } else {
        let top_c = rc_ui_core::theme::adaptive_tint_rgb(248, wave_acc, 0.24, None);
        let bot_c = rc_ui_core::theme::adaptive_tint_rgb(210, wave_acc, 0.30, None);
        gpui::linear_gradient(
            145.0,
            gpui::linear_color_stop(
                rgba_u8(top_c[0], top_c[1], top_c[2], (62.0 + wave_play_ht * 42.0 + wp_flash * 60.0).min(255.0) as u8),
                0.0,
            ),
            gpui::linear_color_stop(
                rgba_u8(bot_c[0], bot_c[1], bot_c[2], (30.0 + wave_play_ht * 28.0 + wp_flash * 38.0).min(255.0) as u8),
                1.0,
            ),
        )
    };
    let wave_play_rim = rgba_u8(255, 255, 255, (84.0 + wave_play_ht * 56.0 + wp_flash * 92.0).min(255.0) as u8);
    let wave_play_icon_col = rgba_u8(250, 252, 255, 252);
    let _ = (active_play_bg, active_play_fg);

    let wave_tune_hkey = hover_key_str("home_wave_tune");
    let wave_tune_ht = hover_progress(wave_tune_hkey, 140.0, anim_on);
    let (wt_dip, wt_flash) = crate::views::btn_press_envelope(wave_tune_hkey, anim_on);
    let wave_seed_hkey = hover_key_str("home_wave_seed");
    let wave_seed_ht = hover_progress(wave_seed_hkey, 140.0, anim_on);
    let (ws_dip, ws_flash) = crate::views::btn_press_envelope(wave_seed_hkey, anim_on);
    let wave_like_hkey = hover_key_str("home_wave_like");
    let (wl_dip, wl_flash) = crate::views::btn_press_envelope(wave_like_hkey, anim_on);
    let wave_skip_hkey = hover_key_str("home_wave_skip");
    let wave_skip_ht = hover_progress(wave_skip_hkey, 140.0, anim_on);
    let (_wk_dip, wk_flash) = crate::views::btn_press_envelope(wave_skip_hkey, anim_on);

    // Dead-center sculptural glass squircle Play/Pause button isolated on its own row
    let wave_play_slot = div()
        .relative()
        .w(px(108.0))
        .h(px(98.0))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .child(
            div()
                .id("home_wave_play")
                .relative()
                .w(px(wave_play_w))
                .h(px(wave_play_h))
                .rounded(px(wave_play_r))
                .bg(wave_play_bg)
                .border_1()
                .border_color(wave_play_rim)
                .shadow(vec![
                    gpui::BoxShadow {
                        color: rgba_u8(
                            255,
                            255,
                            255,
                            ((beat_mix * 18.0 + beat_pulse * 44.0).clamp(0.0, 96.0)) as u8,
                        )
                        .into(),
                        offset: gpui::point(px(0.0), px(0.0)),
                        blur_radius: px(16.0 + beat_pulse * 22.0),
                        spread_radius: px(beat_pulse * 5.5),
                        inset: false,
                    },
                    gpui::BoxShadow {
                        color: rgba_u8(
                            wave_acc[0],
                            wave_acc[1],
                            wave_acc[2],
                            (36.0 + beat_mix * 28.0 + beat_pulse * 58.0 + wave_play_ht * 50.0 + wp_flash * 84.0)
                                .min(220.0) as u8,
                        )
                        .into(),
                        offset: gpui::point(px(0.0), px(8.0)),
                        blur_radius: px(28.0 + beat_pulse * 18.0 + wave_play_ht * 12.0 + wp_flash * 12.0),
                        spread_radius: px(beat_pulse * 3.0 + wp_flash * 3.0),
                        inset: false,
                    },
                    gpui::BoxShadow {
                        color: rgba_u8(0, 0, 0, if pal.is_light { 28 } else { 96 }).into(),
                        offset: gpui::point(px(0.0), px(10.0)),
                        blur_radius: px(26.0),
                        spread_radius: px(0.0),
                        inset: false,
                    },
                ])
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .on_hover(cx.listener(move |_, hovered: &bool, _, cx| {
                    set_hover_state(wave_play_hkey, *hovered);
                    cx.notify();
                }))
                .on_click(cx.listener(move |this, _, _, cx| {
                    crate::views::trigger_btn_press(wave_play_hkey);
                    if this.hub.jam_is_guest() {
                        this.notify_guest_wave_blocked();
                    } else if this.audio.snapshot().personal_wave {
                        this.player_toggle_play_pause();
                    } else {
                        this.player_start_personal_wave(None);
                    }
                    cx.notify();
                }))
                .child(
                    icon_svg(if wave_playing { "icons/pause.svg" } else { "icons/play.svg" })
                        .size(px((25.0 + wave_play_ht * 2.0 + wp_dip * 4.5).clamp(19.0, 31.0)))
                        .opacity(1.0 - wp_flash * 0.22)
                        .text_color(wave_play_icon_col),
                ),
        );

    let tune_open = app.wave_tune_open;
    let mut secondary_controls = div()
        .flex()
        .flex_wrap()
        .items_center()
        .justify_center()
        .gap(px(10.0))
        .child(
            div()
                .id("home_wave_tune")
                .h(px((35.0 + wt_dip * 2.2).clamp(30.0, 38.0)))
                .px(px(15.0 + wave_tune_ht * 1.5))
                .rounded(px(999.0))
                .bg(lerp_rgba(
                    if tune_open {
                        hero_pill_active
                    } else {
                        lerp_rgba(hero_pill_bg, hero_pill_hover, wave_tune_ht)
                    },
                    rgba_u8(wave_acc[0], wave_acc[1], wave_acc[2], 78),
                    wt_flash * 0.65,
                ))
                .border_1()
                .border_color(lerp_rgba(
                    if tune_open {
                        rgba_u8(255, 255, 255, 136)
                    } else {
                        hero_pill_rim
                    },
                    rgba_u8(255, 255, 255, 148),
                    wave_tune_ht * 0.65 + wt_flash * 0.35,
                ))
                .shadow(vec![gpui::BoxShadow {
                    color: rgba_u8(255, 255, 255, (wave_tune_ht * 22.0 + wt_flash * 38.0) as u8).into(),
                    offset: gpui::point(px(0.0), px(2.0)),
                    blur_radius: px(12.0 + wave_tune_ht * 6.0),
                    spread_radius: px(0.0),
                    inset: false,
                }])
                .flex()
                .items_center()
                .gap(px(7.0))
                .cursor_pointer()
                .on_hover(cx.listener(move |_, hovered: &bool, _, cx| {
                    set_hover_state(wave_tune_hkey, *hovered);
                    cx.notify();
                }))
                .on_click(cx.listener(move |this, _, _, cx| {
                    crate::views::trigger_btn_press(wave_tune_hkey);
                    this.wave_tune_open = !this.wave_tune_open;
                    if !this.wave_tune_open
                        && this.active_field == crate::text_input::ActiveTextField::WaveBlockTag
                    {
                        this.active_field = crate::text_input::ActiveTextField::None;
                    }
                    cx.notify();
                }))
                .child(
                    icon_svg("icons/eq.svg")
                        .size(px(13.0 + wave_tune_ht * 1.2 + wt_dip * 2.0))
                        .text_color(hero_pill_fg),
                )
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(hero_pill_fg)
                        .child(if active_filters_count > 0 {
                            format!("{} ({active_filters_count})", loc("Tune", "Настроить"))
                        } else {
                            loc("Tune", "Настроить").to_string()
                        }),
                ),
        )
        .child(
            div()
                .id("home_wave_seed")
                .h(px((35.0 + ws_dip * 2.2).clamp(30.0, 38.0)))
                .px(px(15.0 + wave_seed_ht * 1.5))
                .rounded(px(999.0))
                .bg(lerp_rgba(
                    lerp_rgba(hero_pill_bg, hero_pill_hover, wave_seed_ht),
                    rgba_u8(wave_acc[0], wave_acc[1], wave_acc[2], 78),
                    ws_flash * 0.65,
                ))
                .border_1()
                .border_color(lerp_rgba(
                    hero_pill_rim,
                    rgba_u8(255, 255, 255, 148),
                    wave_seed_ht * 0.65 + ws_flash * 0.35,
                ))
                .shadow(vec![gpui::BoxShadow {
                    color: rgba_u8(255, 255, 255, (wave_seed_ht * 22.0 + ws_flash * 38.0) as u8).into(),
                    offset: gpui::point(px(0.0), px(2.0)),
                    blur_radius: px(12.0 + wave_seed_ht * 6.0),
                    spread_radius: px(0.0),
                    inset: false,
                }])
                .flex()
                .items_center()
                .gap(px(7.0))
                .cursor_pointer()
                .on_hover(cx.listener(move |_, hovered: &bool, _, cx| {
                    set_hover_state(wave_seed_hkey, *hovered);
                    cx.notify();
                }))
                .on_click(cx.listener(move |this, _, _, cx| {
                    crate::views::trigger_btn_press(wave_seed_hkey);
                    let seed = this.audio.current_track().map(|t| t.id);
                    this.player_start_personal_wave(seed);
                    cx.notify();
                }))
                .child(
                    icon_svg("icons/sparkle.svg")
                        .size(px(13.0 + wave_seed_ht * 1.2 + ws_dip * 2.0))
                        .text_color(hero_pill_fg),
                )
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(hero_pill_fg)
                        .child(loc("From track", "От трека")),
                ),
        );

    if snap.personal_wave
        && let Some(ref cur_tr) = snap.current_track
    {
        let tr_like = cur_tr.clone();
        let liked = app.hub.liked_ids.contains(&cur_tr.id);
        secondary_controls = secondary_controls
            .child(
                icon_btn_smooth(
                    "home_wave_like",
                    "home_wave_like",
                    if liked { "icons/heart_filled.svg" } else { "icons/heart.svg" },
                    35.0,
                    (15.0 + wl_dip * 3.0).clamp(12.0, 19.0),
                    if liked { pal.heart_red } else { hero_pill_fg },
                    if liked { pal.heart_red } else { hero_pill_fg },
                    lerp_rgba(hero_pill_bg, rgba_u8(255, 55, 95, 70), wl_flash * 0.7),
                    hero_pill_hover,
                    0.12,
                    anim_on,
                    cx,
                )
                .border_1()
                .border_color(hero_pill_rim)
                .on_click(cx.listener(move |this, _, _, cx| {
                    crate::views::trigger_btn_press(wave_like_hkey);
                    this.trigger_like(&tr_like);
                    cx.notify();
                })),
            )
            .child({
                let tr_more = cur_tr.clone();
                let dislike_tid = cur_tr.id;
                let more_hkey = hover_key_str("home_wave_more");
                let more_ht = hover_progress(more_hkey, 130.0, anim_on);
                let (_, m_flash) = crate::views::btn_press_envelope(more_hkey, anim_on);
                div()
                    .h(px(35.0))
                    .rounded(px(999.0))
                    .bg(hero_pill_bg)
                    .border_1()
                    .border_color(hero_pill_rim)
                    .overflow_hidden()
                    .flex()
                    .items_center()
                    // 👍 Больше такого
                    .child(
                        div()
                            .id("home_wave_more")
                            .h_full()
                            .pl(px(13.0))
                            .pr(px(11.0))
                            .rounded_tl(px(16.5))
                            .rounded_bl(px(16.5))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .bg(lerp_rgba(
                                rgba_u8(0, 0, 0, 0),
                                rgba_u8(wave_acc[0], wave_acc[1], wave_acc[2], 78),
                                (more_ht * 0.65 + m_flash * 0.55).clamp(0.0, 1.0),
                            ))
                            .on_hover(cx.listener(move |_, hovered: &bool, _, cx| {
                                set_hover_state(more_hkey, *hovered);
                                cx.notify();
                            }))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                crate::views::trigger_btn_press(more_hkey);
                                if this.hub.jam_is_guest() {
                                    this.notify_guest_wave_blocked();
                                } else {
                                    let a = std::sync::Arc::clone(&this.audio);
                                    this.hub.queue_similar_vibe(tr_more.clone(), a);
                                }
                                cx.notify();
                            }))
                            .child(icon_svg("icons/thumb_up.svg").size(px(14.5)).text_color(
                                lerp_rgba(hero_pill_muted, hero_pill_fg, more_ht.max(m_flash)),
                            )),
                    )
                    // Hairline divider inside dual capsule
                    .child(
                        div()
                            .w(px(1.0))
                            .h(px(16.0))
                            .bg(rgba_u8(255, 255, 255, 34)),
                    )
                    // 👎 Меньше такого (actually hides track + penalizes artist + skips!)
                    .child(
                        div()
                            .id("home_wave_skip")
                            .h_full()
                            .pl(px(11.0))
                            .pr(px(13.0))
                            .rounded_tr(px(16.5))
                            .rounded_br(px(16.5))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .bg(lerp_rgba(
                                rgba_u8(0, 0, 0, 0),
                                rgba_u8(248, 92, 108, 72),
                                (wave_skip_ht * 0.65 + wk_flash * 0.55).clamp(0.0, 1.0),
                            ))
                            .on_hover(cx.listener(move |_, hovered: &bool, _, cx| {
                                set_hover_state(wave_skip_hkey, *hovered);
                                cx.notify();
                            }))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                crate::views::trigger_btn_press(wave_skip_hkey);
                                if this.hub.jam_is_guest() {
                                    this.notify_guest_wave_blocked();
                                } else {
                                    this.audio.hide_wave_track(dislike_tid);
                                    this.hub.push_toast(loc(
                                        "Hidden - tuning Wave",
                                        "Скрыто - подстраиваем волну",
                                    ));
                                }
                                cx.notify();
                            }))
                            .child(icon_svg("icons/thumb_down.svg").size(px(14.5)).text_color(
                                lerp_rgba(hero_pill_muted, hero_pill_fg, wave_skip_ht.max(wk_flash)),
                            )),
                    )
            });
    }

    // Volumetric 2.5D/3D HLSL metaball lava-lamp shader rendered directly inside `quad_fragment`
    // via a collision-free sentinel quad (rounded 29px SDF clip, scroll, and WARP fallback all automatic).
    let lava_enabled = !pal.is_legacy && !app.safe_mode && !app.hub.prefs.performance_profile.is_lite();
    let lava_pal = current_lava_palette();
    let hero_bg = rgb3_to_rgba(lava_pal.liquid_top, 238);
    let hero_rim = pal.glass_rim;

    let mut hero = div()
        .relative()
        .w_full()
        .min_h(px(290.0))
        .rounded(px(30.0))
        .overflow_hidden()
        .bg(if lava_enabled { transp } else { hero_bg })
        .border_1()
        .border_color(hero_rim)
        .flex()
        .items_center()
        .justify_center();
    if pal.is_light {
        hero = hero.shadow(vec![gpui::BoxShadow {
            color: rgba_u8(0, 0, 0, 26).into(),
            offset: gpui::point(px(0.0), px(12.0)),
            blur_radius: px(28.0),
            spread_radius: px(-8.0),
            inset: false,
        }]);
    }
    let hero_scroll_y = (-app.smooth_scroll.current_y("home_scroll")).max(0.0);
    let hero_visible = hero_scroll_y <= 360.0;
    let hero = hero
        // Sentinel quad picked up by `quad_vertex` + `quad_fragment` in
        // `vendor/gpui_renderer_d3d11/src/shaders.hlsl`. Skipped once scrolled off-screen.
        .children((lava_enabled && hero_visible).then(|| {
            div()
                .absolute()
                .inset_0()
                .rounded(px(29.0))
                .bg(rgba_u8(1, 254, 2, 1))
        }))
        .children(hero_visible.then(|| {
            crate::season::render_season_wave_accent(
                app.active_season(),
                app.season_state.anim_time_s,
                pal,
            )
        }).flatten())
        .child(
            div()
                .relative()
                .w_full()
                .px(px(24.0))
                .py(px(40.0))
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(12.0))
                .child(
                    // Clean title/status floating directly over the lava — zero box, border, or backdrop pill.
                    // Subtle offset glyph shadow keeps white text crisp on bright pearl-silver covers.
                    div()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(px(5.0))
                        .child(
                            div()
                                .relative()
                                .child(
                                    div()
                                        .absolute()
                                        .top(px(1.5))
                                        .left(px(0.0))
                                        .text_3xl()
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(rgba_u8(0, 0, 0, 92))
                                        .child(loc("My Wave", "Моя волна")),
                                )
                                .child(
                                    div()
                                        .relative()
                                        .text_3xl()
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(hero_title_fg)
                                        .child(loc("My Wave", "Моя волна")),
                                ),
                        )
                        .child(if snap.wave_loading {
                            let fg_a = (232.0 * wave_phrase_alpha).round().clamp(0.0, 232.0) as u8;
                            let sh_a = (92.0 * wave_phrase_alpha).round().clamp(0.0, 92.0) as u8;
                            let mut eq_bars = div()
                                .flex()
                                .items_center()
                                .justify_center()
                                .gap(px(2.5))
                                .h(px(16.0));
                            for i in 0..5usize {
                                let ph = wave_loader_t * 6.8 + i as f32 * 0.85;
                                let h = if anim_on {
                                    5.0 + ((ph.sin() * 0.5 + 0.5).powf(1.25)) * 11.0
                                } else {
                                    8.0 + (i % 2) as f32 * 4.0
                                };
                                let bar_a = (165.0 + ((ph.sin() * 0.5 + 0.5) * 80.0))
                                    .round()
                                    .clamp(0.0, 250.0) as u8;
                                eq_bars = eq_bars.child(
                                    div()
                                        .w(px(3.0))
                                        .h(px(h))
                                        .rounded(px(99.0))
                                        .bg(rgba_u8(255, 255, 255, bar_a)),
                                );
                            }
                            let track_w = 152.0f32;
                            let pill_w = 48.0f32;
                            let travel = track_w - pill_w;
                            let glide = if anim_on {
                                (wave_loader_t * 2.15).sin() * 0.5 + 0.5
                            } else {
                                0.5
                            };
                            let pill_left = travel * glide;
                            div()
                                .flex()
                                .flex_col()
                                .items_center()
                                .gap(px(6.0))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(8.0))
                                        .child(eq_bars)
                                        .child(
                                            div()
                                                .relative()
                                                .top(px(wave_phrase_y))
                                                .child(
                                                    div()
                                                        .absolute()
                                                        .top(px(1.0))
                                                        .left(px(0.0))
                                                        .text_xs()
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .text_color(rgba_u8(0, 0, 0, sh_a))
                                                        .child(wave_status.clone()),
                                                )
                                                .child(
                                                    div()
                                                        .relative()
                                                        .text_xs()
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .text_color(rgba_u8(248, 248, 250, fg_a))
                                                        .child(wave_status),
                                                ),
                                        ),
                                )
                                .child(
                                    div()
                                        .relative()
                                        .w(px(track_w))
                                        .h(px(2.5))
                                        .rounded(px(99.0))
                                        .bg(rgba_u8(255, 255, 255, 42))
                                        .overflow_hidden()
                                        .child(
                                            div()
                                                .absolute()
                                                .top(px(0.0))
                                                .left(px(pill_left))
                                                .w(px(pill_w))
                                                .h(px(2.5))
                                                .rounded(px(99.0))
                                                .bg(rgba_u8(255, 255, 255, 212)),
                                        ),
                                )
                        } else {
                            div()
                                .flex()
                                .flex_col()
                                .items_center()
                                .child(
                                    div()
                                        .relative()
                                        .child(
                                            div()
                                                .absolute()
                                                .top(px(1.0))
                                                .left(px(0.0))
                                                .text_xs()
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(rgba_u8(0, 0, 0, 88))
                                                .child(wave_status.clone()),
                                        )
                                        .child(
                                            div()
                                                .relative()
                                                .text_xs()
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(hero_sub_fg)
                                                .child(wave_status),
                                        ),
                                )
                        }),
                )
                .child(wave_play_slot)
                .child(secondary_controls),
        );

    body_inner = body_inner.child(hero);

    let tile_bg = if pal.is_light {
        let c = rc_ui_core::theme::adaptive_tint_rgb(252, pal.accent_rgb, 0.08, None);
        rgba_u8(c[0], c[1], c[2], 144)
    } else {
        pal.surface
    };
    let tile_hover = if pal.is_light {
        let c = rc_ui_core::theme::adaptive_tint_rgb(255, pal.accent_rgb, 0.10, None);
        rgba_u8(c[0], c[1], c[2], 208)
    } else {
        pal.surface_hover
    };

    // «Далее в волне»: balanced row packing (no orphan 3+1 tiles) + smooth staggered animation
    // on wave toggle, style change, or queue refresh.
    let wave_has_items = snap.personal_wave && snap.queue.len() > snap.queue_index + 1;
    let upcoming: Vec<Track> = if wave_has_items {
        snap.queue
            .iter()
            .skip(snap.queue_index + 1)
            .take(6)
            .cloned()
            .collect()
    } else {
        Vec::new()
    };
    let wave_sig = {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        format!(
            "{:?}:{:?}:{:?}",
            snap.wave_filter.character, snap.wave_filter.mood, snap.wave_filter.language
        )
        .hash(&mut h);
        for t in &upcoming {
            t.id.hash(&mut h);
        }
        h.finish()
    };
    let (wave_section_t, wave_swap_t, wave_anim_active) = {
        let mut st = wave_upnext_store().lock();
        let now = Instant::now();
        let dt = now.duration_since(st.last_tick).as_secs_f32().clamp(0.001, 0.05);
        st.last_tick = now;
        let show = !upcoming.is_empty();
        if !anim_on {
            st.was_visible = show;
            st.signature = wave_sig;
            st.section_t = if show { 1.0 } else { 0.0 };
            st.swap_t = 1.0;
            (st.section_t, st.swap_t, false)
        } else {
            if show && !st.was_visible {
                st.section_t = 0.0;
                st.swap_t = 0.0;
                st.signature = wave_sig;
            } else if show && wave_sig != st.signature {
                st.signature = wave_sig;
                st.swap_t = 0.0;
            }
            st.was_visible = show;
            let mut active = false;
            if show {
                if st.section_t < 1.0 {
                    st.section_t = (st.section_t + dt / 0.34).min(1.0);
                    active = true;
                }
                if st.swap_t < 1.0 {
                    st.swap_t = (st.swap_t + dt / 0.50).min(1.0);
                    active = true;
                }
            } else if st.section_t > 0.0 {
                st.section_t = (st.section_t - dt / 0.22).max(0.0);
                active = true;
            }
            (st.section_t, st.swap_t, active)
        }
    };
    WAVE_UPNEXT_ANIM_ACTIVE.store(wave_anim_active, std::sync::atomic::Ordering::Release);

    if !upcoming.is_empty() && wave_section_t > 0.01 {
        let n = upcoming.len();
        // Choose balanced row splits so there is NEVER a lonely 3+1 orphan tile!
        let row_slices: Vec<(usize, usize)> = if stage_w < 740.0 {
            match n {
                1 => vec![(0, 1)],
                2 => vec![(0, 2)],
                3 => vec![(0, 2), (2, 3)],
                4 => vec![(0, 2), (2, 4)],
                5 => vec![(0, 2), (2, 4), (4, 5)],
                _ => vec![(0, 2), (2, 4), (4, 6)],
            }
        } else {
            match n {
                1 => vec![(0, 1)],
                2 => vec![(0, 2)],
                3 => vec![(0, 3)],
                4 => vec![(0, 2), (2, 4)],
                5 => vec![(0, 3), (3, 5)],
                _ => vec![(0, 3), (3, 6)],
            }
        };

        let acc = pal.accent_rgb;
        let sec_ease = wave_ease_out(wave_section_t);
        let mut grid = div().w_full().py(px(4.0)).flex().flex_col().gap(px(12.0));
        for (start, end) in row_slices {
            let mut row = div().w_full().flex().gap(px(14.0));
            for (u_idx, trk) in upcoming.iter().enumerate().take(end).skip(start) {
                let target_idx = snap.queue_index + 1 + u_idx;
                let target_tid = trk.id;
                let tr_ctx = trk.clone();
                let unavailable = snap.is_track_unavailable(trk.id);
                let artist_id = trk.user.id;
                let art_url = trk.small_artwork_url().unwrap_or_default();
                let art = app.images.get_or_load(&art_url);
                let hov_url = art_url.clone();

                let hkey = hover_key("wave_up_tile", u_idx);
                let ht = hover_progress(hkey, 135.0, anim_on);
                let stagger = (u_idx as f32) * 0.085;
                let local_t = ((wave_swap_t - stagger) / (1.0_f32 - 0.085 * 5.0).max(0.35)).clamp(0.0, 1.0);
                let tile_ease = wave_ease_out(local_t);
                let tile_y = (1.0 - tile_ease) * 10.0;

                let tile_glass_bg = linear_gradient(
                    135.0,
                    linear_color_stop(
                        rgba_u8(
                            acc[0],
                            acc[1],
                            acc[2],
                            (if pal.is_light { 36.0 } else { 52.0 }
                                + ht * if pal.is_light { 18.0 } else { 24.0 })
                            .round() as u8,
                        ),
                        0.0,
                    ),
                    linear_color_stop(lerp_rgba(pal.glass, pal.glass_elevated, ht * 0.45), 0.72),
                );
                let tile_rim = lerp_rgba(
                    pal.glass_rim,
                    rgba_u8(acc[0], acc[1], acc[2], if pal.is_light { 96 } else { 118 }),
                    ht * 0.55,
                );

                let mut tile = div()
                    .id(("wave_up", u_idx))
                    .relative()
                    .top(px(tile_y))
                    .flex_1()
                    .min_w_0()
                    .h(px(64.0))
                    .px(px(8.0))
                    .rounded(px(16.0))
                    .border_1()
                    .border_color(if pal.is_legacy { transp } else { tile_rim })
                    .opacity(if unavailable { tile_ease * 0.48 } else { tile_ease })
                    .cursor_pointer()
                    .on_hover(cx.listener(move |this, h: &bool, _, cx| {
                        set_hover_state(hkey, *h);
                        if *h {
                            this.set_hovered_cover_url(&hov_url);
                        } else {
                            this.clear_hovered_cover();
                        }
                        cx.notify();
                    }))
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .overflow_hidden()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let jump_idx = if this.hub.jam_is_host() { u_idx } else { target_idx };
                        this.player_jump_to_queue_index(jump_idx, Some(target_tid));
                        cx.notify();
                    }))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, ev: &gpui::MouseDownEvent, _, cx| {
                            this.open_track_context_menu(tr_ctx.clone(), ev.position);
                            cx.stop_propagation();
                            cx.notify();
                        }),
                    );
                if pal.is_legacy {
                    tile = tile.bg(lerp_rgba(tile_bg, tile_hover, ht));
                } else {
                    tile = tile.bg(tile_glass_bg).shadow(vec![gpui::BoxShadow {
                        color: rgba_u8(
                            0,
                            0,
                            0,
                            (if pal.is_light { 14.0 } else { 36.0 } + ht * 18.0).round() as u8,
                        )
                        .into(),
                        offset: gpui::point(px(0.0), px(4.0 + ht * 2.0)),
                        blur_radius: px(16.0 + ht * 4.0),
                        spread_radius: px(0.0),
                        inset: false,
                    }]);
                }
                tile = tile
                    .child(artwork_box(art, 48.0, 10.0, pal))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .w_full()
                                    .flex()
                                    .items_center()
                                    .gap(px(4.0))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .font_family("Golos Text")
                                            .text_xs()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(pal.text_primary)
                                            .whitespace_nowrap()
                                            .overflow_hidden()
                                            .truncate()
                                            .child(trk.title.clone()),
                                    )
                                    .children(if unavailable {
                                        Some(unavailable_badge(pal))
                                    } else {
                                        None
                                    }),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .min_w_0()
                                    .flex()
                                    .items_center()
                                    .child(crate::views::artist_name_link(
                                        ("wave_up_art", u_idx),
                                        crate::views::hover_key("wave_up_art", u_idx),
                                        trk.user.display_name().to_string(),
                                        artist_id,
                                        12.0,
                                        FontWeight::NORMAL,
                                        pal.text_secondary,
                                        pal.text_primary,
                                        pal,
                                        app.hub.prefs.animations_enabled
                                            && !app.hub.prefs.performance_profile.is_lite(),
                                        cx,
                                    )),
                            ),
                    );
                row = row.child(tile);
            }
            grid = grid.child(row);
        }
        body_inner = body_inner.child(
            div()
                .relative()
                .top(px((1.0 - sec_ease) * 12.0))
                .opacity(sec_ease)
                .w_full()
                .flex()
                .flex_col()
                .gap(px(10.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .font_family("Golos Text")
                                .text_base()
                                .font_weight(FontWeight::BOLD)
                                .text_color(pal.text_primary)
                                .child(loc("Up next in Wave", "Далее в волне")),
                        ),
                )
                .child(grid),
        );
    }

    // Quick 2-row recent / liked borderless tiles
    let quick_tracks: Vec<Track> = if !app.hub.history.is_empty() {
        app.hub.history.iter().take(6).cloned().collect()
    } else if !app.hub.likes.is_empty() {
        app.hub.likes.iter().take(6).cloned().collect()
    } else {
        app.hub
            .home_shelves
            .iter()
            .flat_map(|s| s.tracks.iter())
            .take(6)
            .cloned()
            .collect()
    };
    if !quick_tracks.is_empty() {
        let acc = pal.accent_rgb;
        let mut grid = div().w_full().py(px(4.0)).flex().flex_col().gap(px(12.0));
        for row_idx in 0..2 {
            let start = row_idx * 3;
            if start >= quick_tracks.len() {
                break;
            }
            let end = (start + 3).min(quick_tracks.len());
            let mut row = div().w_full().flex().gap(px(14.0));
            for idx in start..end {
                let trk = &quick_tracks[idx];
                let tr_ctx = trk.clone();
                let unavailable = snap.is_track_unavailable(trk.id);
                let artist_id = trk.user.id;
                let art_url = trk.small_artwork_url().unwrap_or_default();
                let art = app.images.get_or_load(&art_url);
                let hov_url = art_url.clone();
                let q_play = quick_tracks.clone();
                let active = snap.current_track.as_ref().is_some_and(|c| c.id == trk.id);
                let hkey = hover_key("quick_trk_tile", idx);
                let ht = hover_progress(hkey, 135.0, anim_on);
                let tile_glass_bg = linear_gradient(
                    135.0,
                    linear_color_stop(
                        rgba_u8(
                            acc[0],
                            acc[1],
                            acc[2],
                            (if active {
                                if pal.is_light { 62.0 } else { 80.0 }
                            } else if pal.is_light {
                                36.0
                            } else {
                                52.0
                            } + ht * if pal.is_light { 18.0 } else { 24.0 })
                            .round() as u8,
                        ),
                        0.0,
                    ),
                    linear_color_stop(lerp_rgba(pal.glass, pal.glass_elevated, ht * 0.45), 0.72),
                );
                let tile_rim = if active {
                    pal.accent
                } else {
                    lerp_rgba(
                        pal.glass_rim,
                        rgba_u8(acc[0], acc[1], acc[2], if pal.is_light { 96 } else { 118 }),
                        ht * 0.55,
                    )
                };
                let mut tile = div()
                    .id(("quick_trk", idx))
                    .flex_1()
                    .min_w_0()
                    .h(px(64.0))
                    .px(px(8.0))
                    .rounded(px(16.0))
                    .border_1()
                    .border_color(if pal.is_legacy {
                        if active { pal.accent } else { transp }
                    } else {
                        tile_rim
                    })
                    .cursor_pointer()
                    .on_hover(cx.listener(move |this, h: &bool, _, cx| {
                        set_hover_state(hkey, *h);
                        if *h {
                            this.set_hovered_cover_url(&hov_url);
                        } else {
                            this.clear_hovered_cover();
                        }
                        cx.notify();
                    }))
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .overflow_hidden()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.player_play_queue(q_play.clone(), idx);
                        cx.notify();
                    }))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, ev: &gpui::MouseDownEvent, _, cx| {
                            this.open_track_context_menu(tr_ctx.clone(), ev.position);
                            cx.stop_propagation();
                            cx.notify();
                        }),
                    );
                if pal.is_legacy {
                    tile = tile.bg(if active {
                        pal.accent_soft
                    } else {
                        lerp_rgba(tile_bg, tile_hover, ht)
                    });
                } else {
                    tile = tile.bg(tile_glass_bg).shadow(vec![gpui::BoxShadow {
                        color: rgba_u8(
                            0,
                            0,
                            0,
                            (if pal.is_light { 14.0 } else { 36.0 } + ht * 18.0).round() as u8,
                        )
                        .into(),
                        offset: gpui::point(px(0.0), px(4.0 + ht * 2.0)),
                        blur_radius: px(16.0 + ht * 4.0),
                        spread_radius: px(0.0),
                        inset: false,
                    }]);
                }
                tile = tile
                    .child(artwork_box(art, 48.0, 10.0, pal))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .w_full()
                                    .flex()
                                    .items_center()
                                    .gap(px(4.0))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .text_xs()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(pal.text_primary)
                                            .whitespace_nowrap()
                                            .overflow_hidden()
                                            .truncate()
                                            .child(trk.title.clone()),
                                    )
                                    .children(if unavailable {
                                        Some(unavailable_badge(pal))
                                    } else {
                                        None
                                    }),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .min_w_0()
                                    .flex()
                                    .items_center()
                                    .child(crate::views::artist_name_link(
                                        ("quick_trk_art", idx),
                                        crate::views::hover_key("quick_trk_art", idx),
                                        trk.user.display_name().to_string(),
                                        artist_id,
                                        12.0,
                                        FontWeight::NORMAL,
                                        pal.text_secondary,
                                        pal.text_primary,
                                        pal,
                                        app.hub.prefs.animations_enabled
                                            && !app.hub.prefs.performance_profile.is_lite(),
                                        cx,
                                    )),
                            ),
                    );
                if unavailable {
                    tile = tile.opacity(0.48);
                }
                row = row.child(tile);
            }
            for _ in (end - start)..3 {
                row = row.child(div().flex_1().min_w_0());
            }
            grid = grid.child(row);
        }
        let quick_header = if !app.hub.history.is_empty() {
            loc("Recently played", "Недавние")
        } else if !app.hub.likes.is_empty() {
            loc("From your likes", "Из лайков")
        } else {
            loc("Quick picks", "Быстрый выбор")
        };
        body_inner = body_inner.child(
            div()
                .w_full()
                .flex()
                .flex_col()
                .gap(px(10.0))
                .pt(px(8.0))
                .child(
                    div()
                        .font_family("Golos Text")
                        .text_base()
                        .font_weight(FontWeight::BOLD)
                        .text_color(pal.text_primary)
                        .child(quick_header),
                )
                .child(grid),
        );
    }

    if let Some(ref err) = app.hub.home_error {
        body_inner = body_inner.child(
            div()
                .flex()
                .items_center()
                .gap(px(10.0))
                .child(div().flex_1().min_w_0().text_xs().text_color(pal.err_red).child(err.clone()))
                .child(
                    action_pill(
                        "home_retry_btn",
                        loc("Retry", "Повторить"),
                        pal.surface,
                        pal.text_primary,
                        pal,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.hub.home_error = None;
                        this.hub.load_home();
                        cx.notify();
                    })),
                ),
        );
    }
    if app.hub.loading_home && app.hub.home_shelves.is_empty() {
        body_inner = body_inner.child(
            div()
                .text_sm()
                .text_color(pal.text_secondary)
                .child(loc("Loading mixes and picks…", "Загрузка миксов и подборок…")),
        );
    } else if !app.hub.loading_home && app.hub.home_shelves.is_empty() && app.hub.home_error.is_none() {
        body_inner = body_inner.child(
            div()
                .flex()
                .items_center()
                .gap(px(10.0))
                .child(
                    div()
                        .text_sm()
                        .text_color(pal.text_secondary)
                        .child(loc(
                            "Could not load mixes yet. Check network or try again.",
                            "Подборки пока не загрузились. Проверь сеть и попробуй снова.",
                        )),
                )
                .child(
                    action_pill(
                        "home_empty_retry_btn",
                        loc("Retry", "Повторить"),
                        pal.surface,
                        pal.text_primary,
                        pal,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.hub.load_home();
                        cx.notify();
                    })),
                ),
        );
    }

    let mut shown_mix_keys: HashSet<String> = HashSet::new();
    let mut seen_home_tracks: HashSet<u64> = HashSet::new();
    let cur_id = snap.current_track.as_ref().map(|t| t.id);

    // Viewport-aware culling so off-screen shelves and horizontal tiles cost ~0 CPU/GPU per frame.
    const TILE_W: f32 = 156.0;
    const TILE_GAP: f32 = 18.0;
    const TILE_STRIDE: f32 = TILE_W + TILE_GAP;
    const ROW_H_EST: f32 = 229.0;
    const SHELF_HDR_H: f32 = 28.0;
    const SHELF_GAP: f32 = 12.0;
    const SECTION_GAP: f32 = 26.0;
    let scroll_y = hero_scroll_y;
    let view_h = app.viewport_size[1].max(480.0);
    let v_overscan = 180.0_f32;
    let vis_top = (scroll_y - v_overscan).max(0.0);
    let vis_bot = scroll_y + view_h + v_overscan;
    let mut cursor_y = 76.0 + 290.0 + SECTION_GAP + if !upcoming.is_empty() { 180.0 } else { 0.0 } + 160.0;

    let horiz_range = |scroll_x: f32, total: usize| -> (usize, usize) {
        let first = ((scroll_x / TILE_STRIDE).floor() as isize - 1).max(0) as usize;
        let vis_count = (stage_w / TILE_STRIDE).ceil() as usize + 2;
        let end = (first + vis_count).min(total);
        (first.min(end), end)
    };
    let push_h_spacer = |tiles: &mut Vec<AnyElement>, count: usize| {
        if count > 0 {
            let w = (count as f32 * TILE_STRIDE - TILE_GAP).max(0.0);
            if w > 0.5 {
                tiles.push(div().w(px(w)).h(px(1.0)).flex_shrink_0().into_any_element());
            }
        }
    };

    // 1. SoundCloud Mixes horizontal shelf (zero deep clone of off-screen playlists!)
    {
        let mut mix_refs: Vec<(usize, usize)> = Vec::new();
        for (s_i, shelf) in app.hub.home_shelves.iter().enumerate() {
            for (p_i, pl) in shelf.playlists.iter().enumerate() {
                let is_sys = pl.kind.as_deref() == Some("system-playlist")
                    || pl.urn.as_deref().is_some_and(|u| u.contains("system-playlists"));
                if is_sys {
                    let key = pl.urn.clone().unwrap_or_else(|| pl.id.to_string());
                    if shown_mix_keys.insert(key) {
                        mix_refs.push((s_i, p_i));
                        if mix_refs.len() >= 16 {
                            break;
                        }
                    }
                }
            }
            if mix_refs.len() >= 16 {
                break;
            }
        }
        if !mix_refs.is_empty() {
            let sec_h = SHELF_HDR_H + SHELF_GAP + ROW_H_EST;
            let in_view = cursor_y + sec_h >= vis_top && cursor_y <= vis_bot;
            if in_view {
                let total = mix_refs.len();
                let sx = (-app.smooth_scroll.current_x("home_mixes_row")).max(0.0);
                let (first, end) = horiz_range(sx, total);
                let mut tiles = Vec::with_capacity((end - first) + 2);
                push_h_spacer(&mut tiles, first);
                let vis_pls: Vec<Arc<rc_core::Playlist>> = mix_refs[first..end]
                    .iter()
                    .map(|&(s_i, p_i)| Arc::new(app.hub.home_shelves[s_i].playlists[p_i].clone()))
                    .collect();
                for (offset, pl) in vis_pls.into_iter().enumerate() {
                    let p_idx = first + offset;
                    if pl.best_artwork_url().is_none() {
                        app.hub.request_home_playlist_details(&pl);
                    }
                    let owner = pl.user.display_name().to_string();
                    let cnt = pl.track_count.max(pl.tracks.len() as u64);
                    let sub = if cnt > 0 { format!("{owner} · {cnt} {}", loc("tr.", "тр.")) } else { owner };
                    tiles.push(borderless_playlist_tile_arc(
                        app,
                        "mix_tile",
                        p_idx,
                        pl,
                        sub,
                        TILE_W,
                        pal,
                        cx,
                    ));
                }
                push_h_spacer(&mut tiles, total.saturating_sub(end));
                let row = horizontal_shelf_scroll(
                    app,
                    "home_mixes_row",
                    "home_mixes_row",
                    TILE_GAP,
                    6.0,
                    cx,
                    tiles,
                );
                body_inner = body_inner.child(
                    div()
                        .w_full()
                        .flex()
                        .flex_col()
                        .gap(px(SHELF_GAP))
                        .child(shelf_header_with_arrows(
                            loc("SoundCloud mixes", "Миксы SoundCloud"),
                            "home_mixes_row",
                            "hmix_arr",
                            0,
                            pal,
                            cx,
                        ))
                        .child(row),
                );
            } else {
                body_inner = body_inner.child(div().w_full().h(px(sec_h)).flex_shrink_0());
            }
            cursor_y += sec_h + SECTION_GAP;
        }
    }

    // 2. Remaining SoundCloud shelves (index-collected to avoid cloning off-screen shelves!)
    let shelf_plans: Vec<(usize, String, Vec<usize>, Vec<usize>)> = app
        .hub
        .home_shelves
        .iter()
        .enumerate()
        .filter_map(|(s_idx, shelf)| {
            let pl_indices: Vec<usize> = shelf
                .playlists
                .iter()
                .enumerate()
                .filter(|(_, p)| {
                    !shown_mix_keys.contains(
                        p.urn
                            .as_deref()
                            .unwrap_or(""),
                    ) && !shown_mix_keys.contains(&p.id.to_string())
                })
                .map(|(i, _)| i)
                .take(16)
                .collect();
            let trk_indices: Vec<usize> = shelf
                .tracks
                .iter()
                .enumerate()
                .filter(|(_, t)| seen_home_tracks.insert(t.id))
                .map(|(i, _)| i)
                .take(16)
                .collect();
            if pl_indices.is_empty() && trk_indices.is_empty() {
                None
            } else {
                Some((s_idx, shelf.title.clone(), pl_indices, trk_indices))
            }
        })
        .collect();

    for (s_idx, shelf_title, pl_indices, trk_indices) in shelf_plans {
        let rows_count = usize::from(!pl_indices.is_empty()) + usize::from(!trk_indices.is_empty());
        let sec_h = SHELF_HDR_H + SHELF_GAP * rows_count as f32 + ROW_H_EST * rows_count as f32;
        let in_view = cursor_y + sec_h >= vis_top && cursor_y <= vis_bot;
        if !in_view {
            body_inner = body_inner.child(div().w_full().h(px(sec_h)).flex_shrink_0());
            cursor_y += sec_h + SECTION_GAP;
            continue;
        }
        let header_key: crate::smooth_scroll::ScrollKey = if !pl_indices.is_empty() {
            ("home_pl_h", s_idx).into()
        } else {
            ("home_trk_h", s_idx).into()
        };
        let mut sec = div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(SHELF_GAP))
            .child(shelf_header_with_arrows(
                shelf_title,
                header_key,
                "hsh_arr",
                s_idx,
                pal,
                cx,
            ));
        if !pl_indices.is_empty() {
            let total = pl_indices.len();
            let sx = (-app.smooth_scroll.current_x(("home_pl_h", s_idx))).max(0.0);
            let (first, end) = horiz_range(sx, total);
            let mut tiles = Vec::with_capacity((end - first) + 2);
            push_h_spacer(&mut tiles, first);
            let vis_pls: Vec<Arc<rc_core::Playlist>> = pl_indices[first..end]
                .iter()
                .map(|&pi| Arc::new(app.hub.home_shelves[s_idx].playlists[pi].clone()))
                .collect();
            for (offset, pl) in vis_pls.into_iter().enumerate() {
                let p_idx = first + offset;
                if pl.best_artwork_url().is_none() {
                    app.hub.request_home_playlist_details(&pl);
                }
                let owner = pl.user.display_name().to_string();
                let cnt = pl.track_count.max(pl.tracks.len() as u64);
                let sub = if cnt > 0 { format!("{owner} · {cnt} {}", loc("tr.", "тр.")) } else { owner };
                tiles.push(borderless_playlist_tile_arc(
                    app,
                    "home_pl",
                    s_idx * 100 + p_idx,
                    pl,
                    sub,
                    TILE_W,
                    pal,
                    cx,
                ));
            }
            push_h_spacer(&mut tiles, total.saturating_sub(end));
            let row = horizontal_shelf_scroll(
                app,
                ("home_pl_h", s_idx),
                ("home_pl_h", s_idx),
                TILE_GAP,
                6.0,
                cx,
                tiles,
            );
            sec = sec.child(row);
        }
        if !trk_indices.is_empty() {
            let total = trk_indices.len();
            let sx = (-app.smooth_scroll.current_x(("home_trk_h", s_idx))).max(0.0);
            let (first, end) = horiz_range(sx, total);
            let queue: Arc<Vec<Track>> = Arc::new(
                trk_indices
                    .iter()
                    .map(|&ti| app.hub.home_shelves[s_idx].tracks[ti].clone())
                    .collect(),
            );
            let mut tiles = Vec::with_capacity((end - first) + 2);
            push_h_spacer(&mut tiles, first);
            for t_idx in first..end {
                let trk = &queue[t_idx];
                let is_playing_t = cur_id == Some(trk.id);
                let unavail = snap.is_track_unavailable(trk.id);
                tiles.push(borderless_track_tile(
                    app,
                    "home_trk",
                    s_idx * 100 + t_idx,
                    trk,
                    Arc::clone(&queue),
                    TILE_W,
                    is_playing_t,
                    unavail,
                    pal,
                    cx,
                ));
            }
            push_h_spacer(&mut tiles, total.saturating_sub(end));
            let row = horizontal_shelf_scroll(
                app,
                ("home_trk_h", s_idx),
                ("home_trk_h", s_idx),
                TILE_GAP,
                6.0,
                cx,
                tiles,
            );
            sec = sec.child(row);
        }
        body_inner = body_inner.child(sec);
        cursor_y += sec_h + SECTION_GAP;
    }

    // 3. Offline Ready quick row if offline tracks exist
    let off_q = app.hub.offline_queue_arc();
    if !off_q.is_empty() {
        let sec_h = SHELF_HDR_H + SHELF_GAP + ROW_H_EST;
        let in_view = cursor_y + sec_h >= vis_top && cursor_y <= vis_bot;
        if in_view {
            let total = off_q.len().min(12);
            let sx = (-app.smooth_scroll.current_x("home_offline_row")).max(0.0);
            let (first, end) = horiz_range(sx, total);
            let mut tiles = Vec::with_capacity((end - first) + 2);
            push_h_spacer(&mut tiles, first);
            for idx in first..end {
                let trk = &off_q[idx];
                let is_playing_t = cur_id == Some(trk.id);
                let unavail = snap.is_track_unavailable(trk.id);
                tiles.push(borderless_track_tile(
                    app,
                    "home_off",
                    idx,
                    trk,
                    Arc::clone(&off_q),
                    TILE_W,
                    is_playing_t,
                    unavail,
                    pal,
                    cx,
                ));
            }
            push_h_spacer(&mut tiles, total.saturating_sub(end));
            let row = horizontal_shelf_scroll(
                app,
                "home_offline_row",
                "home_offline_row",
                TILE_GAP,
                6.0,
                cx,
                tiles,
            );
            body_inner = body_inner.child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(px(SHELF_GAP))
                    .child(shelf_header_with_arrows(
                        loc("Offline ready", "Готово оффлайн"),
                        "home_offline_row",
                        "hoff_arr",
                        0,
                        pal,
                        cx,
                    ))
                    .child(row),
            );
        } else {
            body_inner = body_inner.child(div().w_full().h(px(sec_h)).flex_shrink_0());
        }
    }

    let body_el = div()
        .id("home_scroll")
        .track_scroll(&home_scroll_h)
        .size_full()
        .min_w_0()
        .overflow_y_scroll()
        .overflow_x_hidden()
        .child(body_inner);
    body_el.into_any_element()
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wave_lava_palettes_are_normalized_and_mood_distinct() {
        let moods = [
            WaveMood::Any,
            WaveMood::Aggressive,
            WaveMood::Calm,
            WaveMood::Energetic,
            WaveMood::Happy,
            WaveMood::Sad,
        ];
        for mood in moods {
            let p = wave_lava_palette(mood, WaveCharacter::Balanced, None);
            for rgb in [
                p.liquid_top_norm(),
                p.liquid_bot_norm(),
                p.wax_hot_norm(),
                p.wax_cool_norm(),
                p.bulb_glow_norm(),
            ] {
                for ch in rgb {
                    assert!((0.0..=1.0).contains(&ch), "channel out of [0,1] for {mood:?}: {ch}");
                }
            }
        }
        for ch in WaveCharacter::ALL {
            let p = wave_lava_palette(WaveMood::Any, ch, None);
            for rgb in [
                p.liquid_top_norm(),
                p.liquid_bot_norm(),
                p.wax_hot_norm(),
                p.wax_cool_norm(),
                p.bulb_glow_norm(),
            ] {
                for v in rgb {
                    assert!((0.0..=1.0).contains(&v), "channel out of [0,1] for {ch:?}: {v}");
                }
            }
        }
        // No cover loaded -> falls back cleanly to WaveMood palettes.
        let agg = wave_lava_palette(WaveMood::Aggressive, WaveCharacter::Balanced, None);
        let calm = wave_lava_palette(WaveMood::Calm, WaveCharacter::Balanced, None);
        let ener = wave_lava_palette(WaveMood::Energetic, WaveCharacter::Balanced, None);
        assert!(agg.wax_hot[0] > agg.wax_hot[2], "Aggressive wax should be warm red-orange");
        assert!(calm.wax_hot[2] > calm.wax_hot[0], "Calm wax should be cool turquoise-lilac");
        assert!(ener.wax_cool[0] > ener.wax_cool[1], "Energetic wax should be plum-pink");
    }

    #[test]
    fn monochrome_covers_produce_pure_neutral_silver_not_mood_orange() {
        let assert_neutral = |name: &str, p: LavaPalette| {
            for (slot, rgb) in [
                ("liquid_top", p.liquid_top),
                ("liquid_bot", p.liquid_bot),
                ("wax_cool", p.wax_cool),
                ("wax_hot", p.wax_hot),
                ("bulb_glow", p.bulb_glow),
            ] {
                let spread = rgb[0].max(rgb[1]).max(rgb[2]) - rgb[0].min(rgb[1]).min(rgb[2]);
                assert!(
                    spread < 1.0,
                    "{name}.{slot} must be pure neutral (R≈G≈B), got {rgb:?}"
                );
            }
        };

        // Light / white cover (even with WaveMood::Aggressive + Favorite character).
        let light = wave_lava_palette(
            WaveMood::Aggressive,
            WaveCharacter::Favorite,
            Some(CoverColorClass::MonochromeLight),
        );
        assert_neutral("MonochromeLight", light);
        // Moderate peak so white title stays readable.
        assert!(light.wax_hot[0] <= 190.0 && light.wax_hot[0] >= 145.0, "got {:?}", light.wax_hot);

        // Dark B&W cover -> smoky silver, darker than pearl-silver light cover.
        let dark = wave_lava_palette(
            WaveMood::Aggressive,
            WaveCharacter::Discovery,
            Some(CoverColorClass::MonochromeDark),
        );
        assert_neutral("MonochromeDark", dark);
        assert!(dark.wax_hot[0] < light.wax_hot[0], "dark B&W should be smokier than white cover");

        // End-to-end from RGBA: pure white, white with small red-brown spot, dark B&W.
        let solid_rgba = |rgb: [u8; 3]| -> Vec<u8> {
            (0..(48 * 48)).flat_map(|_| [rgb[0], rgb[1], rgb[2], 255]).collect()
        };
        let white_rgba = solid_rgba([252, 252, 252]);
        assert_neutral(
            "pure_white_rgba",
            wave_lava_palette(
                WaveMood::Aggressive,
                WaveCharacter::Balanced,
                rc_ui_core::theme::classify_cover_colors(&white_rgba),
            ),
        );

        let mut white_red_spot = solid_rgba([248, 248, 248]);
        for y in 0..12 {
            for x in 0..12 {
                let off = (y * 48 + x) * 4;
                white_red_spot[off..off + 4].copy_from_slice(&[178, 52, 42, 255]);
            }
        }
        assert_neutral(
            "white_with_small_red_brown_spot",
            wave_lava_palette(
                WaveMood::Aggressive,
                WaveCharacter::Balanced,
                rc_ui_core::theme::classify_cover_colors(&white_red_spot),
            ),
        );

        let dark_bw_rgba = solid_rgba([24, 24, 25]);
        assert_neutral(
            "dark_bw_rgba",
            wave_lava_palette(
                WaveMood::Aggressive,
                WaveCharacter::Balanced,
                rc_ui_core::theme::classify_cover_colors(&dark_bw_rgba),
            ),
        );
    }

    #[test]
    fn cover_lava_palette_preserves_hue_family_for_blue_pink_green_and_red() {
        let check_hue = |name: &str, rgb: [f32; 3], lo: f32, hi: f32| {
            let (h, s, l) = rgb_to_hsl(rgb);
            assert!(
                (0.0..=1.0).contains(&s) && (0.05..=0.72).contains(&l),
                "{name}: unexpected s/l=({s:.3},{l:.3}) for rgb={rgb:?}"
            );
            let ok = if lo <= hi {
                (lo..=hi).contains(&h)
            } else {
                h >= lo || h <= hi
            };
            assert!(ok, "{name}: hue {h:.3} outside [{lo:.2}, {hi:.2}] for rgb={rgb:?}");
        };

        // Bright blue cover stays strictly blue/cyan/indigo (zero magenta, zero orange).
        let blue_pal = wave_lava_palette(
            WaveMood::Aggressive,
            WaveCharacter::Favorite,
            Some(CoverColorClass::Chromatic([26, 78, 224])),
        );
        check_hue("blue.liquid_top", blue_pal.liquid_top, 0.50, 0.68);
        check_hue("blue.liquid_bot", blue_pal.liquid_bot, 0.50, 0.68);
        check_hue("blue.wax_cool", blue_pal.wax_cool, 0.50, 0.68);
        check_hue("blue.wax_hot", blue_pal.wax_hot, 0.50, 0.68);
        check_hue("blue.bulb_glow", blue_pal.bulb_glow, 0.50, 0.68);
        assert!(blue_pal.wax_hot[2] > blue_pal.wax_hot[0]);
        assert!(blue_pal.bulb_glow[2] > blue_pal.bulb_glow[0]);

        // Pink cover stays pink/rose/crimson (never orange).
        let pink_pal = wave_lava_palette(
            WaveMood::Aggressive,
            WaveCharacter::Balanced,
            Some(CoverColorClass::Chromatic([238, 96, 162])),
        );
        check_hue("pink.wax_cool", pink_pal.wax_cool, 0.82, 0.99);
        check_hue("pink.wax_hot", pink_pal.wax_hot, 0.80, 0.99);
        check_hue("pink.bulb_glow", pink_pal.bulb_glow, 0.78, 0.99);

        // Green cover stays in green/emerald/jade/mint range.
        let green_pal = wave_lava_palette(
            WaveMood::Aggressive,
            WaveCharacter::Balanced,
            Some(CoverColorClass::Chromatic([36, 198, 92])),
        );
        check_hue("green.liquid_top", green_pal.liquid_top, 0.28, 0.48);
        check_hue("green.wax_cool", green_pal.wax_cool, 0.28, 0.48);
        check_hue("green.wax_hot", green_pal.wax_hot, 0.28, 0.48);
        check_hue("green.bulb_glow", green_pal.bulb_glow, 0.28, 0.48);

        // Red cover stays in red/vermilion/warm-orange range, never magenta.
        let red_pal = wave_lava_palette(
            WaveMood::Aggressive,
            WaveCharacter::Balanced,
            Some(CoverColorClass::Chromatic([220, 42, 36])),
        );
        check_hue("red.liquid_top", red_pal.liquid_top, 0.94, 0.12);
        check_hue("red.wax_cool", red_pal.wax_cool, 0.94, 0.12);
        check_hue("red.wax_hot", red_pal.wax_hot, 0.94, 0.12);
        check_hue("red.bulb_glow", red_pal.bulb_glow, 0.94, 0.12);
    }

    #[test]
    fn muted_warm_beige_cover_scales_saturation_calmly_and_matches_backdrop_hue() {
        let beige = [176, 152, 134];
        let (acc_h, acc_s, _) = rgb_to_hsl([beige[0] as f32, beige[1] as f32, beige[2] as f32]);
        let cls = CoverColorClass::Chromatic(beige);
        let pal = wave_lava_palette(WaveMood::Aggressive, WaveCharacter::Balanced, Some(cls));
        let bd = cls.backdrop_accent(false);
        let (bd_h, _, _) = rgb_to_hsl([bd[0] as f32, bd[1] as f32, bd[2] as f32]);
        assert!((bd_h - acc_h).abs() < 0.01);

        let (wax_h, wax_s, _) = rgb_to_hsl(pal.wax_hot);
        let (cool_h, cool_s, _) = rgb_to_hsl(pal.wax_cool);
        let (liq_h, liq_s, _) = rgb_to_hsl(pal.liquid_top);
        // Must stay calm and noble (NOT boosted to 0.68+ acid orange).
        assert!(
            wax_s < 0.50 && wax_s > acc_s,
            "muted beige wax_hot saturation should be restrained (~0.35-0.48), got {wax_s:.3}"
        );
        assert!(cool_s < 0.48, "muted beige wax_cool saturation too high: {cool_s:.3}");
        assert!(liq_s < 0.32, "muted beige liquid_top saturation too high: {liq_s:.3}");

        let hue_dist = |a: f32, b: f32| {
            let d = (a - b).abs();
            d.min(1.0 - d)
        };
        assert!(hue_dist(wax_h, bd_h) < 0.04, "wax_hot hue {wax_h:.3} drifted from backdrop {bd_h:.3}");
        assert!(hue_dist(cool_h, bd_h) < 0.02, "wax_cool hue {cool_h:.3} drifted from backdrop {bd_h:.3}");
        assert!(hue_dist(liq_h, bd_h) < 0.03, "liquid_top hue {liq_h:.3} drifted from backdrop {bd_h:.3}");
    }
}
