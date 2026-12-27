pub mod auth;
pub mod overlays;
pub mod pages;
pub mod settings;
pub mod shell;

use crate::assets::icon_svg;
use crate::theme::{GpuiPalette, rgba_u8};
use gpui::{AnyElement, ElementId, FontWeight, Image, Rgba, SharedString, div, img, prelude::*, px};
use std::sync::Arc;

pub fn format_time_secs(secs: f64) -> String {
    let total = secs.max(0.0).round() as u64;
    let m = total / 60;
    let s = total % 60;
    format!("{m}:{s:02}")
}

pub fn format_time_ms(ms: u64) -> String {
    format_time_secs(ms as f64 / 1000.0)
}

pub fn format_compact_num(n: u64) -> String {
    if n >= 1_000_000 {
        format!("{:.1}M", n as f64 / 1_000_000.0)
    } else if n >= 1_000 {
        format!("{:.1}K", n as f64 / 1_000.0)
    } else {
        n.to_string()
    }
}

pub fn clean_toast_text(raw: &str) -> String {
    raw.replace("Related tracks: ", "")
        .replace("Stations based on ", "")
}

pub fn artwork_box(
    art: Option<Arc<Image>>,
    size_px: f32,
    rounding: f32,
    pal: &GpuiPalette,
) -> AnyElement {
    let base = div()
        .w(px(size_px))
        .h(px(size_px))
        .flex_shrink_0()
        .rounded(px(rounding))
        .overflow_hidden()
        .bg(pal.surface);
    if let Some(image) = art {
        base.child(
            img(image)
                .w(px(size_px))
                .h(px(size_px))
                .rounded(px(rounding)),
        )
        .into_any_element()
    } else {
        base.border_1()
            .border_color(pal.border)
            .flex()
            .items_center()
            .justify_center()
            .child(
                icon_svg("icons/nimbus.svg")
                    .size(px((size_px * 0.44).clamp(16.0, 64.0)))
                    .text_color(pal.text_muted),
            )
            .into_any_element()
    }
}

pub fn clean_playlist_title(raw: &str) -> &str {
    raw.strip_prefix("Related tracks: ")
        .or_else(|| raw.strip_prefix("Stations based on "))
        .unwrap_or(raw)
}

/// Crisp circular/rounded SVG icon button with smooth hover tint.
pub fn icon_btn(
    id: impl Into<ElementId>,
    icon_path: &'static str,
    btn_size: f32,
    icon_size: f32,
    fg: Rgba,
    bg: Rgba,
    hover_bg: Rgba,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .w(px(btn_size))
        .h(px(btn_size))
        .flex_shrink_0()
        .rounded(px(btn_size * 0.5))
        .bg(bg)
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .hover(move |s| s.bg(hover_bg))
        .child(icon_svg(icon_path).size(px(icon_size)).text_color(fg))
}

pub fn text_box_display(
    id: impl Into<ElementId>,
    value: &str,
    placeholder: &str,
    focused: bool,
    secret: bool,
    pal: &GpuiPalette,
) -> gpui::Stateful<gpui::Div> {
    let shown: SharedString = if value.is_empty() {
        placeholder.to_string().into()
    } else if secret {
        "•".repeat(value.chars().count().min(32)).into()
    } else {
        value.to_string().into()
    };
    let text_col = if value.is_empty() {
        pal.text_secondary
    } else {
        pal.text_primary
    };
    let border_col = if focused {
        rgba_u8(pal.accent_rgb[0], pal.accent_rgb[1], pal.accent_rgb[2], 180)
    } else {
        pal.border
    };
    div()
        .id(id)
        .h(px(36.0))
        .px(px(12.0))
        .rounded(px(pal.btn_rounding))
        .bg(pal.surface)
        .border_1()
        .border_color(border_col)
        .flex()
        .items_center()
        .overflow_hidden()
        .cursor_text()
        .text_sm()
        .text_color(text_col)
        .child(if focused {
            format!("{shown}|")
        } else {
            shown.to_string()
        })
}

pub fn action_pill(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    bg: Rgba,
    fg: Rgba,
    pal: &GpuiPalette,
) -> gpui::Stateful<gpui::Div> {
    let hover_bg = if pal.is_light {
        rgba_u8(15, 23, 42, 22)
    } else {
        rgba_u8(255, 255, 255, 32)
    };
    div()
        .id(id)
        .px(px(13.0))
        .py(px(7.0))
        .rounded(px(999.0))
        .bg(bg)
        .border_1()
        .border_color(pal.border)
        .text_xs()
        .font_weight(FontWeight::MEDIUM)
        .text_color(fg)
        .cursor_pointer()
        .hover(move |s| s.bg(hover_bg))
        .flex()
        .items_center()
        .justify_center()
        .gap(px(6.0))
        .child(label.into())
}

pub fn section_card(pal: &GpuiPalette) -> gpui::Div {
    div()
        .w_full()
        .p(px(18.0))
        .rounded(px(pal.card_rounding))
        .bg(pal.card)
        .border_1()
        .border_color(pal.glass_rim)
        .flex()
        .flex_col()
        .gap(px(12.0))
}

/// Frosted Liquid Glass pill container with analytic D3D11 shadow & crisp specular rim.
pub fn glass_capsule(pal: &GpuiPalette, radius: f32) -> gpui::Div {
    let sh_alpha = if pal.is_light { 24 } else { 96 };
    div()
        .rounded(px(radius))
        .bg(pal.glass)
        .border_1()
        .border_color(pal.glass_rim)
        .shadow(vec![
            gpui::BoxShadow {
                color: rgba_u8(0, 0, 0, sh_alpha).into(),
                offset: gpui::point(px(0.0), px(10.0)),
                blur_radius: px(28.0),
                spread_radius: px(0.0),
                inset: false,
            },
            gpui::BoxShadow {
                color: rgba_u8(255, 255, 255, if pal.is_light { 190 } else { 52 }).into(),
                offset: gpui::point(px(0.0), px(1.0)),
                blur_radius: px(1.5),
                spread_radius: px(0.0),
                inset: true,
            },
        ])
        .flex()
        .items_center()
}
