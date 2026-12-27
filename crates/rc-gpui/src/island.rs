//! `exuupery/island`-inspired native GPUI Dynamic Island rendered via DirectComposition + ClearType.
//! Zero black corners, crisp SVG controls, smooth spring-like hover morphing, auto-hides inside
//! Nimbus and inside fullscreen apps/games when `hide_island_in_fullscreen` is enabled.

use crate::assets::icon_svg;
use crate::theme::rgba_u8;
use crate::views::format_time_secs;
use gpui::{
    App, Bounds, Context, Image, SharedString, Window, WindowBackgroundAppearance, WindowBounds,
    WindowKind, WindowOptions, div, img, point, prelude::*, px, size,
};
use parking_lot::Mutex;
use rc_audio::AudioEngine;
use rc_ui_core::win_sys::{
    is_current_process_foreground, is_other_app_fullscreen, primary_screen_width_px,
};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[derive(Clone, Default)]
pub struct IslandState {
    pub enabled: bool,
    pub hide_in_fullscreen: bool,
    pub is_light: bool,
    pub is_playing: bool,
    pub is_liked: bool,
    pub title: String,
    pub artist: String,
    pub position_secs: f64,
    pub duration_secs: f64,
    pub accent_rgb: [u8; 3],
    pub artwork: Option<Arc<Image>>,
    pub pending_open_main: bool,
    pub pending_toggle_like: bool,
}

pub type SharedIslandState = Arc<Mutex<IslandState>>;

pub struct DynamicIslandView {
    state: SharedIslandState,
    audio: Arc<AudioEngine>,
    hovered: bool,
    expand_t: f32,
    last_tick: Instant,
    ticker_running: bool,
    hidden_state: bool,
    noactivate_applied: bool,
}

impl DynamicIslandView {
    pub fn new(state: SharedIslandState, audio: Arc<AudioEngine>) -> Self {
        Self {
            state,
            audio,
            hovered: false,
            expand_t: 0.0,
            last_tick: Instant::now(),
            ticker_running: false,
            hidden_state: false,
            noactivate_applied: false,
        }
    }

    fn ensure_ticker(&mut self, cx: &mut Context<Self>) {
        if self.ticker_running {
            return;
        }
        self.ticker_running = true;
        let weak = cx.entity().downgrade();
        cx.spawn(async move |_entity, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(24))
                    .await;
                let keep_going = cx.update(|cx| {
                    if let Some(ent) = weak.upgrade() {
                        ent.update(cx, |this, cx| {
                            let dt = this.last_tick.elapsed().as_secs_f32().clamp(0.001, 0.1);
                            this.last_tick = Instant::now();
                            let target = if this.hovered { 1.0 } else { 0.0 };
                            let speed = if this.hovered { 11.0 } else { 8.5 };
                            this.expand_t += (target - this.expand_t) * (speed * dt).clamp(0.0, 1.0);
                            if (target - this.expand_t).abs() < 0.005 {
                                this.expand_t = target;
                            }
                            cx.notify();
                        });
                        true
                    } else {
                        false
                    }
                });
                if !keep_going {
                    break;
                }
            }
        })
        .detach();
    }
}

