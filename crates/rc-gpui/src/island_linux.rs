//! Native Linux Dynamic Island overlay built on GPUI (`zwlr_layer_shell_v1` on Wayland,
//! with graceful `WindowKind::PopUp` fallback on X11 / compositors without layer-shell).
//!
//! - Top-centered frosted glass pill (`Anchor::TOP`, `Layer::Overlay`, `KeyboardInteractivity::None`)
//! - Lazy lifecycle: surface is only created when `enabled` or an active notification toast is
//!   showing, and removed immediately when hidden (0% idle CPU/GPU, never intercepts clicks).
//! - Modes: compact pill (`232×40`), synced lyric pill (`328×40`), toast notification (`344×62`),
//!   and hover-expanded media controller (`364×130`) with cover art, progress scrubber, Like,
//!   Prev/Play-Pause/Next, and Open Main Window.

use crate::assets::icon_svg;
use crate::island::{
    IslandCommand, IslandNotifKind, SharedIslandState, clone_island_cover_callback,
    clone_island_sync_callback, linux_wake_notify,
};
use crate::theme::rgba_u8;
use gpui::layer_shell::{Anchor, KeyboardInteractivity, Layer, LayerShellOptions};
use gpui::{
    AnyElement, AnyWindowHandle, App, AsyncApp, Bounds, Context, FontWeight, Image, ImageFormat,
    Render, Window, WindowBackgroundAppearance, WindowBounds, WindowHandle, WindowKind,
    WindowOptions, div, img, point, prelude::*, px, size,
};
use rc_audio::AudioEngine;
use rc_ui_core::{UiWakeSlot, wake_ui};
use std::io::Cursor;
use std::sync::Arc;
use std::time::{Duration, Instant};

const COMPACT_W: f32 = 232.0;
const COMPACT_LYRIC_W: f32 = 328.0;
const COMPACT_H: f32 = 40.0;

const POPUP_W: f32 = 344.0;
const POPUP_H: f32 = 62.0;

const EXPANDED_W: f32 = 364.0;
const EXPANDED_H: f32 = 130.0;

const TOP_MARGIN_PX: f32 = 8.0;
const NOTIF_DURATION: Duration = Duration::from_millis(3800);

fn fmt_time(secs: f64) -> String {
    let s = secs.max(0.0).floor() as u64;
    let m = s / 60;
    let rem = s % 60;
    if m >= 60 {
        format!("{}:{:02}:{:02}", m / 60, m % 60, rem)
    } else {
        format!("{m}:{rem:02}")
    }
}

fn encode_cover_png(w: u32, h: u32, rgba: &[u8]) -> Option<Arc<Image>> {
    let buf = image::RgbaImage::from_raw(w, h, rgba.to_vec())?;
    let mut png = Vec::new();
    let mut cursor = Cursor::new(&mut png);
    buf.write_to(&mut cursor, image::ImageFormat::Png).ok()?;
    Some(Arc::new(Image::from_bytes(ImageFormat::Png, png)))
}

struct IslandCoverCache {
    src_ptr: usize,
    image: Arc<Image>,
}

pub struct LinuxIslandView {
    state: SharedIslandState,
    audio: Arc<AudioEngine>,
    main_window: AnyWindowHandle,
    main_wake: UiWakeSlot,
    hovered: bool,
    last_notif_seq: u64,
    notif_until: Option<Instant>,
    last_size: [f32; 2],
    cover_cache: Option<IslandCoverCache>,
    last_cover_req: (u64, String),
    anim_epoch: Instant,
}

impl LinuxIslandView {
    fn new(
        state: SharedIslandState,
        audio: Arc<AudioEngine>,
        main_window: AnyWindowHandle,
        main_wake: UiWakeSlot,
        initial_notif_seq: u64,
        initial_notif_until: Option<Instant>,
    ) -> Self {
        Self {
            state,
            audio,
            main_window,
            main_wake,
            hovered: false,
            last_notif_seq: initial_notif_seq,
            notif_until: initial_notif_until,
            last_size: [COMPACT_W, COMPACT_H],
            cover_cache: None,
            last_cover_req: (0, String::new()),
            anim_epoch: Instant::now(),
        }
    }

