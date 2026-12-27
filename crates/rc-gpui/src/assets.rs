//! Embedded Nimbus brand assets, crisp SF/Lucide-style SVG icon set, and static `Golos Text` fonts.

use gpui::{AssetSource, Result, SharedString, Svg, svg};
use std::borrow::Cow;

pub const GOLOS_REGULAR: &[u8] = include_bytes!("../../rc-ui/assets/fonts/GolosText-Regular.ttf");
pub const GOLOS_MEDIUM: &[u8] = include_bytes!("../../rc-ui/assets/fonts/GolosText-Medium.ttf");
pub const GOLOS_SEMIBOLD: &[u8] = include_bytes!("../../rc-ui/assets/fonts/GolosText-SemiBold.ttf");
pub const GOLOS_BOLD: &[u8] = include_bytes!("../../rc-ui/assets/fonts/GolosText-Bold.ttf");

/// Monochrome Nimbus cloud+soundmark SVG (tinted via `text_color` in GPUI).
pub const NIMBUS_LOGO_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 44" fill="none">
  <rect x="4" y="23" width="4.6" height="13" rx="2.3" fill="currentColor" opacity="0.72"/>
  <rect x="11.5" y="16" width="4.6" height="20" rx="2.3" fill="currentColor" opacity="0.88"/>
  <path d="M21 36C19.6 36 18.8 34.9 18.8 33.4V19.6C18.8 18.4 19.6 17.5 20.8 17.2C22.4 9.7 28.9 4.2 36.8 4.2C44.9 4.2 51.7 10 53.1 17.7C57.1 18.7 60 22.3 60 26.6C60 31.8 55.8 36 50.6 36H21Z" fill="currentColor"/>
  <path d="M27.5 26.5C30.2 21.8 34.2 21.8 36.8 26.5C39.2 30.8 43 30.8 46.2 26.2" stroke="currentColor" stroke-width="3" stroke-linecap="round" opacity="0.1"/>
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
            "icons/sleep.svg" => Some(ICON_SLEEP),
            "icons/sparkle.svg" => Some(ICON_SPARKLE),
            "icons/volume.svg" => Some(ICON_VOLUME),
            "icons/mute.svg" => Some(ICON_MUTE),
            "icons/settings.svg" => Some(ICON_SETTINGS),
            "icons/user.svg" => Some(ICON_USER),
            "icons/island.svg" => Some(ICON_ISLAND),
            "icons/zen.svg" => Some(ICON_ZEN),
            "icons/mini.svg" => Some(ICON_MINI),
            "icons/minimize.svg" => Some(ICON_MINIMIZE),
            "icons/maximize.svg" => Some(ICON_MAXIMIZE),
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
    ]
}