impl gpui::Render for DynamicIslandView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.ensure_ticker(cx);
        if !self.noactivate_applied {
            self.noactivate_applied =
                rc_ui_core::win_sys::make_window_noactivate_topmost("NimbusIslandOverlay");
        }
        let st = self.state.lock().clone();

        // Hide inside Nimbus itself OR inside fullscreen apps/games (when enabled).
        let should_hide = !st.enabled
            || is_current_process_foreground()
            || (st.hide_in_fullscreen && is_other_app_fullscreen());
        self.hidden_state = should_hide;

        if should_hide {
            return div().size_full().into_any_element();
        }

        let t = self.expand_t;
        let width = 224.0 + (392.0 - 224.0) * t;
        let height = 38.0 + (116.0 - 38.0) * t;
        let radius = 19.0 + (26.0 - 19.0) * t;
        let acc = st.accent_rgb;

        // Theme-adaptive frosted pill (DirectComposition alpha = zero black corners!)
        let (bg, rim, fg_pri, fg_sub, btn_bg, track_bg) = if st.is_light {
            (
                rgba_u8(250, 252, 255, 232),
                rgba_u8(acc[0], acc[1], acc[2], 78),
                rgba_u8(16, 20, 30, 255),
                rgba_u8(86, 96, 118, 255),
                rgba_u8(15, 23, 42, 16),
                rgba_u8(15, 23, 42, 26),
            )
        } else {
            (
                rgba_u8(12, 13, 18, 236),
                rgba_u8(acc[0], acc[1], acc[2], 92),
                rgba_u8(245, 247, 252, 255),
                rgba_u8(158, 168, 190, 255),
                rgba_u8(255, 255, 255, 20),
                rgba_u8(255, 255, 255, 32),
            )
        };
        let heart_red = rgba_u8(255, 55, 95, 255);
        let acc_col = rgba_u8(acc[0], acc[1], acc[2], 255);

        let now_s = self.last_tick.elapsed().as_secs_f32() + st.position_secs as f32;
        let mut eq_bars = div().flex().items_center().gap(px(2.0)).h(px(14.0));
        for i in 0..4usize {
            let phase = now_s * 6.5 + i as f32 * 1.15;
            let h = if st.is_playing {
                5.0 + (phase.sin() * 0.5 + 0.5) * 9.0
            } else {
                4.0
            };
            eq_bars = eq_bars.child(
                div()
                    .w(px(2.5))
                    .h(px(h))
                    .rounded(px(2.0))
                    .bg(acc_col),
            );
        }

        let prog = if st.duration_secs > 0.1 {
            (st.position_secs / st.duration_secs).clamp(0.0, 1.0) as f32
        } else {
            0.0
        };

        let st_open = self.state.clone();
        let st_open_2 = self.state.clone();
        let st_like = self.state.clone();
        let title_text: SharedString = if st.title.is_empty() {
            "Nimbus".into()
        } else {
            st.title.clone().into()
        };
        let artist_text: SharedString = if st.artist.is_empty() {
            "Ожидание трека".into()
        } else {
            st.artist.clone().into()
        };

        let cover_sz = 24.0 + 34.0 * t;
        let cover_el = if let Some(img_arc) = st.artwork {
            div()
                .w(px(cover_sz))
                .h(px(cover_sz))
                .flex_shrink_0()
                .rounded(px(if t > 0.4 { 12.0 } else { 12.0 }))
                .overflow_hidden()
                .child(img(img_arc).w(px(cover_sz)).h(px(cover_sz)))
                .into_any_element()
        } else {
            div()
                .w(px(cover_sz))
                .h(px(cover_sz))
                .flex_shrink_0()
                .rounded(px(12.0))
                .bg(btn_bg)
                .flex()
                .items_center()
                .justify_center()
                .child(icon_svg("icons/nimbus.svg").size(px(cover_sz * 0.62)).text_color(fg_pri))
                .into_any_element()
        };

        let pill = if t < 0.35 {
            // Compact `exuupery/island` pill state
            div()
                .id("di_pill")
                .w(px(width))
                .h(px(height))
                .px(px(9.0))
                .rounded(px(radius))
                .bg(bg)
                .border_1()
                .border_color(rim)
                .shadow(vec![
                    gpui::BoxShadow {
                        color: rgba_u8(acc[0], acc[1], acc[2], 54).into(),
                        offset: gpui::point(px(0.0), px(6.0)),
                        blur_radius: px(22.0),
                        spread_radius: px(0.0),
                        inset: false,
                    },
                    gpui::BoxShadow {
                        color: rgba_u8(255, 255, 255, if st.is_light { 190 } else { 58 }).into(),
                        offset: gpui::point(px(0.0), px(1.0)),
                        blur_radius: px(1.2),
                        spread_radius: px(0.0),
                        inset: true,
                    },
                ])
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .cursor_pointer()
                .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                    this.hovered = *hovered;
                    cx.notify();
                }))
                .on_click(move |_, _, _| {
                    st_open.lock().pending_open_main = true;
                })
                .child(cover_el)
                .child(
                    div()
                        .flex_1()
                        .overflow_hidden()
                        .text_xs()
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(fg_pri)
                        .child(title_text),
                )
                .child(eq_bars)
                .into_any_element()
        } else {
            // Expanded `exuupery/island` media card state
            let audio_prev = self.audio.clone();
            let audio_toggle = self.audio.clone();
            let audio_next = self.audio.clone();
            let fill_w = (364.0 * prog).max(2.0);
            div()
                .id("di_expanded")
                .w(px(width))
                .h(px(height))
                .p(px(13.0))
                .rounded(px(radius))
                .bg(bg)
                .border_1()
                .border_color(rim)
                .shadow(vec![
                    gpui::BoxShadow {
                        color: rgba_u8(0, 0, 0, if st.is_light { 44 } else { 145 }).into(),
                        offset: gpui::point(px(0.0), px(12.0)),
                        blur_radius: px(32.0),
                        spread_radius: px(0.0),
                        inset: false,
                    },
                    gpui::BoxShadow {
                        color: rgba_u8(255, 255, 255, if st.is_light { 200 } else { 62 }).into(),
                        offset: gpui::point(px(0.0), px(1.0)),
                        blur_radius: px(1.5),
                        spread_radius: px(0.0),
                        inset: true,
                    },
                ])
                .flex()
                .flex_col()
                .justify_between()
                .gap(px(8.0))
                .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                    this.hovered = *hovered;
                    cx.notify();
                }))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(10.0))
                        .child(
                            div()
                                .id("di_open_main")
                                .flex_1()
                                .flex()
                                .items_center()
                                .gap(px(10.0))
                                .overflow_hidden()
                                .cursor_pointer()
                                .on_click(move |_, _, _| {
                                    st_open_2.lock().pending_open_main = true;
                                })
                                .child(cover_el)
                                .child(
                                    div()
                                        .flex_1()
                                        .overflow_hidden()
                                        .flex()
                                        .flex_col()
                                        .child(
                                            div()
                                                .text_sm()
                                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                                .text_color(fg_pri)
                                                .child(title_text),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(fg_sub)
                                                .child(artist_text),
                                        ),
                                ),
                        )
                        .child(eq_bars),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.0))
                        .child(
                            div()
                                .w(px(364.0))
                                .h(px(4.0))
                                .rounded(px(2.0))
                                .bg(track_bg)
                                .overflow_hidden()
                                .child(div().h_full().w(px(fill_w)).rounded(px(2.0)).bg(fg_pri)),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(fg_sub)
                                        .child(format_time_secs(st.position_secs)),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(8.0))
                                        .child(
                                            div()
                                                .id("di_like")
                                                .size(px(26.0))
                                                .rounded(px(13.0))
                                                .bg(btn_bg)
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .cursor_pointer()
                                                .on_click(move |_, _, _| {
                                                    st_like.lock().pending_toggle_like = true;
                                                })
                                                .child(
                                                    icon_svg(if st.is_liked {
                                                        "icons/heart_filled.svg"
                                                    } else {
                                                        "icons/heart.svg"
                                                    })
                                                    .size(px(14.0))
                                                    .text_color(if st.is_liked {
                                                        heart_red
                                                    } else {
                                                        fg_sub
                                                    }),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .id("di_prev")
                                                .size(px(26.0))
                                                .rounded(px(13.0))
                                                .bg(btn_bg)
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .cursor_pointer()
                                                .on_click(move |_, _, _| audio_prev.prev_track())
                                                .child(icon_svg("icons/prev.svg").size(px(13.0)).text_color(fg_pri)),
                                        )
                                        .child(
                                            div()
                                                .id("di_play")
                                                .size(px(28.0))
                                                .rounded(px(14.0))
                                                .bg(fg_pri)
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .cursor_pointer()
                                                .on_click(move |_, _, _| audio_toggle.toggle_play_pause())
                                                .child(
                                                    icon_svg(if st.is_playing {
                                                        "icons/pause.svg"
                                                    } else {
                                                        "icons/play.svg"
                                                    })
                                                    .size(px(13.0))
                                                    .text_color(bg),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .id("di_next")
                                                .size(px(26.0))
                                                .rounded(px(13.0))
                                                .bg(btn_bg)
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .cursor_pointer()
                                                .on_click(move |_, _, _| audio_next.next_track())
                                                .child(icon_svg("icons/next.svg").size(px(13.0)).text_color(fg_pri)),
                                        ),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(fg_sub)
                                        .child(format_time_secs(st.duration_secs)),
                                ),
                        ),
                )
                .into_any_element()
        };

        div()
            .size_full()
            .flex()
            .items_start()
            .justify_center()
            .font_family("Golos Text")
            .child(pill)
            .into_any_element()
    }
}

pub fn spawn_island_window(
    cx: &mut App,
    state: SharedIslandState,
    audio: Arc<AudioEngine>,
) {
    let screen_w = primary_screen_width_px();
    let win_w = 420.0;
    let win_h = 132.0;
    let x = ((screen_w - win_w) * 0.5).max(0.0);
    let bounds = Bounds::new(point(px(x), px(8.0)), size(px(win_w), px(win_h)));
    let opts = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: Some(gpui::TitlebarOptions {
            title: Some("NimbusIslandOverlay".into()),
            appears_transparent: true,
            traffic_light_position: None,
        }),
        window_background: WindowBackgroundAppearance::Transparent,
        kind: WindowKind::PopUp,
        is_movable: false,
        focus: false,
        show: true,
        ..Default::default()
    };
    let task = cx.open_window(opts, move |_window, cx| {
        cx.new(|_| DynamicIslandView::new(state, audio))
    });
    cx.spawn(async move |_cx: &mut gpui::AsyncApp| {
        let _ = task.await;
    })
    .detach();
}
