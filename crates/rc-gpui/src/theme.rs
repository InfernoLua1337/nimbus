use gpui::{Background, BoxShadow, Rgba, WindowBackgroundAppearance, linear_color_stop, linear_gradient, point, px, rgba};
use rc_ui_core::theme::{
    ClassicVariant, CoverColorClass, DwmBackdrop, UiMode, UiThemeState, adaptive_tint_rgb,
};

/// Shared cover-reactive glass chrome tokens so the bottom dock, Jam popover, context menu,
/// and modals all breathe seamlessly with the current track's cover accent (strictly neutral on B&W).
#[derive(Clone)]
pub struct ChromeGlass {
    pub bg: Background,
    pub rim: Rgba,
    pub subtle_fill: Rgba,
    pub subtle_hover: Rgba,
    pub divider: Rgba,
    pub header_wash: Background,
    pub shadows: Vec<BoxShadow>,
}

pub fn chrome_glass(pal: &GpuiPalette, alpha_scale: f32) -> ChromeGlass {
    let a = alpha_scale.clamp(0.0, 1.0);
    let acc = pal.accent_rgb;
    if pal.is_light {
        let top = adaptive_tint_rgb(253, acc, 0.08, None);
        let bot = adaptive_tint_rgb(236, acc, 0.14, None);
        let rim_rgb = adaptive_tint_rgb(20, acc, 0.16, None);
        let fill_rgb = adaptive_tint_rgb(16, acc, 0.14, None);
        let wash_l = adaptive_tint_rgb(acc[0].max(160), acc, 0.22, None);
        let wash_r = adaptive_tint_rgb(252, acc, 0.04, None);
        ChromeGlass {
            bg: linear_gradient(
                145.0,
                linear_color_stop(rgba_u8(top[0], top[1], top[2], (244.0 * a).round() as u8), 0.0),
                linear_color_stop(rgba_u8(bot[0], bot[1], bot[2], (248.0 * a).round() as u8), 1.0),
            ),
            rim: rgba_u8(rim_rgb[0], rim_rgb[1], rim_rgb[2], 32),
            subtle_fill: rgba_u8(fill_rgb[0], fill_rgb[1], fill_rgb[2], 14),
            subtle_hover: rgba_u8(fill_rgb[0], fill_rgb[1], fill_rgb[2], 24),
            divider: rgba_u8(rim_rgb[0], rim_rgb[1], rim_rgb[2], 22),
            header_wash: linear_gradient(
                120.0,
                linear_color_stop(rgba_u8(wash_l[0], wash_l[1], wash_l[2], 42), 0.0),
                linear_color_stop(rgba_u8(wash_r[0], wash_r[1], wash_r[2], 0), 1.0),
            ),
            shadows: vec![
                BoxShadow {
                    color: rgba_u8(0, 0, 0, (34.0 * a).round() as u8).into(),
                    offset: point(px(0.0), px(18.0)),
                    blur_radius: px(46.0),
                    spread_radius: px(0.0),
                    inset: false,
                },
                BoxShadow {
                    color: rgba_u8(0, 0, 0, (14.0 * a).round() as u8).into(),
                    offset: point(px(0.0), px(4.0)),
                    blur_radius: px(12.0),
                    spread_radius: px(0.0),
                    inset: false,
                },
                BoxShadow {
                    color: rgba_u8(255, 255, 255, (210.0 * a).round() as u8).into(),
                    offset: point(px(0.0), px(1.0)),
                    blur_radius: px(0.5),
                    spread_radius: px(0.0),
                    inset: true,
                },
            ],
        }
    } else {
        // Noticeable, refined cover-accent tinting matching the Nimbus dynamic background & "Top Result"
        let top = adaptive_tint_rgb(36, acc, 0.16, None);
        let bot = adaptive_tint_rgb(14, acc, 0.10, None);
        let rim_rgb = adaptive_tint_rgb(245, acc, 0.18, None);
        let fill_rgb = adaptive_tint_rgb(240, acc, 0.14, None);
        ChromeGlass {
            bg: linear_gradient(
                145.0,
                linear_color_stop(rgba_u8(top[0], top[1], top[2], (240.0 * a).round() as u8), 0.0),
                linear_color_stop(rgba_u8(bot[0], bot[1], bot[2], (246.0 * a).round() as u8), 1.0),
            ),
            rim: rgba_u8(rim_rgb[0], rim_rgb[1], rim_rgb[2], 36),
            subtle_fill: rgba_u8(fill_rgb[0], fill_rgb[1], fill_rgb[2], 14),
            subtle_hover: rgba_u8(fill_rgb[0], fill_rgb[1], fill_rgb[2], 26),
            divider: rgba_u8(rim_rgb[0], rim_rgb[1], rim_rgb[2], 20),
            header_wash: linear_gradient(
                120.0,
                linear_color_stop(rgba_u8(acc[0], acc[1], acc[2], 44), 0.0),
                linear_color_stop(rgba_u8(acc[0], acc[1], acc[2], 0), 1.0),
            ),
            shadows: vec![
                BoxShadow {
                    color: rgba_u8(0, 0, 0, (168.0 * a).round() as u8).into(),
                    offset: point(px(0.0), px(18.0)),
                    blur_radius: px(48.0),
                    spread_radius: px(0.0),
                    inset: false,
                },
                BoxShadow {
                    color: rgba_u8(0, 0, 0, (76.0 * a).round() as u8).into(),
                    offset: point(px(0.0), px(4.0)),
                    blur_radius: px(12.0),
                    spread_radius: px(0.0),
                    inset: false,
                },
                BoxShadow {
                    color: rgba_u8(rim_rgb[0], rim_rgb[1], rim_rgb[2], (34.0 * a).round() as u8).into(),
                    offset: point(px(0.0), px(1.0)),
                    blur_radius: px(0.5),
                    spread_radius: px(0.0),
                    inset: true,
                },
            ],
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct GpuiPalette {
    pub is_light: bool,
    pub is_legacy: bool,
    pub bg: Rgba,
    pub topbar_bg: Rgba,
    #[allow(dead_code)]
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
pub fn contrast_fg(c: [u8; 3]) -> Rgba {
    let lum = 0.299 * c[0] as f32 + 0.587 * c[1] as f32 + 0.114 * c[2] as f32;
    if lum > 158.0 {
        rgba_u8(18, 18, 18, 255)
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
    #[cfg(not(target_os = "windows"))]
    {
        if !transparent_window || theme.studio.dwm_backdrop == DwmBackdrop::Solid {
            return WindowBackgroundAppearance::Opaque;
        }
        return match theme.studio.dwm_backdrop {
            DwmBackdrop::Transparent => WindowBackgroundAppearance::Transparent,
            DwmBackdrop::Solid => WindowBackgroundAppearance::Opaque,
            DwmBackdrop::Acrylic | DwmBackdrop::Mica => WindowBackgroundAppearance::Blurred,
        };
    }
    #[cfg(target_os = "windows")]
    {
        // Windows 10's DWM `ACCENT_ENABLE_ACRYLICBLURBEHIND` stutters badly (~5-15 FPS)
        // when dragging or animating alongside WebView2/D3D11. Keep crisp opaque dark/light
        // surfaces on Win10; use native Acrylic/Mica on Win11+.
        let is_win11 = rc_ui_core::win_sys::is_windows_11();
        match theme.mode {
            UiMode::SoundCloudClassic => {
                if transparent_window && is_win11 {
                    WindowBackgroundAppearance::Blurred
                } else {
                    WindowBackgroundAppearance::Opaque
                }
            }
            UiMode::CustomGlassStudio => match theme.studio.dwm_backdrop {
                DwmBackdrop::Acrylic => {
                    if is_win11 {
                        WindowBackgroundAppearance::Blurred
                    } else {
                        WindowBackgroundAppearance::Opaque
                    }
                }
                DwmBackdrop::Mica => {
                    if is_win11 {
                        WindowBackgroundAppearance::MicaBackdrop
                    } else {
                        WindowBackgroundAppearance::Opaque
                    }
                }
                DwmBackdrop::Transparent => WindowBackgroundAppearance::Transparent,
                DwmBackdrop::Solid => WindowBackgroundAppearance::Opaque,
            },
        }
    }
}

/// Strictly canonical presets: `Legacy` (SoundCloud Dark/Light) and `Dark` / `Light` (plus optional Custom colors).
/// Computes the unified adaptive surface palette from pure neutral graphite/pearl (`R == G == B`)
/// softly tinted by the current `animated_accent` (and strictly 0% chromatic tint when settled on
/// `CoverColorClass::MonochromeLight` / `MonochromeDark`).
pub fn palette_from_theme(
    theme: &UiThemeState,
    dynamic_accent: Option<[u8; 4]>,
    cover_class: Option<CoverColorClass>,
    transparent_window: bool,
    safe_mode: bool,
) -> GpuiPalette {
    let is_light = if theme.studio.use_custom_colors && theme.mode == UiMode::CustomGlassStudio {
        theme.studio.is_light_base
    } else {
        theme.classic_variant == ClassicVariant::Light
    };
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
                heart_red,
                ok_green,
                warn_amber,
                err_red,
                card_rounding: 10.0,
                btn_rounding: 8.0,
            }
        };
    }

    // Custom user-defined theme palette (activated via theme editor or imported share key).
    if theme.studio.use_custom_colors {
        let s = &theme.studio;
        let mix_u8 = |a: u8, b: u8, t: f32| -> u8 {
            (a as f32 + (b as f32 - a as f32) * t)
                .round()
                .clamp(0.0, 255.0) as u8
        };
        let mix_rgb = |a: [u8; 3], b: [u8; 3], t: f32| -> [u8; 3] {
            [mix_u8(a[0], b[0], t), mix_u8(a[1], b[1], t), mix_u8(a[2], b[2], t)]
        };
        let base_acc = [s.accent_color[0], s.accent_color[1], s.accent_color[2]];
        let acc_rgb = if s.dynamic_album_accent {
            if let Some(dyn_c) = dynamic_accent {
                mix_rgb(base_acc, [dyn_c[0], dyn_c[1], dyn_c[2]], 0.55)
            } else {
                base_acc
            }
        } else {
            base_acc
        };
        let bg_rgb = [s.bg_tint[0], s.bg_tint[1], s.bg_tint[2]];
        let card_rgb = [s.card_tint[0], s.card_tint[1], s.card_tint[2]];
        let hover_target = [255, 255, 255];
        let card_hov_rgb = mix_rgb(card_rgb, hover_target, if is_light { 0.35 } else { 0.08 });
        let glass_rgb = mix_rgb(bg_rgb, card_rgb, 0.72);
        let glass_elev_rgb = mix_rgb(card_rgb, if is_light { [255, 255, 255] } else { acc_rgb }, if is_light { 0.25 } else { 0.14 });
        let surf_base = if is_light { [24, 24, 28] } else { [245, 245, 250] };
        let border_base = if is_light { [18, 18, 24] } else { [255, 255, 255] };
        let p_op = s.panel_opacity.clamp(0.18, 1.0);
        let b_op = s.border_opacity.clamp(0.02, 0.55);
        let card_r = s.card_rounding.clamp(4.0, 28.0);
        let btn_r = s.button_rounding.clamp(4.0, 24.0);
        let allow_transp =
            transparent_window && !safe_mode && s.dwm_backdrop != DwmBackdrop::Solid;
        let has_wp = s.wallpaper.kind != rc_ui_core::theme::WallpaperKind::Default;
        let bg_a = if has_wp {
            0
        } else if allow_transp {
            (218.0 * p_op).clamp(160.0, 240.0).round() as u8
        } else {
            255
        };
        let glass_a = (210.0 * p_op).clamp(96.0, 242.0).round() as u8;
        let card_a = (182.0 * p_op).clamp(72.0, 232.0).round() as u8;
        let border_a = (255.0 * b_op).clamp(12.0, 140.0).round() as u8;
        let rim_a = (border_a as f32 * 1.4).clamp(16.0, 160.0).round() as u8;
        let text_pri = [s.text_primary[0], s.text_primary[1], s.text_primary[2]];
        let text_sec = [s.text_secondary[0], s.text_secondary[1], s.text_secondary[2]];
        let text_mut = mix_rgb(text_sec, bg_rgb, 0.30);

        return GpuiPalette {
            is_light,
            is_legacy: false,
            bg: rgba_u8(bg_rgb[0], bg_rgb[1], bg_rgb[2], bg_a),
            topbar_bg: rgba_u8(bg_rgb[0], bg_rgb[1], bg_rgb[2], 0),
            player_bg: rgba_u8(glass_rgb[0], glass_rgb[1], glass_rgb[2], glass_a.max(180)),
            glass: rgba_u8(glass_rgb[0], glass_rgb[1], glass_rgb[2], glass_a),
            glass_elevated: rgba_u8(glass_elev_rgb[0], glass_elev_rgb[1], glass_elev_rgb[2], (glass_a as u16 + 24).min(246) as u8),
            glass_rim: rgba_u8(border_base[0], border_base[1], border_base[2], rim_a),
            card: rgba_u8(card_rgb[0], card_rgb[1], card_rgb[2], card_a),
            card_hover: rgba_u8(card_hov_rgb[0], card_hov_rgb[1], card_hov_rgb[2], (card_a as u16 + 34).min(238) as u8),
            surface: rgba_u8(surf_base[0], surf_base[1], surf_base[2], if is_light { 22 } else { 32 }),
            surface_hover: rgba_u8(surf_base[0], surf_base[1], surf_base[2], if is_light { 38 } else { 52 }),
            border: rgba_u8(border_base[0], border_base[1], border_base[2], border_a),
            text_primary: rgba_u8(text_pri[0], text_pri[1], text_pri[2], 255),
            text_secondary: rgba_u8(text_sec[0], text_sec[1], text_sec[2], 255),
            text_muted: rgba_u8(text_mut[0], text_mut[1], text_mut[2], 255),
            accent: rgba_u8(acc_rgb[0], acc_rgb[1], acc_rgb[2], 255),
            accent_soft: rgba_u8(acc_rgb[0], acc_rgb[1], acc_rgb[2], 54),
            accent_rgb: acc_rgb,
            accent_fg: contrast_fg(acc_rgb),
            pill_active_bg: rgba_u8(acc_rgb[0], acc_rgb[1], acc_rgb[2], 255),
            pill_active_fg: contrast_fg(acc_rgb),
            heart_red,
            ok_green: if is_light { rgba_u8(22, 163, 108, 255) } else { ok_green },
            warn_amber: if is_light { rgba_u8(202, 138, 4, 255) } else { warn_amber },
            err_red: if is_light { rgba_u8(225, 29, 72, 255) } else { err_red },
            card_rounding: card_r,
            btn_rounding: btn_r,
        };
    }

    // Nimbus `Dark` / `Light` theme: pure neutral graphite / pearl + unified adaptive tint from `animated_accent`
    let acc_rgb = dynamic_accent
        .map(|c| [c[0], c[1], c[2]])
        .unwrap_or_else(|| {
            if is_light {
                [144, 144, 144]
            } else {
                [112, 112, 112]
            }
        });
    let allow_transp =
        transparent_window && !safe_mode && theme.studio.dwm_backdrop != DwmBackdrop::Solid;
    let card_r = theme.studio.card_rounding.clamp(10.0, 28.0);
    let btn_r = theme.studio.button_rounding.clamp(8.0, 20.0);

    if is_light {
        // Airy Apple Liquid Glass light mode: let the track's blurred cover colors glow cleanly
        // through translucent pearl cards instead of washing everything in thick opaque gray.
        let base_bg = adaptive_tint_rgb(244, acc_rgb, 0.10, cover_class);
        let glass_rgb = adaptive_tint_rgb(252, acc_rgb, 0.045, cover_class);
        let glass_elev_rgb = adaptive_tint_rgb(254, acc_rgb, 0.07, cover_class);
        let card_rgb = adaptive_tint_rgb(253, acc_rgb, 0.035, cover_class);
        let card_hov_rgb = adaptive_tint_rgb(255, acc_rgb, 0.06, cover_class);
        let surface_rgb = adaptive_tint_rgb(24, acc_rgb, 0.08, cover_class);
        let surface_hov_rgb = adaptive_tint_rgb(24, acc_rgb, 0.12, cover_class);
        let border_rgb = adaptive_tint_rgb(24, acc_rgb, 0.10, cover_class);
        let rim_rgb = adaptive_tint_rgb(255, acc_rgb, 0.08, cover_class);
        let text_sec_rgb = adaptive_tint_rgb(68, acc_rgb, 0.05, cover_class);
        let text_mut_rgb = adaptive_tint_rgb(106, acc_rgb, 0.04, cover_class);
        let pill_act_rgb = adaptive_tint_rgb(22, acc_rgb, 0.12, cover_class);
        let bg_a = if allow_transp { 208 } else { 255 };
        GpuiPalette {
            is_light: true,
            is_legacy: false,
            bg: rgba_u8(base_bg[0], base_bg[1], base_bg[2], bg_a),
            topbar_bg: rgba_u8(base_bg[0], base_bg[1], base_bg[2], 0),
            player_bg: rgba_u8(glass_rgb[0], glass_rgb[1], glass_rgb[2], 212),
            glass: rgba_u8(glass_rgb[0], glass_rgb[1], glass_rgb[2], 136),
            glass_elevated: rgba_u8(glass_elev_rgb[0], glass_elev_rgb[1], glass_elev_rgb[2], 194),
            glass_rim: rgba_u8(rim_rgb[0], rim_rgb[1], rim_rgb[2], 112),
            card: rgba_u8(card_rgb[0], card_rgb[1], card_rgb[2], 124),
            card_hover: rgba_u8(card_hov_rgb[0], card_hov_rgb[1], card_hov_rgb[2], 178),
            surface: rgba_u8(surface_rgb[0], surface_rgb[1], surface_rgb[2], 18),
            surface_hover: rgba_u8(surface_hov_rgb[0], surface_hov_rgb[1], surface_hov_rgb[2], 34),
            border: rgba_u8(border_rgb[0], border_rgb[1], border_rgb[2], 26),
            text_primary: rgba_u8(18, 18, 22, 255),
            text_secondary: rgba_u8(text_sec_rgb[0], text_sec_rgb[1], text_sec_rgb[2], 255),
            text_muted: rgba_u8(text_mut_rgb[0], text_mut_rgb[1], text_mut_rgb[2], 255),
            accent: rgba_u8(acc_rgb[0], acc_rgb[1], acc_rgb[2], 255),
            accent_soft: rgba_u8(acc_rgb[0], acc_rgb[1], acc_rgb[2], 58),
            accent_rgb: acc_rgb,
            accent_fg: contrast_fg(acc_rgb),
            pill_active_bg: rgba_u8(pill_act_rgb[0], pill_act_rgb[1], pill_act_rgb[2], 255),
            pill_active_fg: rgba_u8(255, 255, 255, 255),
            heart_red,
            ok_green: rgba_u8(22, 163, 108, 255),
            warn_amber: rgba_u8(202, 138, 4, 255),
            err_red: rgba_u8(225, 29, 72, 255),
            card_rounding: card_r,
            btn_rounding: btn_r,
        }
    } else {
        // Clean deep graphite + subtle cover-accent tint (so the 3-color backdrop gradient shines through
        // frosted glass instead of washing every card, border, and label in one flat muddy hue).
        let base_bg = adaptive_tint_rgb(14, acc_rgb, 0.05, cover_class);
        let player_rgb = adaptive_tint_rgb(18, acc_rgb, 0.04, cover_class);
        let glass_rgb = adaptive_tint_rgb(26, acc_rgb, 0.04, cover_class);
        let glass_elev_rgb = adaptive_tint_rgb(50, acc_rgb, 0.09, cover_class);
        let card_rgb = adaptive_tint_rgb(26, acc_rgb, 0.035, cover_class);
        let card_hov_rgb = adaptive_tint_rgb(40, acc_rgb, 0.08, cover_class);
        let surface_rgb = adaptive_tint_rgb(78, acc_rgb, 0.06, cover_class);
        let surface_hov_rgb = adaptive_tint_rgb(104, acc_rgb, 0.09, cover_class);
        let border_rgb = adaptive_tint_rgb(230, acc_rgb, 0.08, cover_class);
        let rim_rgb = adaptive_tint_rgb(240, acc_rgb, 0.07, cover_class);
        let text_sec_rgb = adaptive_tint_rgb(178, acc_rgb, 0.03, cover_class);
        let text_mut_rgb = adaptive_tint_rgb(130, acc_rgb, 0.025, cover_class);
        let pill_act_rgb = adaptive_tint_rgb(244, acc_rgb, 0.06, cover_class);
        let bg_a = if allow_transp { 222 } else { 255 };
        GpuiPalette {
            is_light: false,
            is_legacy: false,
            bg: rgba_u8(base_bg[0], base_bg[1], base_bg[2], bg_a),
            topbar_bg: rgba_u8(base_bg[0], base_bg[1], base_bg[2], 0),
            player_bg: rgba_u8(player_rgb[0], player_rgb[1], player_rgb[2], 232),
            glass: rgba_u8(glass_rgb[0], glass_rgb[1], glass_rgb[2], 144),
            glass_elevated: rgba_u8(glass_elev_rgb[0], glass_elev_rgb[1], glass_elev_rgb[2], 196),
            glass_rim: rgba_u8(rim_rgb[0], rim_rgb[1], rim_rgb[2], 62),
            card: rgba_u8(card_rgb[0], card_rgb[1], card_rgb[2], 116),
            card_hover: rgba_u8(card_hov_rgb[0], card_hov_rgb[1], card_hov_rgb[2], 164),
            surface: rgba_u8(surface_rgb[0], surface_rgb[1], surface_rgb[2], 82),
            surface_hover: rgba_u8(surface_hov_rgb[0], surface_hov_rgb[1], surface_hov_rgb[2], 112),
            border: rgba_u8(border_rgb[0], border_rgb[1], border_rgb[2], 30),
            text_primary: rgba_u8(245, 245, 245, 255),
            text_secondary: rgba_u8(text_sec_rgb[0], text_sec_rgb[1], text_sec_rgb[2], 255),
            text_muted: rgba_u8(text_mut_rgb[0], text_mut_rgb[1], text_mut_rgb[2], 255),
            accent: rgba_u8(acc_rgb[0], acc_rgb[1], acc_rgb[2], 255),
            accent_soft: rgba_u8(acc_rgb[0], acc_rgb[1], acc_rgb[2], 46),
            accent_rgb: acc_rgb,
            accent_fg: contrast_fg(acc_rgb),
            pill_active_bg: rgba_u8(pill_act_rgb[0], pill_act_rgb[1], pill_act_rgb[2], 255),
            pill_active_fg: contrast_fg(pill_act_rgb),
            heart_red,
            ok_green,
            warn_amber,
            err_red,
            card_rounding: card_r,
            btn_rounding: btn_r,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn to_rgb8(c: Rgba) -> [u8; 3] {
        [
            (c.r * 255.0).round() as u8,
            (c.g * 255.0).round() as u8,
            (c.b * 255.0).round() as u8,
        ]
    }

    fn assert_neutral_rgb(name: &str, c: Rgba) {
        let rgb = to_rgb8(c);
        let spread = rgb[0].max(rgb[1]).max(rgb[2]) - rgb[0].min(rgb[1]).min(rgb[2]);
        assert_eq!(spread, 0, "{name} must be strictly neutral (R==G==B), got {rgb:?}");
    }

    #[test]
    fn adaptive_palette_is_warm_on_warm_cover_and_neutral_on_monochrome() {
        let mut theme = UiThemeState {
            mode: UiMode::CustomGlassStudio,
            classic_variant: ClassicVariant::Dark,
            ..Default::default()
        };

        // Warm beige-gold cover: surfaces MUST be warm (R > B), never cold-blue (B > R).
        let warm = [214, 178, 128, 255];
        let warm_pal = palette_from_theme(
            &theme,
            Some(warm),
            Some(CoverColorClass::Chromatic([214, 178, 128])),
            false,
            false,
        );
        for (name, c) in [
            ("player_bg", warm_pal.player_bg),
            ("glass", warm_pal.glass),
            ("glass_elevated", warm_pal.glass_elevated),
            ("card", warm_pal.card),
            ("card_hover", warm_pal.card_hover),
            ("surface", warm_pal.surface),
            ("surface_hover", warm_pal.surface_hover),
            ("border", warm_pal.border),
            ("glass_rim", warm_pal.glass_rim),
            ("pill_active_bg", warm_pal.pill_active_bg),
        ] {
            let rgb = to_rgb8(c);
            assert!(rgb[0] > rgb[2], "{name} should be warm-tinted (R > B), got {rgb:?}");
        }

        // Cool blue cover: surfaces follow cool hue (B > R).
        let cool = [64, 128, 224, 255];
        let cool_pal = palette_from_theme(
            &theme,
            Some(cool),
            Some(CoverColorClass::Chromatic([64, 128, 224])),
            false,
            false,
        );
        assert!(to_rgb8(cool_pal.glass_elevated)[2] > to_rgb8(cool_pal.glass_elevated)[0]);
        assert!(to_rgb8(cool_pal.surface)[2] > to_rgb8(cool_pal.surface)[0]);

        // MonochromeDark & MonochromeLight: strictly neutral grey (R == G == B).
        for cls in [CoverColorClass::MonochromeDark, CoverColorClass::MonochromeLight] {
            let acc = cls.backdrop_accent(false);
            let mono_pal = palette_from_theme(&theme, Some(acc), Some(cls), false, false);
            assert_neutral_rgb("player_bg", mono_pal.player_bg);
            assert_neutral_rgb("glass", mono_pal.glass);
            assert_neutral_rgb("glass_elevated", mono_pal.glass_elevated);
            assert_neutral_rgb("card", mono_pal.card);
            assert_neutral_rgb("card_hover", mono_pal.card_hover);
            assert_neutral_rgb("surface", mono_pal.surface);
            assert_neutral_rgb("surface_hover", mono_pal.surface_hover);
            assert_neutral_rgb("border", mono_pal.border);
            assert_neutral_rgb("glass_rim", mono_pal.glass_rim);
            assert_neutral_rgb("text_secondary", mono_pal.text_secondary);
            assert_neutral_rgb("text_muted", mono_pal.text_muted);
            assert_neutral_rgb("pill_active_bg", mono_pal.pill_active_bg);
        }

        // Light theme: warm cover warms surfaces, monochrome stays strictly neutral.
        theme.classic_variant = ClassicVariant::Light;
        let light_warm = palette_from_theme(
            &theme,
            Some(warm),
            Some(CoverColorClass::Chromatic([214, 178, 128])),
            false,
            false,
        );
        assert!(to_rgb8(light_warm.surface)[0] > to_rgb8(light_warm.surface)[2]);
        assert!(to_rgb8(light_warm.glass_elevated)[0] > to_rgb8(light_warm.glass_elevated)[2]);

        let light_mono = palette_from_theme(
            &theme,
            Some(CoverColorClass::MonochromeLight.backdrop_accent(true)),
            Some(CoverColorClass::MonochromeLight),
            false,
            false,
        );
        assert_neutral_rgb("light.glass", light_mono.glass);
        assert_neutral_rgb("light.glass_elevated", light_mono.glass_elevated);
        assert_neutral_rgb("light.surface", light_mono.surface);
        assert_neutral_rgb("light.surface_hover", light_mono.surface_hover);
        assert_neutral_rgb("light.border", light_mono.border);
    }
}