    fn send_cmd(&self, cmd: IslandCommand, cx: &mut App) {
        match cmd {
            IslandCommand::Prev => {
                self.audio.prev_track();
            }
            IslandCommand::TogglePlayPause => {
                self.audio.toggle_play_pause();
            }
            IslandCommand::Next => {
                self.audio.next_track();
            }
            IslandCommand::OpenMain | IslandCommand::OpenUpdate => {
                self.state.lock().push_command(cmd);
                wake_ui(&self.main_wake);
                let _ = self.main_window.update(cx, |_, window, cx| {
                    window.activate_window();
                    cx.activate(true);
                });
            }
            IslandCommand::ToggleLike | IslandCommand::RetryLike => {
                self.state.lock().push_command(cmd);
                wake_ui(&self.main_wake);
            }
        }
    }

    fn ensure_cover_image(&mut self, cover: Option<(u32, u32, Arc<Vec<u8>>)>) -> Option<Arc<Image>> {
        let Some((w, h, raw)) = cover else {
            self.cover_cache = None;
            return None;
        };
        let ptr = Arc::as_ptr(&raw) as usize;
        if let Some(ref cached) = self.cover_cache
            && cached.src_ptr == ptr
        {
            return Some(Arc::clone(&cached.image));
        }
        let encoded = encode_cover_png(w, h, &raw)?;
        self.cover_cache = Some(IslandCoverCache {
            src_ptr: ptr,
            image: Arc::clone(&encoded),
        });
        Some(encoded)
    }

    fn desired_size(
        &self,
        has_notif: bool,
        show_lyric: bool,
    ) -> (f32, f32, f32) {
        if self.hovered {
            (EXPANDED_W, EXPANDED_H, 28.0)
        } else if has_notif {
            (POPUP_W, POPUP_H, 24.0)
        } else if show_lyric {
            (COMPACT_LYRIC_W, COMPACT_H, 20.0)
        } else {
            (COMPACT_W, COMPACT_H, 20.0)
        }
    }

    fn render_visualizer(&self, accent: [u8; 3], playing: bool, compact: bool) -> AnyElement {
        let t = self.anim_epoch.elapsed().as_secs_f32();
        let max_h = if compact { 14.0 } else { 18.0 };
        let phases = [0.0_f32, 1.7, 3.1, 4.4];
        let mut bars = div().flex().items_center().gap(px(2.5)).h(px(max_h));
        for (i, p) in phases.iter().enumerate() {
            let amp = if playing {
                0.30 + 0.70 * ((t * (5.2 + i as f32 * 0.7) + *p).sin() * 0.5 + 0.5)
            } else {
                0.24
            };
            bars = bars.child(
                div()
                    .w(px(2.5))
                    .h(px((max_h * amp).max(3.5)))
                    .rounded(px(2.0))
                    .bg(rgba_u8(accent[0], accent[1], accent[2], if playing { 245 } else { 150 })),
            );
        }
        bars.into_any_element()
    }

    fn render_cover_or_icon(
        &self,
        cover_img: Option<Arc<Image>>,
        sz: f32,
        radius: f32,
        accent: [u8; 3],
        notif_kind: Option<IslandNotifKind>,
    ) -> AnyElement {
        if let Some(kind) = notif_kind
            && kind != IslandNotifKind::Track
        {
            let (bg, fg, icon) = match kind {
                IslandNotifKind::Success => (rgba_u8(34, 197, 94, 48), rgba_u8(74, 222, 128, 255), "icons/check.svg"),
                IslandNotifKind::Error => (rgba_u8(239, 68, 88, 52), rgba_u8(251, 113, 133, 255), "icons/close.svg"),
                IslandNotifKind::Save => (rgba_u8(79, 134, 247, 52), rgba_u8(125, 175, 255, 255), "icons/download.svg"),
                IslandNotifKind::Info | IslandNotifKind::Track => {
                    (rgba_u8(accent[0], accent[1], accent[2], 46), rgba_u8(235, 240, 255, 255), "icons/nimbus.svg")
                }
            };
            return div()
                .w(px(sz))
                .h(px(sz))
                .rounded(px(radius))
                .bg(bg)
                .border_1()
                .border_color(rgba_u8(255, 255, 255, 36))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .child(icon_svg(icon).w(px(sz * 0.48)).h(px(sz * 0.48)).text_color(fg))
                .into_any_element();
        }
        if let Some(image) = cover_img {
            return div()
                .w(px(sz))
                .h(px(sz))
                .rounded(px(radius))
                .overflow_hidden()
                .flex_shrink_0()
                .border_1()
                .border_color(rgba_u8(255, 255, 255, 32))
                .child(img(image).w(px(sz)).h(px(sz)).object_fit(gpui::ObjectFit::Cover))
                .into_any_element();
        }
        div()
            .w(px(sz))
            .h(px(sz))
            .rounded(px(radius))
            .bg(rgba_u8(accent[0], accent[1], accent[2], 48))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .child(
                icon_svg("icons/nimbus.svg")
                    .w(px(sz * 0.56))
                    .h(px(sz * 0.40))
                    .text_color(rgba_u8(255, 255, 255, 230)),
            )
            .into_any_element()
    }
}