// Clean Lucide / SF-rounded monochrome SVGs (24x24 viewBox, crisp stroke-width 2).
const ICON_SEARCH: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><circle cx="11" cy="11" r="7.5"/><path d="m20 20-3.6-3.6"/></svg>"#;
const ICON_BACK: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.1" stroke-linecap="round" stroke-linejoin="round"><path d="m15 18-6-6 6-6"/></svg>"#;
const ICON_FORWARD: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.1" stroke-linecap="round" stroke-linejoin="round"><path d="m9 18 6-6-6-6"/></svg>"#;
const ICON_REFRESH: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M21 12a9 9 0 1 1-2.64-6.36L21 8"/><path d="M21 3v5h-5"/></svg>"#;
const ICON_PLAY: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="currentColor"><path d="M7 5.2c0-1.1 1.2-1.8 2.2-1.2l10.2 6.8c.9.6.9 1.8 0 2.4L9.2 20c-1 .6-2.2-.1-2.2-1.2V5.2Z"/></svg>"#;
const ICON_PAUSE: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="currentColor"><rect x="6" y="4.5" width="4.5" height="15" rx="1.6"/><rect x="13.5" y="4.5" width="4.5" height="15" rx="1.6"/></svg>"#;
const ICON_PREV: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="currentColor"><rect x="5" y="5" width="2.4" height="14" rx="1.2"/><path d="M18.2 5.6c.7-.5 1.8 0 1.8.9v11c0 .9-1.1 1.4-1.8.9l-8-5.5a1.1 1.1 0 0 1 0-1.8l8-5.5Z"/></svg>"#;
const ICON_NEXT: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="currentColor"><rect x="16.6" y="5" width="2.4" height="14" rx="1.2"/><path d="M5.8 5.6c-.7-.5-1.8 0-1.8.9v11c0 .9 1.1 1.4 1.8.9l8-5.5a1.1 1.1 0 0 0 0-1.8l-8-5.5Z"/></svg>"#;
const ICON_SHUFFLE: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="m18 4 3 3-3 3"/><path d="M4 17c3 0 5-2 7-5s4-5 7-5h3"/><path d="m18 14 3 3-3 3"/><path d="M4 7c3 0 5 2 7 5s4 5 7 5h3"/></svg>"#;
const ICON_REPEAT: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="m17 2 4 4-4 4"/><path d="M3 11V9a3 3 0 0 1 3-3h15"/><path d="m7 22-4-4 4-4"/><path d="M21 13v2a3 3 0 0 1-3 3H3"/></svg>"#;
const ICON_REPEAT_ONE: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="m17 2 4 4-4 4"/><path d="M3 11V9a3 3 0 0 1 3-3h15"/><path d="m7 22-4-4 4-4"/><path d="M21 13v2a3 3 0 0 1-3 3H3"/><path d="M11 10h1v4"/></svg>"#;
const ICON_HEART: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M12 20.4s-7.2-4.5-9.2-8.8C1.2 8.1 3.4 4.5 7 4.5c2 0 3.7 1 5 2.7 1.3-1.7 3-2.7 5-2.7 3.6 0 5.8 3.6 4.2 7.1-2 4.3-9.2 8.8-9.2 8.8Z"/></svg>"#;
const ICON_HEART_FILLED: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="currentColor"><path d="M12 20.8s-7.4-4.6-9.5-9.1C.8 8 3.1 4.2 7 4.2c2.1 0 3.8 1.1 5 2.8 1.2-1.7 2.9-2.8 5-2.8 3.9 0 6.2 3.8 4.5 7.5-2.1 4.5-9.5 9.1-9.5 9.1Z"/></svg>"#;
const ICON_PLUS: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.1" stroke-linecap="round"><path d="M12 5v14M5 12h14"/></svg>"#;
const ICON_LYRICS: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M5 6h14M5 12h10M5 18h12"/><circle cx="19" cy="12" r="1.5" fill="currentColor" stroke="none"/></svg>"#;
const ICON_QUEUE: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><path d="M4 6h16M4 12h16M4 18h10"/></svg>"#;
const ICON_EQ: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><path d="M5 19v-7M5 8V5M12 19v-3M12 12V5M19 19v-9M19 6V5"/><circle cx="5" cy="10" r="2"/><circle cx="12" cy="14" r="2"/><circle cx="19" cy="8" r="2"/></svg>"#;
const ICON_SLEEP: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M19.5 14.2A8 8 0 0 1 9.8 4.5a7.5 7.5 0 1 0 9.7 9.7Z"/></svg>"#;
const ICON_SPARKLE: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="m12 3 1.9 5.3L19 10.2l-5.1 1.9L12 17.4l-1.9-5.3L5 10.2l5.1-1.9L12 3Z"/><path d="M19 16.5v3M17.5 18h3"/></svg>"#;
const ICON_VOLUME: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M11 5 6 9H3v6h3l5 4V5Z"/><path d="M15.5 8.5a5 5 0 0 1 0 7M18.8 5.6a9 9 0 0 1 0 12.8"/></svg>"#;
const ICON_MUTE: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M11 5 6 9H3v6h3l5 4V5Z"/><path d="m22 9-6 6M16 9l6 6"/></svg>"#;
const ICON_SETTINGS: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="3"/><path d="M19.4 15a1.65 1.65 0 0 0 .33 1.82l.06.06a2 2 0 1 1-2.83 2.83l-.06-.06a1.65 1.65 0 0 0-1.82-.33 1.65 1.65 0 0 0-1 1.51V21a2 2 0 1 1-4 0v-.09a1.65 1.65 0 0 0-1-1.51 1.65 1.65 0 0 0-1.82.33l-.06.06a2 2 0 1 1-2.83-2.83l.06-.06a1.65 1.65 0 0 0 .33-1.82 1.65 1.65 0 0 0-1.51-1H3a2 2 0 1 1 0-4h.09a1.65 1.65 0 0 0 1.51-1 1.65 1.65 0 0 0-.33-1.82l-.06-.06a2 2 0 1 1 2.83-2.83l.06.06a1.65 1.65 0 0 0 1.82.33h.01a1.65 1.65 0 0 0 1-1.51V3a2 2 0 1 1 4 0v.09a1.65 1.65 0 0 0 1 1.51h.01a1.65 1.65 0 0 0 1.82-.33l.06-.06a2 2 0 1 1 2.83 2.83l-.06.06a1.65 1.65 0 0 0-.33 1.82v.01a1.65 1.65 0 0 0 1.51 1H21a2 2 0 1 1 0 4h-.09a1.65 1.65 0 0 0-1.51 1Z"/></svg>"#;
const ICON_USER: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="8" r="4"/><path d="M5 20a7 7 0 0 1 14 0"/></svg>"#;
const ICON_ISLAND: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect x="3" y="6" width="18" height="12" rx="6"/><circle cx="8" cy="12" r="1.4" fill="currentColor" stroke="none"/><path d="M13 10.5v3M16 9.5v5"/></svg>"#;
const ICON_ZEN: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M4 9V4h5M20 9V4h-5M4 15v5h5M20 15v5h-5"/></svg>"#;
const ICON_MINI: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect x="3" y="4" width="18" height="16" rx="3"/><rect x="11" y="11" width="7" height="6" rx="1.5" fill="currentColor" stroke="none"/></svg>"#;
const ICON_MINIMIZE: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><path d="M6 12h12"/></svg>"#;
const ICON_MAXIMIZE: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><rect x="6" y="6" width="12" height="12" rx="2"/></svg>"#;
const ICON_CLOSE: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><path d="M6 6 18 18M18 6 6 18"/></svg>"#;
const ICON_CAMERA: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M4 8h3l2-3h6l2 3h3a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2v-8a2 2 0 0 1 2-2Z"/><circle cx="12" cy="14" r="3.2"/></svg>"#;
const ICON_TRASH: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M4 7h16M10 11v6M14 11v6M6 7l1 13a2 2 0 0 0 2 2h6a2 2 0 0 0 2-2l1-13M9 7V4h6v3"/></svg>"#;
const ICON_CHECK: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"><path d="m5 12 4.5 4.5L19 7"/></svg>"#;
const ICON_HOME: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="m3 10.5 9-7 9 7V20a1 1 0 0 1-1 1h-5v-6H9v6H4a1 1 0 0 1-1-1v-9.5Z"/></svg>"#;
const ICON_FEED: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><path d="M5 19a14 14 0 0 1 14-14M5 13a8 8 0 0 1 8-8"/><circle cx="6.5" cy="17.5" r="1.5" fill="currentColor" stroke="none"/></svg>"#;
const ICON_REELS: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><rect x="4" y="4" width="16" height="16" rx="4"/><path d="m10 9 5 3-5 3V9Z" fill="currentColor" stroke="none"/></svg>"#;
const ICON_FRIENDS: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><circle cx="9" cy="8" r="3.5"/><path d="M2.5 20a6.5 6.5 0 0 1 13 0"/><path d="M16.5 6.5a3 3 0 0 1 0 5.5M18 14.5a5 5 0 0 1 3.5 5"/></svg>"#;
const ICON_LIBRARY: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M4 6v14M9 6v14M14 7l5 13"/></svg>"#;
const ICON_STATS: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round"><path d="M5 20v-7M12 20V5M19 20v-10"/></svg>"#;
const ICON_WAVE: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.1" stroke-linecap="round"><path d="M4 12v0M8 8v8M12 5v14M16 9v6M20 12v0"/></svg>"#;
