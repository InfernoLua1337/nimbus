//! Embedded Nimbus brand assets, crisp SF/Lucide-style SVG icon set, and static `Golos Text` fonts.

use gpui::{AssetSource, Result, SharedString, Svg, svg};
use std::borrow::Cow;

// Share the single embedded font blobs with `rc_audio::obs_overlay` to avoid duplicating ~1.21 MiB in `.rdata`.
pub use rc_audio::obs_overlay::{
    FONT_GOLOS_BOLD as GOLOS_BOLD,
    FONT_GOLOS_MEDIUM as GOLOS_MEDIUM,
    FONT_GOLOS_REGULAR as GOLOS_REGULAR,
    FONT_GOLOS_SEMIBOLD as GOLOS_SEMIBOLD,
    FONT_UNBOUNDED_BOLD as UNBOUNDED_BOLD,
    FONT_UNBOUNDED_EXTRABOLD as UNBOUNDED_EXTRABOLD,
};
pub const UNBOUNDED_BLACK: &[u8] = include_bytes!("../../rc-app/assets/fonts/Unbounded-Black.ttf");

/// Monochrome Nimbus cloud+halo SVG (tinted via `text_color` in GPUI).
pub const NIMBUS_LOGO_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 44" fill="none">
  <path d="M9.53 20.22 Q9.82 18.86 10.17 18.28 Q10.52 17.70 11.05 17.05 Q11.59 16.41 12.17 15.86 Q12.75 15.31 13.53 14.70 Q14.31 14.10 15.19 13.52 Q16.08 12.95 16.93 12.48 Q17.78 12.01 18.84 11.50 Q19.90 11.00 21.04 10.54 Q22.17 10.08 23.20 9.72 Q24.23 9.36 25.47 8.99 Q26.70 8.63 27.97 8.32 Q29.25 8.01 30.36 7.80 Q31.48 7.58 32.77 7.39 Q34.06 7.20 35.18 7.08 Q36.30 6.97 37.57 6.90 Q38.84 6.83 40.08 6.84 Q41.32 6.84 42.35 6.90 Q43.38 6.96 44.51 7.10 Q45.64 7.23 46.57 7.41 Q47.49 7.59 48.47 7.87 Q49.45 8.14 50.33 8.50 Q51.20 8.85 51.87 9.23 Q52.53 9.61 53.07 10.20 L53.61 10.79 A0.62 0.62 0 0 1 53.08 11.91 Q51.59 11.86 50.97 11.78 Q50.34 11.71 49.53 11.62 Q48.72 11.53 47.82 11.47 Q46.92 11.41 46.10 11.39 Q45.29 11.36 44.25 11.37 Q43.21 11.37 42.29 11.40 Q41.37 11.44 40.23 11.51 Q39.10 11.59 37.92 11.70 Q36.75 11.82 35.74 11.95 Q34.73 12.08 33.52 12.27 Q32.31 12.47 31.29 12.66 Q30.27 12.85 29.08 13.11 Q27.90 13.37 26.74 13.66 Q25.58 13.95 24.63 14.22 Q23.68 14.49 22.61 14.83 Q21.54 15.18 20.53 15.54 Q19.53 15.91 18.74 16.23 Q17.95 16.55 17.09 16.94 Q16.24 17.33 15.48 17.72 Q14.72 18.12 14.15 18.45 Q13.59 18.78 13.00 19.17 Q12.42 19.56 12.01 19.87 Q11.59 20.17 11.08 20.53 L10.58 20.88 A0.62 0.62 0 0 1 9.53 20.22 Z" fill="currentColor" opacity="0.92"/>
  <path d="M16.50 40.20 H47.40 A8.60 8.60 0 0 0 44.75 23.42 A11.40 11.40 0 0 0 22.40 26.31 A8.20 8.20 0 0 0 16.50 40.20 Z" fill="currentColor"/>
</svg>"#;

#[derive(Clone, Copy, Debug)]
pub struct NimbusAssets;

