use gpui::{Rgba, WindowBackgroundAppearance, rgba};
use rc_ui_core::theme::{ClassicVariant, DwmBackdrop, UiMode, UiThemeState};

#[derive(Debug, Clone, Copy)]
pub struct GpuiPalette {
    pub is_light: bool,
    pub is_legacy: bool,
    pub bg: Rgba,
    pub sidebar_bg: Rgba,
    pub topbar_bg: Rgba,
    pub player_bg: Rgba,
    pub glass: Rgba,
    pub glass_elevated: Rgba,
    pub glass_rim: Rgba,
    pub card: Rgba,
    pub card_hover: Rgba,
    pub surface: Rgba,
    pub surface_hover: Rgba,
    pub border: Rgba,
    pub text_primary: Rgba,
    pub text_secondary: Rgba,
    pub text_muted: Rgba,
    pub accent: Rgba,
    pub accent_soft: Rgba,
    pub accent_rgb: [u8; 3],
    pub accent_fg: Rgba,
    pub pill_active_bg: Rgba,
    pub pill_active_fg: Rgba,
    pub sc_orange: Rgba,
    pub heart_red: Rgba,
    pub ok_green: Rgba,
    pub warn_amber: Rgba,
    pub err_red: Rgba,
    pub card_rounding: f32,
    pub btn_rounding: f32,
}

#[inline]
pub fn rgba_u8(r: u8, g: u8, b: u8, a: u8) -> Rgba {
    let v = ((r as u32) << 24) | ((g as u32) << 16) | ((b as u32) << 8) | (a as u32);
    rgba(v)
}

#[inline]
pub fn mix_rgb(a: [u8; 3], b: [u8; 3], t: f32) -> [u8; 3] {
    let t = t.clamp(0.0, 1.0);
    [
        (a[0] as f32 + (b[0] as f32 - a[0] as f32) * t).round() as u8,
        (a[1] as f32 + (b[1] as f32 - a[1] as f32) * t).round() as u8,
        (a[2] as f32 + (b[2] as f32 - a[2] as f32) * t).round() as u8,
    ]
}

#[inline]
pub fn contrast_fg(c: [u8; 3]) -> Rgba {
    let lum = 0.299 * c[0] as f32 + 0.587 * c[1] as f32 + 0.114 * c[2] as f32;
    if lum > 158.0 {
        rgba_u8(12, 14, 20, 255)
    } else {
        rgba_u8(255, 255, 255, 255)
    }
}

pub fn backdrop_appearance(
    theme: &UiThemeState,
    transparent_window: bool,
    safe_mode: bool,
) -> WindowBackgroundAppearance {
    if safe_mode {
        return WindowBackgroundAppearance::Opaque;
    }
    match theme.mode {
        UiMode::SoundCloudClassic => {
            if transparent_window {
                WindowBackgroundAppearance::Blurred
            } else {
                WindowBackgroundAppearance::Opaque
            }
        }
        UiMode::CustomGlassStudio => match theme.studio.dwm_backdrop {
            DwmBackdrop::Acrylic => WindowBackgroundAppearance::Blurred,
            DwmBackdrop::Mica => WindowBackgroundAppearance::MicaBackdrop,
            DwmBackdrop::Transparent => WindowBackgroundAppearance::Transparent,
            DwmBackdrop::Solid => WindowBackgroundAppearance::Opaque,
        },
    }
}