impl Render for LinuxIslandView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let snap = self.audio.snapshot();
        let live_track = snap.current_track.as_ref();
        let live_tid = live_track.map(|t| t.id).unwrap_or(0);
        let live_playing = snap.state.is_active();
        let live_pos = snap.position_secs;
        let live_dur = snap.duration_secs;
        let live_art = live_track
            .and_then(|t| t.small_artwork_url())
            .unwrap_or_default();

        // Keep background metadata & cover art fresh even when main window is hidden/minimized.
        if live_tid != 0 {
            if let Some(cb) = clone_island_sync_callback() {
                cb(live_tid, live_pos, live_playing, &self.state);
            }
            if !live_art.is_empty()
                && (self.last_cover_req.0 != live_tid || self.last_cover_req.1 != live_art)
            {
                let has_cover = self.state.lock().cover_rgba.is_some();
                if !has_cover
                    && let Some(cb) = clone_island_cover_callback()
                {
                    self.last_cover_req = (live_tid, live_art.clone());
                    cb(live_tid, live_art, self.state.clone());
                }
            }
        }

        let st = self.state.lock().clone();
        if st.notif_seq != self.last_notif_seq {
            self.last_notif_seq = st.notif_seq;
            if !st.notif_title.is_empty() {
                self.notif_until = Some(Instant::now() + NOTIF_DURATION);
            }
        }
        let has_notif = self
            .notif_until
            .is_some_and(|until| Instant::now() < until);
        if !has_notif {
            self.notif_until = None;
        }

        let title = live_track
            .map(|t| t.title.clone())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| {
                if st.title.is_empty() {
                    "Nimbus".to_string()
                } else {
                    st.title.clone()
                }
            });
        let artist = live_track
            .map(|t| t.user.display_name().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| st.artist.clone());
        let is_playing = if live_tid != 0 {
            live_playing
        } else {
            st.is_playing
        };
        let pos_secs = if live_tid != 0 { live_pos } else { st.position_secs };
        let dur_secs = if live_tid != 0 { live_dur } else { st.duration_secs };
        let is_liked = st.is_liked;
        let is_light = st.is_light;
        let accent = if st.accent_rgb == [0, 0, 0] {
            [110, 138, 224]
        } else {
            st.accent_rgb
        };
        let show_lyric = st.show_lyrics && is_playing && !st.lyric_line.trim().is_empty();
        let (target_w, target_h, radius) = self.desired_size(has_notif, show_lyric);

        if (self.last_size[0] - target_w).abs() > 0.5 || (self.last_size[1] - target_h).abs() > 0.5
        {
            self.last_size = [target_w, target_h];
            window.resize(size(px(target_w), px(target_h)));
        }

        let cover_img = self.ensure_cover_image(st.cover_rgba);
        let bg = if is_light {
            rgba_u8(248, 249, 252, 236)
        } else {
            rgba_u8(14, 15, 20, 238)
        };
        let fg_primary = if is_light {
            rgba_u8(18, 20, 26, 255)
        } else {
            rgba_u8(246, 247, 250, 255)
        };
        let fg_secondary = if is_light {
            rgba_u8(86, 92, 108, 255)
        } else {
            rgba_u8(168, 174, 188, 255)
        };
        let rim = if is_light {
            rgba_u8(accent[0], accent[1], accent[2], 70)
        } else {
            rgba_u8(255, 255, 255, 38)
        };
        let notif_accent = if has_notif {
            match st.notif_kind {
                IslandNotifKind::Error => [239, 68, 88],
                IslandNotifKind::Success => [34, 197, 94],
                IslandNotifKind::Save => [79, 134, 247],
                _ => accent,
            }
        } else {
            accent
        };

        let inner: AnyElement = if self.hovered {
            let progress = if dur_secs > 0.1 {
                (pos_secs / dur_secs).clamp(0.0, 1.0) as f32
            } else {
                0.0
            };
            let track_w = (EXPANDED_W - 112.0).max(80.0);
            let fill_w = (track_w * progress).max(0.0);

            div()
                .size_full()
                .px(px(14.0))
                .py(px(11.0))
                .flex()
                .flex_col()
                .justify_between()
                .child(
                    // Header: cover + title/artist + visualizer
                    div()
                        .id("island_header_open")
                        .flex()
                        .items_center()
                        .gap(px(10.0))
                        .cursor_pointer()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.send_cmd(IslandCommand::OpenMain, cx);
                        }))
                        .child(self.render_cover_or_icon(cover_img, 40.0, 10.0, accent, None))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(1.5))
                                .child(
                                    div()
                                        .text_size(px(13.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(fg_primary)
                                        .truncate()
                                        .child(title),
                                )
                                .child(
                                    div()
                                        .text_size(px(11.0))
                                        .text_color(fg_secondary)
                                        .truncate()
                                        .child(artist),
                                ),
                        )
                        .child(self.render_visualizer(accent, is_playing, false)),
                )
                .child(
                    // Progress bar with elapsed / total time
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(
                            div()
                                .w(px(34.0))
                                .text_size(px(10.0))
                                .text_color(fg_secondary)
                                .child(fmt_time(pos_secs)),
                        )
                        .child(
                            div()
                                .id("island_seek_bar")
                                .flex_1()
                                .h(px(12.0))
                                .flex()
                                .items_center()
                                .cursor_pointer()
                                .on_mouse_down(
                                    gpui::MouseButton::Left,
                                    cx.listener(move |this, ev: &gpui::MouseDownEvent, window, _| {
                                        if dur_secs > 0.1 {
                                            let bar_left = (f32::from(window.bounds().size.width) - track_w) * 0.5;
                                            let frac = ((f32::from(ev.position.x) - bar_left) / track_w).clamp(0.0, 1.0);
                                            this.audio.seek_seconds(dur_secs * frac as f64);
                                        }
                                    }),
                                )
                                .child(
                                    div()
                                        .relative()
                                        .w_full()
                                        .h(px(4.0))
                                        .rounded(px(2.0))
                                        .bg(if is_light {
                                            rgba_u8(20, 22, 28, 32)
                                        } else {
                                            rgba_u8(255, 255, 255, 38)
                                        })
                                        .overflow_hidden()
                                        .child(
                                            div()
                                                .h_full()
                                                .w(px(fill_w))
                                                .rounded(px(2.0))
                                                .bg(rgba_u8(accent[0], accent[1], accent[2], 255)),
                                        ),
                                ),
                        )
                        .child(
                            div()
                                .w(px(34.0))
                                .text_size(px(10.0))
                                .text_color(fg_secondary)
                                .flex()
                                .justify_end()
                                .child(fmt_time(dur_secs)),
                        ),
                )
                .child(
                    // Controls: Like | Prev | Play/Pause | Next | Open
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .px(px(6.0))
                        .child(
                            div()
                                .id("island_like")
                                .w(px(30.0))
                                .h(px(30.0))
                                .rounded(px(15.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.send_cmd(IslandCommand::ToggleLike, cx);
                                }))
                                .child(
                                    icon_svg(if is_liked {
                                        "icons/heart_filled.svg"
                                    } else {
                                        "icons/heart.svg"
                                    })
                                    .w(px(16.0))
                                    .h(px(16.0))
                                    .text_color(if is_liked {
                                        rgba_u8(255, 55, 95, 255)
                                    } else {
                                        fg_secondary
                                    }),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(12.0))
                                .child(
                                    div()
                                        .id("island_prev")
                                        .w(px(30.0))
                                        .h(px(30.0))
                                        .rounded(px(15.0))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .cursor_pointer()
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.send_cmd(IslandCommand::Prev, cx);
                                        }))
                                        .child(
                                            icon_svg("icons/prev.svg")
                                                .w(px(16.0))
                                                .h(px(16.0))
                                                .text_color(fg_primary),
                                        ),
                                )
                                .child(
                                    div()
                                        .id("island_play")
                                        .w(px(34.0))
                                        .h(px(34.0))
                                        .rounded(px(17.0))
                                        .bg(fg_primary)
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .cursor_pointer()
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.send_cmd(IslandCommand::TogglePlayPause, cx);
                                        }))
                                        .child(
                                            icon_svg(if is_playing {
                                                "icons/pause.svg"
                                            } else {
                                                "icons/play.svg"
                                            })
                                            .w(px(16.0))
                                            .h(px(16.0))
                                            .text_color(bg),
                                        ),
                                )
                                .child(
                                    div()
                                        .id("island_next")
                                        .w(px(30.0))
                                        .h(px(30.0))
                                        .rounded(px(15.0))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .cursor_pointer()
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.send_cmd(IslandCommand::Next, cx);
                                        }))
                                        .child(
                                            icon_svg("icons/next.svg")
                                                .w(px(16.0))
                                                .h(px(16.0))
                                                .text_color(fg_primary),
                                        ),
                                ),
                        )
                        .child(
                            div()
                                .id("island_open")
                                .w(px(30.0))
                                .h(px(30.0))
                                .rounded(px(15.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.send_cmd(IslandCommand::OpenMain, cx);
                                }))
                                .child(
                                    icon_svg("icons/forward.svg")
                                        .w(px(15.0))
                                        .h(px(15.0))
                                        .text_color(fg_secondary),
                                ),
                        ),
                )
                .into_any_element()
        } else if has_notif {
            let can_retry = st.notif_can_retry_like;
            let is_update = st.notif_is_update;
            div()
                .id("island_notif")
                .size_full()
                .px(px(12.0))
                .flex()
                .items_center()
                .gap(px(10.0))
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.notif_until = None;
                    if can_retry {
                        this.send_cmd(IslandCommand::RetryLike, cx);
                    } else if is_update {
                        this.send_cmd(IslandCommand::OpenUpdate, cx);
                    } else {
                        this.send_cmd(IslandCommand::OpenMain, cx);
                    }
                }))
                .child(self.render_cover_or_icon(
                    cover_img,
                    38.0,
                    11.0,
                    notif_accent,
                    Some(st.notif_kind),
                ))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(1.5))
                        .child(
                            div()
                                .text_size(px(12.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(fg_primary)
                                .truncate()
                                .child(st.notif_title),
                        )
                        .children((!st.notif_sub.is_empty()).then(|| {
                            div()
                                .text_size(px(11.0))
                                .text_color(fg_secondary)
                                .truncate()
                                .child(st.notif_sub)
                        })),
                )
                .into_any_element()
        } else {
            let compact_text = if show_lyric {
                st.lyric_line.trim().to_string()
            } else {
                title
            };
            div()
                .id("island_compact")
                .size_full()
                .px(px(9.0))
                .flex()
                .items_center()
                .gap(px(9.0))
                .cursor_pointer()
                .on_click(cx.listener(|this, _, _, cx| {
                    this.send_cmd(IslandCommand::OpenMain, cx);
                }))
                .child(self.render_cover_or_icon(cover_img, 24.0, 7.0, accent, None))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(fg_primary)
                        .truncate()
                        .child(compact_text),
                )
                .child(self.render_visualizer(accent, is_playing, true))
                .into_any_element()
        };

        div()
            .id("nimbus_linux_island")
            .size_full()
            .rounded(px(radius))
            .bg(bg)
            .border_1()
            .border_color(rim)
            .font_family("Golos Text")
            .overflow_hidden()
            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                if this.hovered != *hovered {
                    this.hovered = *hovered;
                    cx.notify();
                }
            }))
            .child(inner)
    }
}