impl AssetSource for NimbusAssets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        let bytes: Option<&'static [u8]> = match path {
            "icons/nimbus.svg" => Some(NIMBUS_LOGO_SVG.as_bytes()),
            "icons/search.svg" => Some(ICON_SEARCH),
            "icons/back.svg" => Some(ICON_BACK),
            "icons/forward.svg" => Some(ICON_FORWARD),
            "icons/refresh.svg" => Some(ICON_REFRESH),
            "icons/play.svg" => Some(ICON_PLAY),
            "icons/pause.svg" => Some(ICON_PAUSE),
            "icons/prev.svg" => Some(ICON_PREV),
            "icons/next.svg" => Some(ICON_NEXT),
            "icons/shuffle.svg" => Some(ICON_SHUFFLE),
            "icons/repeat.svg" => Some(ICON_REPEAT),
            "icons/repeat_one.svg" => Some(ICON_REPEAT_ONE),
            "icons/heart.svg" => Some(ICON_HEART),
            "icons/heart_filled.svg" => Some(ICON_HEART_FILLED),
            "icons/plus.svg" => Some(ICON_PLUS),
            "icons/lyrics.svg" => Some(ICON_LYRICS),
            "icons/queue.svg" => Some(ICON_QUEUE),
            "icons/eq.svg" => Some(ICON_EQ),
            "icons/sparkle.svg" => Some(ICON_SPARKLE),
            "icons/volume.svg" => Some(ICON_VOLUME),
            "icons/mute.svg" => Some(ICON_MUTE),
            "icons/settings.svg" => Some(ICON_SETTINGS),
            "icons/user.svg" => Some(ICON_USER),
            "icons/island.svg" => Some(ICON_ISLAND),
            "icons/zen.svg" => Some(ICON_ZEN),
            "icons/minimize.svg" => Some(ICON_MINIMIZE),
            "icons/maximize.svg" => Some(ICON_MAXIMIZE),
            "icons/restore.svg" => Some(ICON_RESTORE),
            "icons/close.svg" => Some(ICON_CLOSE),
            "icons/camera.svg" => Some(ICON_CAMERA),
            "icons/trash.svg" => Some(ICON_TRASH),
            "icons/check.svg" => Some(ICON_CHECK),
            "icons/home.svg" => Some(ICON_HOME),
            "icons/feed.svg" => Some(ICON_FEED),
            "icons/reels.svg" => Some(ICON_REELS),
            "icons/friends.svg" => Some(ICON_FRIENDS),
            "icons/library.svg" => Some(ICON_LIBRARY),
            "icons/stats.svg" => Some(ICON_STATS),
            "icons/wave.svg" => Some(ICON_WAVE),
            "icons/link.svg" => Some(ICON_LINK),
            "icons/copy.svg" => Some(ICON_COPY),
            "icons/download.svg" => Some(ICON_DOWNLOAD),
            "icons/thumb_up.svg" => Some(ICON_THUMB_UP),
            "icons/thumb_down.svg" => Some(ICON_THUMB_DOWN),
            _ => None,
        };
        Ok(bytes.map(Cow::Borrowed))
    }

    fn list(&self, _path: &str) -> Result<Vec<SharedString>> {
        Ok(vec![])
    }
}

#[inline]
pub fn icon_svg(path: &'static str) -> Svg {
    svg().path(path)
}

/// Fonts bundled into DirectWrite ClearType on startup.
pub fn bundled_fonts() -> Vec<Cow<'static, [u8]>> {
    vec![
        Cow::Borrowed(GOLOS_REGULAR),
        Cow::Borrowed(GOLOS_MEDIUM),
        Cow::Borrowed(GOLOS_SEMIBOLD),
        Cow::Borrowed(GOLOS_BOLD),
        Cow::Borrowed(UNBOUNDED_BOLD),
        Cow::Borrowed(UNBOUNDED_EXTRABOLD),
        Cow::Borrowed(UNBOUNDED_BLACK),
    ]
}