/// Strictly 2 themes: `Legacy` (SoundCloud Dark/Light) and `New` (`New Dark` graphite / `New Light` pearl).
/// Playing-track cover accent blends into both New Dark and New Light surfaces.
pub fn palette_from_theme(
    theme: &UiThemeState,
    dynamic_accent: Option<[u8; 4]>,
    transparent_window: bool,
    safe_mode: bool,
) -> GpuiPalette {
    let is_light = theme.classic_variant == ClassicVariant::Light;
    let is_legacy = theme.mode == UiMode::SoundCloudClassic;
    let heart_red = rgba_u8(255, 55, 95, 255); // Apple Music #FF375F
    let sc_orange = rgba_u8(255, 85, 0, 255);
    let ok_green = rgba_u8(52, 211, 153, 255);
    let warn_amber = rgba_u8(245, 180, 65, 255);
    let err_red = rgba_u8(248, 92, 108, 255);

    if is_legacy {
        return if is_light {
            GpuiPalette {
                is_light: true,
                is_legacy: true,
                bg: rgba_u8(250, 250, 252, 255),
                sidebar_bg: rgba_u8(243, 244, 247, 255),
                topbar_bg: rgba_u8(255, 255, 255, 255),
                player_bg: rgba_u8(248, 248, 251, 255),
                glass: rgba_u8(255, 255, 255, 245),
                glass_elevated: rgba_u8(242, 243, 247, 255),
                glass_rim: rgba_u8(18, 20, 26, 26),
                card: rgba_u8(255, 255, 255, 255),
                card_hover: rgba_u8(240, 241, 245, 255),
                surface: rgba_u8(236, 238, 243, 255),
                surface_hover: rgba_u8(224, 227, 235, 255),
                border: rgba_u8(18, 20, 26, 24),
                text_primary: rgba_u8(18, 18, 22, 255),
                text_secondary: rgba_u8(88, 94, 108, 255),
                text_muted: rgba_u8(126, 132, 146, 255),
                accent: sc_orange,
                accent_soft: rgba_u8(255, 85, 0, 28),
                accent_rgb: [255, 85, 0],
                accent_fg: rgba_u8(255, 255, 255, 255),
                pill_active_bg: rgba_u8(255, 85, 0, 255),
                pill_active_fg: rgba_u8(255, 255, 255, 255),
                sc_orange,
                heart_red,
                ok_green,
                warn_amber,
                err_red,
                card_rounding: 10.0,
                btn_rounding: 8.0,
            }
        } else {
            let bg_a = if transparent_window && !safe_mode { 226 } else { 255 };
            GpuiPalette {
                is_light: false,
                is_legacy: true,
                bg: rgba_u8(16, 16, 18, bg_a),
                sidebar_bg: rgba_u8(13, 13, 15, bg_a),
                topbar_bg: rgba_u8(18, 18, 21, bg_a),
                player_bg: rgba_u8(20, 20, 23, 250),
                glass: rgba_u8(24, 24, 28, 245),
                glass_elevated: rgba_u8(34, 34, 40, 250),
                glass_rim: rgba_u8(255, 255, 255, 24),
                card: rgba_u8(26, 26, 30, 245),
                card_hover: rgba_u8(38, 38, 44, 245),
                surface: rgba_u8(32, 32, 37, 245),
                surface_hover: rgba_u8(46, 46, 54, 250),
                border: rgba_u8(255, 255, 255, 22),
                text_primary: rgba_u8(255, 255, 255, 255),
                text_secondary: rgba_u8(170, 174, 184, 255),
                text_muted: rgba_u8(120, 125, 138, 255),
                accent: sc_orange,
                accent_soft: rgba_u8(255, 85, 0, 36),
                accent_rgb: [255, 85, 0],
                accent_fg: rgba_u8(255, 255, 255, 255),
                pill_active_bg: rgba_u8(255, 85, 0, 255),
                pill_active_fg: rgba_u8(255, 255, 255, 255),
                sc_orange,
                heart_red,
                ok_green,
                warn_amber,
                err_red,
                card_rounding: 10.0,
                btn_rounding: 8.0,
            }
        };
    }

    // Nimbus `New` theme: Graphite Obsidian Dark / Pearl Glass Light + cover accent blending
    let acc_rgb = dynamic_accent
        .map(|c| [c[0], c[1], c[2]])
        .unwrap_or_else(|| {
            if is_light {
                [88, 118, 212]
            } else {
                [142, 168, 240]
            }
        });
    let allow_transp = transparent_window && !safe_mode && theme.studio.dwm_backdrop != DwmBackdrop::Solid;

    if is_light {
        let base_bg = mix_rgb([238, 242, 249], acc_rgb, 0.22);
        let bg_a = if allow_transp { 226 } else { 255 };
        GpuiPalette {
            is_light: true,
            is_legacy: false,
            bg: rgba_u8(base_bg[0], base_bg[1], base_bg[2], bg_a),
            sidebar_bg: rgba_u8(250, 252, 255, 198),
            topbar_bg: rgba_u8(252, 253, 255, 0), // borderless hero bleed
            player_bg: rgba_u8(252, 254, 255, 182),
            glass: rgba_u8(255, 255, 255, 174),
            glass_elevated: rgba_u8(255, 255, 255, 232),
            glass_rim: rgba_u8(255, 255, 255, 215),
            card: rgba_u8(255, 255, 255, 168),
            card_hover: rgba_u8(255, 255, 255, 224),
            surface: rgba_u8(15, 23, 42, 16),
            surface_hover: rgba_u8(15, 23, 42, 28),
            border: rgba_u8(15, 23, 42, 24),
            text_primary: rgba_u8(16, 20, 30, 255),
            text_secondary: rgba_u8(74, 84, 108, 255),
            text_muted: rgba_u8(116, 126, 148, 255),
            accent: rgba_u8(acc_rgb[0], acc_rgb[1], acc_rgb[2], 255),
            accent_soft: rgba_u8(acc_rgb[0], acc_rgb[1], acc_rgb[2], 46),
            accent_rgb: acc_rgb,
            accent_fg: contrast_fg(acc_rgb),
            pill_active_bg: rgba_u8(16, 20, 30, 255),
            pill_active_fg: rgba_u8(255, 255, 255, 255),
            sc_orange: rgba_u8(16, 20, 30, 255),
            heart_red,
            ok_green: rgba_u8(22, 163, 108, 255),
            warn_amber: rgba_u8(202, 138, 4, 255),
            err_red: rgba_u8(225, 29, 72, 255),
            card_rounding: 18.0,
            btn_rounding: 12.0,
        }
    } else {
        // Sleek neutral charcoal-graphite dark with smooth cover-accent blending
        let base_bg = mix_rgb([10, 11, 16], acc_rgb, 0.10);
        let bg_a = if allow_transp { 226 } else { 255 };
        GpuiPalette {
            is_light: false,
            is_legacy: false,
            bg: rgba_u8(base_bg[0], base_bg[1], base_bg[2], bg_a),
            sidebar_bg: rgba_u8(18, 20, 28, 200),
            topbar_bg: rgba_u8(14, 16, 22, 0),
            player_bg: rgba_u8(22, 24, 34, 188),
            glass: rgba_u8(28, 30, 42, 168),
            glass_elevated: rgba_u8(48, 52, 70, 214),
            glass_rim: rgba_u8(255, 255, 255, 38),
            card: rgba_u8(255, 255, 255, 14),
            card_hover: rgba_u8(255, 255, 255, 26),
            surface: rgba_u8(255, 255, 255, 18),
            surface_hover: rgba_u8(255, 255, 255, 32),
            border: rgba_u8(255, 255, 255, 26),
            text_primary: rgba_u8(245, 247, 252, 255),
            text_secondary: rgba_u8(158, 168, 190, 255),
            text_muted: rgba_u8(112, 122, 144, 255),
            accent: rgba_u8(acc_rgb[0], acc_rgb[1], acc_rgb[2], 255),
            accent_soft: rgba_u8(acc_rgb[0], acc_rgb[1], acc_rgb[2], 46),
            accent_rgb: acc_rgb,
            accent_fg: contrast_fg(acc_rgb),
            pill_active_bg: rgba_u8(245, 247, 252, 255),
            pill_active_fg: rgba_u8(14, 16, 24, 255),
            sc_orange: rgba_u8(245, 247, 252, 255),
            heart_red,
            ok_green,
            warn_amber,
            err_red,
            card_rounding: 18.0,
            btn_rounding: 12.0,
        }
    }
}