async fn open_island_window(
    state: SharedIslandState,
    audio: Arc<AudioEngine>,
    main_window: AnyWindowHandle,
    main_wake: UiWakeSlot,
    initial_notif_seq: u64,
    initial_notif_until: Option<Instant>,
    cx: &mut AsyncApp,
) -> Option<WindowHandle<LinuxIslandView>> {
    let init_w: f32 = if initial_notif_until.is_some() {
        POPUP_W
    } else {
        COMPACT_W
    };
    let init_h: f32 = if initial_notif_until.is_some() {
        POPUP_H
    } else {
        COMPACT_H
    };

    // Prefer native Wayland LayerShell so the pill floats top-center across all workspaces.
    if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        let s = state.clone();
        let a = audio.clone();
        let w = main_wake.clone();
        let opts = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds {
                origin: point(px(0.0), px(0.0)),
                size: size(px(init_w), px(init_h)),
            })),
            titlebar: None,
            window_background: WindowBackgroundAppearance::Transparent,
            kind: WindowKind::LayerShell(LayerShellOptions {
                namespace: "nimbus-island".to_string(),
                layer: Layer::Overlay,
                anchor: Anchor::TOP,
                exclusive_zone: None,
                exclusive_edge: None,
                margin: Some((px(TOP_MARGIN_PX), px(0.0), px(0.0), px(0.0))),
                keyboard_interactivity: KeyboardInteractivity::None,
            }),
            focus: false,
            show: true,
            is_resizable: false,
            ..Default::default()
        };
        let open_task = cx.update(|cx| {
            cx.open_window(opts, move |_, cx| {
                cx.new(|_| {
                    LinuxIslandView::new(
                        s,
                        a,
                        main_window,
                        w,
                        initial_notif_seq,
                        initial_notif_until,
                    )
                })
            })
        });
        if let Ok(handle) = open_task.await {
            return Some(handle);
        }
    }

    // Fallback for X11 / Wayland compositors without zwlr_layer_shell_v1 (e.g. GNOME).
    let display_w = cx.update(|cx| {
        cx.primary_display()
            .map(|d| f32::from(d.bounds().size.width))
            .unwrap_or(1920.0)
    });
    let x = ((display_w - init_w) * 0.5).max(0.0);
    let fallback_opts = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds {
            origin: point(px(x), px(TOP_MARGIN_PX)),
            size: size(px(init_w), px(init_h)),
        })),
        titlebar: None,
        window_background: WindowBackgroundAppearance::Transparent,
        kind: WindowKind::PopUp,
        focus: false,
        show: true,
        is_resizable: false,
        ..Default::default()
    };
    let s = state;
    let a = audio;
    let w = main_wake;
    let open_task = cx.update(|cx| {
        cx.open_window(fallback_opts, move |_, cx| {
            cx.new(|_| {
                LinuxIslandView::new(
                    s,
                    a,
                    main_window,
                    w,
                    initial_notif_seq,
                    initial_notif_until,
                )
            })
        })
    });
    open_task.await.ok()
}