// Unified SF Symbols / Lucide geometric SVG icon pack (24x24 viewBox, crisp stroke-width 1.85,
// optical centering, rounded caps/joins, and smooth solid bezier geometry for filled glyphs).
const ICON_SEARCH: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round"><circle cx="10.75" cy="10.75" r="6.75"/><path d="M19.75 19.75 15.6 15.6"/></svg>"#;
const ICON_BACK: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round"><path d="m14.75 6.5-5.5 5.5 5.5 5.5"/></svg>"#;
const ICON_FORWARD: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round"><path d="m9.25 6.5 5.5 5.5-5.5 5.5"/></svg>"#;
const ICON_REFRESH: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round"><path d="M20 12a8 8 0 1 1-2.34-5.66L20 8.5"/><path d="M20 3.75V8.5h-4.75"/></svg>"#;
const ICON_PLAY: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="currentColor"><path d="M6.00 5.80Q6.00 3.60 7.90 4.71L18.50 10.89Q20.40 12.00 18.50 13.11L7.90 19.29Q6.00 20.40 6.00 18.20Z"/></svg>"#;
const ICON_PAUSE: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="currentColor"><rect x="6" y="4.75" width="4.4" height="14.5" rx="1.8"/><rect x="13.6" y="4.75" width="4.4" height="14.5" rx="1.8"/></svg>"#;
const ICON_PREV: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="currentColor"><rect x="4.25" y="5" width="2.4" height="14" rx="1.2"/><path d="M19.75 6.30Q19.75 4.40 18.13 5.39L8.97 11.01Q7.35 12.00 8.97 12.99L18.13 18.61Q19.75 19.60 19.75 17.70Z"/></svg>"#;
const ICON_NEXT: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="currentColor"><rect x="17.35" y="5" width="2.4" height="14" rx="1.2"/><path d="M4.25 6.30Q4.25 4.40 5.87 5.39L15.03 11.01Q16.65 12.00 15.03 12.99L5.87 18.61Q4.25 19.60 4.25 17.70Z"/></svg>"#;
const ICON_SHUFFLE: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.05" stroke-linecap="round" stroke-linejoin="round"><path d="m17.5 4 3 3-3 3"/><path d="m17.5 14 3 3-3 3"/><path d="M3.5 17h2.3a4 4 0 0 0 3.45-2l3.5-6a4 4 0 0 1 3.45-2H20"/><path d="M3.5 7h2.3a4 4 0 0 1 3.45 2l.3.5"/><path d="M12.45 14.5l.3.5a4 4 0 0 0 3.45 2H20"/></svg>"#;
const ICON_REPEAT: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.05" stroke-linecap="round" stroke-linejoin="round"><path d="m17 3.25 3 3-3 3"/><path d="M4 11.25V9.75a3.5 3.5 0 0 1 3.5-3.5H20"/><path d="m7 20.75-3-3 3-3"/><path d="M20 12.75v1.5a3.5 3.5 0 0 1-3.5 3.5H4"/></svg>"#;
const ICON_REPEAT_ONE: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.05" stroke-linecap="round" stroke-linejoin="round"><path d="m17 3.25 3 3-3 3"/><path d="M4 11.25V9.75a3.5 3.5 0 0 1 3.5-3.5H20"/><path d="m7 20.75-3-3 3-3"/><path d="M20 12.75v1.5a3.5 3.5 0 0 1-3.5 3.5H4"/><path d="M10.8 10.6 12.4 9.25v5.5"/></svg>"#;
const ICON_HEART: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.05" stroke-linecap="round" stroke-linejoin="round"><path d="M12 20.15C11.72 20.15 11.45 20.06 11.22 19.9C8.2 17.77 3.25 13.78 3.25 9.0C3.25 5.95 5.65 3.65 8.55 3.65C10.12 3.65 11.45 4.42 12 5.55C12.55 4.42 13.88 3.65 15.45 3.65C18.35 3.65 20.75 5.95 20.75 9.0C20.75 13.78 15.8 17.77 12.78 19.9C12.55 20.06 12.28 20.15 12 20.15Z"/></svg>"#;
const ICON_HEART_FILLED: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="currentColor"><path d="M12 20.15C11.72 20.15 11.45 20.06 11.22 19.9C8.2 17.77 3.25 13.78 3.25 9.0C3.25 5.95 5.65 3.65 8.55 3.65C10.12 3.65 11.45 4.42 12 5.55C12.55 4.42 13.88 3.65 15.45 3.65C18.35 3.65 20.75 5.95 20.75 9.0C20.75 13.78 15.8 17.77 12.78 19.9C12.55 20.06 12.28 20.15 12 20.15Z"/></svg>"#;
const ICON_PLUS: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.1" stroke-linecap="round"><path d="M12 5.25v13.5M5.25 12h13.5"/></svg>"#;
const ICON_LYRICS: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.0" stroke-linecap="round" stroke-linejoin="round"><path d="M4 6.75A2.75 2.75 0 0 1 6.75 4h10.5A2.75 2.75 0 0 1 20 6.75v6.5A2.75 2.75 0 0 1 17.25 16H10l-4.6 3.25a.6.6 0 0 1-.95-.49V15.7A2.75 2.75 0 0 1 4 13.25v-6.5Z"/><path d="M8.5 8.5h7M8.5 12h4.25"/></svg>"#;
const ICON_QUEUE: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="currentColor"><rect x="3.25" y="5.5" width="17.5" height="2.2" rx="1.1"/><rect x="3.25" y="10.9" width="10.2" height="2.2" rx="1.1"/><rect x="3.25" y="16.3" width="10.2" height="2.2" rx="1.1"/><path d="M15.6 12.1Q15.6 11.1 16.45 11.6L20.35 13.95Q21.2 14.45 20.35 14.95L16.45 17.3Q15.6 17.8 15.6 16.8Z"/></svg>"#;
const ICON_EQ: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="currentColor"><rect x="4.5" y="4" width="2.5" height="16" rx="1.25" opacity="0.42"/><rect x="10.75" y="4" width="2.5" height="16" rx="1.25" opacity="0.42"/><rect x="17" y="4" width="2.5" height="16" rx="1.25" opacity="0.42"/><rect x="2.9" y="7.5" width="5.7" height="3.2" rx="1.6"/><rect x="9.15" y="13.2" width="5.7" height="3.2" rx="1.6"/><rect x="15.4" y="6.2" width="5.7" height="3.2" rx="1.6"/></svg>"#;
const ICON_SPARKLE: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round"><path d="M10.50 5.80Q11.62 11.88 17.70 13.00Q11.62 14.12 10.50 20.20Q9.38 14.12 3.30 13.00Q9.38 11.88 10.50 5.80Z"/><path d="M18.50 2.60Q18.99 5.31 21.70 5.80Q18.99 6.29 18.50 9.00Q18.01 6.29 15.30 5.80Q18.01 5.31 18.50 2.60Z" fill="currentColor" stroke="none"/></svg>"#;
const ICON_VOLUME: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.05" stroke-linecap="round" stroke-linejoin="round"><path d="M11 5.6c0-.6-.7-.95-1.15-.55L6 8.35H4A1.5 1.5 0 0 0 2.5 9.85v4.3A1.5 1.5 0 0 0 4 15.65h2l3.85 3.3c.45.4 1.15.05 1.15-.55V5.6Z" fill="currentColor" stroke="none"/><path d="M15 9.1a4.2 4.2 0 0 1 0 5.8"/><path d="M18.2 6.3a8.2 8.2 0 0 1 0 11.4"/></svg>"#;
const ICON_MUTE: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.05" stroke-linecap="round" stroke-linejoin="round"><path d="M11 5.6c0-.6-.7-.95-1.15-.55L6 8.35H4A1.5 1.5 0 0 0 2.5 9.85v4.3A1.5 1.5 0 0 0 4 15.65h2l3.85 3.3c.45.4 1.15.05 1.15-.55V5.6Z" fill="currentColor" stroke="none"/><path d="m16 9.5 5 5M21 9.5l-5 5"/></svg>"#;
const ICON_SETTINGS: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="2.9"/><path d="M9.12 5.87Q9.87 5.44 9.92 4.53L9.99 3.31Q10.05 2.40 11.22 2.40L12.78 2.40Q13.95 2.40 14.01 3.31L14.08 4.53Q14.13 5.44 14.88 5.87L15.87 6.44Q16.62 6.87 17.43 6.46L18.52 5.92Q19.34 5.51 19.93 6.52L20.71 7.88Q21.29 8.89 20.53 9.39L19.51 10.06Q18.75 10.57 18.75 11.43L18.75 12.57Q18.75 13.43 19.51 13.94L20.53 14.61Q21.29 15.11 20.71 16.12L19.93 17.48Q19.34 18.49 18.52 18.08L17.43 17.54Q16.62 17.13 15.87 17.56L14.88 18.13Q14.13 18.56 14.08 19.47L14.01 20.69Q13.95 21.60 12.78 21.60L11.22 21.60Q10.05 21.60 9.99 20.69L9.92 19.47Q9.87 18.56 9.12 18.13L8.13 17.56Q7.38 17.13 6.57 17.54L5.48 18.08Q4.66 18.49 4.07 17.48L3.29 16.12Q2.71 15.11 3.47 14.61L4.49 13.94Q5.25 13.43 5.25 12.57L5.25 11.43Q5.25 10.57 4.49 10.06L3.47 9.39Q2.71 8.89 3.29 7.88L4.07 6.52Q4.66 5.51 5.48 5.92L6.57 6.46Q7.38 6.87 8.13 6.44Z"/></svg>"#;
const ICON_USER: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="8.25" r="3.75"/><path d="M5 19.75a7 7 0 0 1 14 0"/></svg>"#;
const ICON_ISLAND: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round"><rect x="2.5" y="7" width="19" height="10" rx="5"/><circle cx="7.75" cy="12" r="1.75" fill="currentColor" stroke="none"/><path d="M13.25 10.6v2.8M16.5 9.6v4.8" stroke-width="1.75"/></svg>"#;
const ICON_ZEN: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round"><path d="M4.5 9.25V6.5a2 2 0 0 1 2-2h2.75M19.5 9.25V6.5a2 2 0 0 0-2-2h-2.75M4.5 14.75v2.75a2 2 0 0 0 2 2h2.75M19.5 14.75v2.75a2 2 0 0 1-2 2h-2.75"/></svg>"#;
const ICON_MINIMIZE: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.85" stroke-linecap="round"><path d="M5.5 12h13"/></svg>"#;
const ICON_MAXIMIZE: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round"><rect x="5.75" y="5.75" width="12.5" height="12.5" rx="2.5"/></svg>"#;
const ICON_RESTORE: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round"><rect x="5.25" y="8.25" width="10.5" height="10.5" rx="2"/><path d="M8.5 8.25V7a2 2 0 0 1 2-2h6.25a2 2 0 0 1 2 2v6.25a2 2 0 0 1-2 2H15.75"/></svg>"#;
const ICON_CLOSE: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.85" stroke-linecap="round"><path d="M6.25 6.25 17.75 17.75M17.75 6.25 6.25 17.75"/></svg>"#;
const ICON_CAMERA: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round"><path d="M14.5 5h-5L7.6 7.5H4.5a2 2 0 0 0-2 2v8a2 2 0 0 0 2 2h15a2 2 0 0 0 2-2v-8a2 2 0 0 0-2-2h-3.1L14.5 5Z"/><circle cx="12" cy="13.25" r="3.25"/></svg>"#;
const ICON_TRASH: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round"><path d="M4 6.5h16"/><path d="M9.5 6.5V4.8a1.3 1.3 0 0 1 1.3-1.3h2.4a1.3 1.3 0 0 1 1.3 1.3v1.7"/><path d="M6.5 6.5l.9 12.2a2 2 0 0 0 2 1.8h5.2a2 2 0 0 0 2-1.8l.9-12.2"/><path d="M10.25 11v5.25M13.75 11v5.25"/></svg>"#;
const ICON_CHECK: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.95" stroke-linecap="round" stroke-linejoin="round"><path d="m5 12.5 4.4 4.5L19 7.25"/></svg>"#;
const ICON_HOME: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round"><path d="M3.5 10.75 10.75 4.4a1.9 1.9 0 0 1 2.5 0l7.25 6.35"/><path d="M5.5 9.25V18.5a2 2 0 0 0 2 2h9a2 2 0 0 0 2-2V9.25"/><path d="M9.75 20.5v-5.25a1.5 1.5 0 0 1 1.5-1.5h1.5a1.5 1.5 0 0 1 1.5 1.5v5.25"/></svg>"#;
const ICON_FEED: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.85" stroke-linecap="round"><path d="M5.75 5.65a12.6 12.6 0 0 1 12.6 12.6M5.75 11.45a6.8 6.8 0 0 1 6.8 6.8"/><circle cx="5.75" cy="18.25" r="1.75" fill="currentColor" stroke="none"/></svg>"#;
const ICON_REELS: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round"><rect x="3.5" y="3.5" width="17" height="17" rx="4.5"/><path d="M9.60 9.30Q9.60 8.20 10.55 8.75L15.25 11.45Q16.20 12.00 15.25 12.55L10.55 15.25Q9.60 15.80 9.60 14.70Z" fill="currentColor" stroke="none"/></svg>"#;
const ICON_FRIENDS: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round"><circle cx="9.25" cy="8.25" r="3.25"/><path d="M3.25 19.5a6 6 0 0 1 12 0"/><path d="M15.75 5.8a3 3 0 0 1 0 5.4"/><path d="M17.75 14.3a5 5 0 0 1 3.25 4.7"/></svg>"#;
const ICON_LIBRARY: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round"><path d="M4.5 5.25v13.5M9 5.25v13.5M13.5 5.75v13M17.5 7l2.5 11.75"/></svg>"#;
const ICON_STATS: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><path d="M6.25 19.25v-5.75M12 19.25V5.25M17.75 19.25v-8.75"/></svg>"#;
const ICON_WAVE: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round"><path d="M4 10.5v3M8 7v10M12 4.5v15M16 7v10M20 10.5v3"/></svg>"#;
const ICON_LINK: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round"><path d="M10 13a5 5 0 0 0 7.54.54l2.92-2.92a5 5 0 0 0-7.07-7.07l-1.72 1.71"/><path d="M14 11a5 5 0 0 0-7.54-.54l-2.92 2.92a5 5 0 0 0 7.07 7.07l1.71-1.71"/></svg>"#;
const ICON_COPY: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round"><rect x="9" y="9" width="11" height="11" rx="2.5"/><path d="M5.5 15H5a2 2 0 0 1-2-2V5.5a2 2 0 0 1 2-2h7.5a2 2 0 0 1 2 2v.5"/></svg>"#;
const ICON_DOWNLOAD: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round"><path d="M12 4.5v11.25"/><path d="m7.75 11.75 4.25 4.25 4.25-4.25"/><path d="M4.5 19.25h15"/></svg>"#;
const ICON_THUMB_UP: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round"><path d="M7 10v12"/><path d="M15 5.88 14 10h5.83a2 2 0 0 1 1.92 2.56l-2.33 8A2 2 0 0 1 17.5 22H4a2 2 0 0 1-2-2v-8a2 2 0 0 1 2-2h2.76a2 2 0 0 0 1.79-1.11L12 2a3.13 3.13 0 0 1 3 3.88Z"/></svg>"#;
const ICON_THUMB_DOWN: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.85" stroke-linecap="round" stroke-linejoin="round"><path d="M17 14V2"/><path d="M9 18.12 10 14H4.17a2 2 0 0 1-1.92-2.56l2.33-8A2 2 0 0 1 6.5 2H20a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2h-2.76a2 2 0 0 0-1.79 1.11L12 22a3.13 3.13 0 0 1-3-3.88Z"/></svg>"#;