/// Spawns the event-driven Linux Dynamic Island lifecycle loop on the GPUI `App` executor.
pub fn spawn_linux_island_driver(
    state: SharedIslandState,
    audio: Arc<AudioEngine>,
    main_window: AnyWindowHandle,
    main_wake: UiWakeSlot,
    cx: &mut App,
) {
    let wake = linux_wake_notify();
    let mut handle: Option<WindowHandle<LinuxIslandView>> = None;
    let mut last_notif_seq = state.lock().notif_seq;
    let mut notif_until: Option<Instant> = None;

    cx.spawn(async move |cx: &mut AsyncApp| {
        loop {
            let (enabled, seq, has_title, is_playing) = {
                let st = state.lock();
                let playing = audio.snapshot().state.is_active() || st.is_playing;
                (st.enabled, st.notif_seq, !st.notif_title.is_empty(), playing)
            };
            if seq != last_notif_seq {
                last_notif_seq = seq;
                if has_title {
                    notif_until = Some(Instant::now() + NOTIF_DURATION);
                }
            }
            let notif_active = notif_until.is_some_and(|until| Instant::now() < until);
            if !notif_active {
                notif_until = None;
            }
            let want_open = enabled || notif_active;

            if want_open {
                let alive = handle.is_some();
                if !alive {
                    handle = open_island_window(
                        state.clone(),
                        audio.clone(),
                        main_window,
                        main_wake.clone(),
                        last_notif_seq,
                        notif_until,
                        cx,
                    )
                    .await;
                } else if let Some(h) = handle {
                    let mut dropped = false;
                    cx.update(|cx| {
                        if h.update(cx, |_, _, cx| cx.notify()).is_err() {
                            dropped = true;
                        }
                    });
                    if dropped {
                        handle = None;
                    }
                }
            } else if let Some(h) = handle.take() {
                cx.update(|cx| {
                    let _ = h.update(cx, |_, window, _| {
                        window.remove_window();
                    });
                });
            }

            let wait = if !want_open {
                Duration::from_millis(250)
            } else if is_playing {
                Duration::from_millis(90)
            } else {
                Duration::from_millis(320)
            };
            let timer = cx.background_executor().timer(wait);
            let notified = wake.notified();
            race_pair(notified, timer).await;
        }
    })
    .detach();
}

/// Executor-agnostic 2-future race (avoids depending on a Tokio timer reactor inside GPUI).
async fn race_pair<A, B>(a: A, b: B)
where
    A: std::future::Future,
    B: std::future::Future,
{
    use std::task::Poll;
    let mut a = std::pin::pin!(a);
    let mut b = std::pin::pin!(b);
    std::future::poll_fn(|cx| {
        if matches!(a.as_mut().poll(cx), Poll::Ready(_)) {
            return Poll::Ready(());
        }
        if matches!(b.as_mut().poll(cx), Poll::Ready(_)) {
            return Poll::Ready(());
        }
        Poll::Pending
    })
    .await;
}
