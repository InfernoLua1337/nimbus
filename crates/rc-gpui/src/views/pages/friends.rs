use crate::app::NimbusGpuiApp;
use crate::assets::icon_svg;
use crate::theme::{GpuiPalette, rgba_u8};
use crate::views::{
    action_pill, artist_name_link, artwork_box, format_compact_num, format_time_ms, icon_btn,
    readable_accent, sliding_pill_bar,
};
use gpui::{AnyElement, Context, FontWeight, SharedString, div, prelude::*, px};
use rc_audio::PlaybackSnapshot;
use rc_core::{
    FriendActivityItem, FriendActivityKind, FriendPresence, JamConnectionStatus, LeaderboardPeriod,
};
use rc_ui_core::i18n::loc;
use std::sync::{Arc, OnceLock};
use std::time::Instant;
use parking_lot::Mutex;

const FRIEND_ROW_H: f32 = 58.0;
const FRIEND_ROW_GAP: f32 = 6.0;
const FRIEND_ROW_PITCH: f32 = FRIEND_ROW_H + FRIEND_ROW_GAP;

struct FriendsPanelAnim {
    last_friend_id: u64,
    last_tab: u8,
    enter_t: f32,
    sel_y: f32,
    sel_vel: f32,
    sel_target_y: f32,
    sel_active: bool,
    sel_opacity: f32,
    sel_target_opacity: f32,
    sel_initialized: bool,
    last_tick: Instant,
}

fn friends_anim_store() -> &'static Mutex<FriendsPanelAnim> {
    static STORE: OnceLock<Mutex<FriendsPanelAnim>> = OnceLock::new();
    STORE.get_or_init(|| {
        Mutex::new(FriendsPanelAnim {
            last_friend_id: 0,
            last_tab: 0,
            enter_t: 1.0,
            sel_y: 0.0,
            sel_vel: 0.0,
            sel_target_y: 0.0,
            sel_active: false,
            sel_opacity: 0.0,
            sel_target_opacity: 0.0,
            sel_initialized: false,
            last_tick: Instant::now(),
        })
    })
}

pub fn is_friend_panel_animating() -> bool {
    let st = friends_anim_store().lock();
    st.enter_t < 0.998 || st.sel_active || (st.sel_opacity - st.sel_target_opacity).abs() > 0.004
}

fn format_relative_time(iso: Option<&str>) -> Option<String> {
    let raw = iso?;
    let parsed = chrono::DateTime::parse_from_rfc3339(raw).ok()?;
    let secs = (chrono::Utc::now().timestamp() - parsed.timestamp()).max(0);
    if secs < 60 {
        Some(loc("just now", "только что").to_string())
    } else if secs < 3600 {
        let m = secs / 60;
        Some(format!("{m} {}", loc("min ago", "мин назад")))
    } else if secs < 86_400 {
        let h = secs / 3600;
        Some(format!("{h} {}", loc("h ago", "ч назад")))
    } else if secs < 86_400 * 30 {
        let d = secs / 86_400;
        Some(format!("{d} {}", loc("d ago", "дн назад")))
    } else {
        let mo = secs / (86_400 * 30);
        Some(format!("{mo} {}", loc("mo ago", "мес назад")))
    }
}

fn activity_kind_label(kind: FriendActivityKind) -> &'static str {
    match kind {
        FriendActivityKind::Like => loc("Liked", "Лайк"),
        FriendActivityKind::Repost => loc("Reposted", "Репост"),
        FriendActivityKind::Upload => loc("New track", "Новый трек"),
    }
}

/// Filters live friend presences strictly to friends who are **actively playing** music right now,
/// sorted alphabetically by username. Paused friends are never counted in "Сейчас слушают (N)" or
/// shown under a green `Live` badge.
pub(crate) fn filter_active_listening_friends(
    friends: impl IntoIterator<Item = FriendPresence>,
) -> Vec<FriendPresence> {
    let mut out: Vec<FriendPresence> = friends.into_iter().filter(|p| p.is_playing).collect();
    out.sort_by_key(|a| a.username.to_lowercase());
    out
}

pub fn render_friends(
    app: &mut NimbusGpuiApp,
    snap: &PlaybackSnapshot,
    pal: &GpuiPalette,
    cx: &mut Context<NimbusGpuiApp>,
) -> AnyElement {
    let stage_w = (app.viewport_size[0] - app.stage_insets[0] - app.stage_insets[1]).max(320.0);
    let pad_x = if stage_w < 860.0 { 16.0 } else { 28.0 };
    let col_gap = 16.0_f32;
    let inner_w = (stage_w - pad_x * 2.0).max(280.0);
    let max_left_for_right = (inner_w - col_gap - 320.0).max(220.0);
    let left_w = ((inner_w - col_gap) * 0.42)
        .clamp(220.0, 360.0)
        .min(max_left_for_right);
    let right_inner_w = (inner_w - left_w - col_gap - 36.0).max(180.0);
    let show_full_badge = right_inner_w >= 460.0;
    let show_kind_badge = right_inner_w >= 370.0;

    let _transp = rgba_u8(0, 0, 0, 0);
    let anim_on = app.hub.prefs.animations_enabled && !app.hub.prefs.performance_profile.is_lite();
    let live_pulse = if anim_on && !app.game_mode_active {
        0.5 + 0.5 * ((app.anim_elapsed_secs() * 2.8).sin() * 0.5 + 0.5)
    } else {
        1.0
    };
    let live_green = if pal.is_light {
        rgba_u8(22, 163, 74, (live_pulse * 255.0).round() as u8)
    } else {
        rgba_u8(34, 197, 94, (live_pulse * 255.0).round() as u8)
    };
    let live_green_solid = if pal.is_light {
        rgba_u8(22, 163, 74, 255)
    } else {
        rgba_u8(34, 197, 94, 255)
    };

    let ftab = app.friends_tab;
    let users = match ftab {
        0 => app.hub.social.mutual_friends.clone(),
        1 => app.hub.social.followings.clone(),
        _ => app.hub.social.followers.clone(),
    };
    let users_fallback = if users.is_empty() && ftab == 0 {
        app.hub.social.followings.clone()
    } else {
        users
    };

    if app.hub.selected_friend.is_none()
        && !app.hub.loading_friend_activity
        && let Some(first) = users_fallback.first().cloned()
    {
        app.hub.load_friend_activity(first);
    }

    let tab_labels = [
        SharedString::from(format!("{} ({})", loc("Mutual", "Взаимные"), app.hub.social.mutual_friends.len())),
        SharedString::from(format!("{} ({})", loc("Following", "Подписки"), app.hub.social.followings.len())),
        SharedString::from(format!("{} ({})", loc("Followers", "Подписчики"), app.hub.social.followers.len())),
        SharedString::from(loc("Top", "Топ")),
    ];
    let fr_tabs = sliding_pill_bar(
        app,
        "friends_tabs_seg",
        &tab_labels,
        Some(ftab as usize),
        13.0,
        6.0,
        pal.glass,
        pal.glass_elevated,
        pal,
        true,
        cx,
        |this, idx, cx| {
            this.friends_tab = idx as u8;
            if idx == 3 && this.hub.leaderboard.is_empty() && !this.hub.leaderboard_loading {
                let p = this.hub.leaderboard_period;
                this.hub.refresh_leaderboard(p);
            }
            cx.notify();
        },
    );

    if ftab == 3 {
        let board_view = render_leaderboard_panel(app, pal, cx);
        return div()
            .size_full()
            .min_w_0()
            .overflow_hidden()
            .px(px(pad_x))
            .pt(px(78.0))
            .pb(px(108.0))
            .flex()
            .flex_col()
            .gap(px(14.0))
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(px(12.0))
                    .child(
                        div()
                            .text_2xl()
                            .font_weight(FontWeight::BOLD)
                            .text_color(pal.text_primary)
                            .child(loc("Friends & Community", "Друзья и Сообщество")),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap(px(8.0))
                            .child(fr_tabs)
                            .child(
                                icon_btn(
                                    "fr_lb_refresh",
                                    "icons/refresh.svg",
                                    32.0,
                                    15.0,
                                    pal.text_secondary,
                                    pal.glass,
                                    pal.glass_elevated,
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    let p = this.hub.leaderboard_period;
                                    this.hub.refresh_leaderboard(p);
                                    this.hub.trigger_cloud_play_sync();
                                    cx.notify();
                                })),
                            ),
                    ),
            )
            .child(board_view)
            .into_any_element();
    }

    // Show ONLY actively playing friends (`is_playing == true`) in "Сейчас слушают" / Live.
    // Paused friends stay calmly in the regular friends list below without a misleading green Live badge.
    let live_list = filter_active_listening_friends(app.hub.live_friends.values().cloned());
    let has_active_live =
        app.hub.jam_status == JamConnectionStatus::Connected && !live_list.is_empty();

    // Top section of left column: "Сейчас слушают" (Live from Nimbus Server)
    let mut live_section = div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(8.0))
        .pb(px(10.0))
        .border_b_1()
        .border_color(pal.border);

    let server_label = match app.hub.jam_status {
        JamConnectionStatus::Connected if has_active_live => "Live".to_string(),
        JamConnectionStatus::Connected => loc("Idle", "Тихо").to_string(),
        JamConnectionStatus::Connecting => loc("Connecting…", "Подключение…").to_string(),
        JamConnectionStatus::Disconnected => loc("Offline", "Сервер оффлайн").to_string(),
    };

    live_section = live_section.child(
        div()
            .px(px(6.0))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(7.0))
                    .child(
                        div()
                            .flex_shrink_0()
                            .w(px(7.0))
                            .h(px(7.0))
                            .rounded(px(999.0))
                            .bg(if has_active_live {
                                live_green
                            } else {
                                pal.text_muted
                            }),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(pal.text_primary)
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .truncate()
                            .child(if live_list.is_empty() {
                                loc("Listening now", "Сейчас слушают").to_string()
                            } else {
                                format!(
                                    "{} ({})",
                                    loc("Listening now", "Сейчас слушают"),
                                    live_list.len()
                                )
                            }),
                    ),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .whitespace_nowrap()
                    .text_xs()
                    .text_color(if has_active_live {
                        live_green_solid
                    } else {
                        pal.text_muted
                    })
                    .child(server_label),
            ),
    );

    if live_list.is_empty() {
        live_section = live_section.child(
            div()
                .px(px(8.0))
                .py(px(6.0))
                .text_xs()
                .text_color(pal.text_muted)
                .child(if app.hub.jam_status == JamConnectionStatus::Connected {
                    loc(
                        "No Nimbus friends actively listening right now.",
                        "Сейчас никто из друзей в Nimbus активно не слушает музыку.",
                    )
                } else {
                    loc(
                        "Connect Nimbus Server in Advanced Settings to see live friends.",
                        "Подключи Nimbus Server в расширенных настройках, чтобы видеть друзей онлайн.",
                    )
                }),
        );
    } else {
        for (idx, p) in live_list.iter().take(6).enumerate() {
            let art = p
                .artwork_url
                .as_deref()
                .or(p.avatar_url.as_deref())
                .and_then(|u| app.images.get_or_load(u));
            let track_id = p.track_id;
            let permalink = p.permalink_url.clone();
            let pos_secs = if p.is_playing {
                Some(p.position_ms as f64 / 1000.0)
            } else {
                None
            };
            let jam_code = p.jam_code.clone();
            let title_str = if p.title.is_empty() {
                loc("Listening in Nimbus", "Слушает в Nimbus").to_string()
            } else {
                p.title.clone()
            };
            let sub_str = if p.artist.is_empty() {
                p.username.clone()
            } else {
                format!("{} · {}", p.artist, p.username)
            };

            let mut actions = div().flex().flex_wrap().items_center().gap(px(6.0)).pt(px(4.0));
            if track_id.is_some() || permalink.is_some() {
                let tid_c = track_id;
                let perm_c = permalink.clone();
                actions = actions.child(
                    div()
                        .id(("fr_live_play", idx))
                        .px(px(9.0))
                        .py(px(4.0))
                        .rounded(px(999.0))
                        .bg(pal.pill_active_bg)
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(pal.pill_active_fg)
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .gap(px(4.0))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.hub
                                .resolve_and_play_track(tid_c, perm_c.clone(), pos_secs, true);
                            cx.notify();
                        }))
                        .child(
                            icon_svg("icons/play.svg")
                                .size(px(10.0))
                                .text_color(pal.pill_active_fg),
                        )
                        .child(loc("Play", "Включить")),
                );
            }
            if let Some(code) = jam_code {
                let code_btn = code.clone();
                actions = actions.child(
                    div()
                        .id(("fr_live_jam", idx))
                        .px(px(9.0))
                        .py(px(4.0))
                        .rounded(px(999.0))
                        .bg(pal.accent_soft)
                        .border_1()
                        .border_color(pal.accent)
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(pal.text_primary)
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            crate::views::overlays::notify_jam_joining(&code_btn);
                            this.hub.jam_join_room(&code_btn);
                            this.jam_popover_open = true;
                            cx.notify();
                        }))
                        .child(format!("{} {code}", loc("Join Jam", "Зайти в Jam"))),
                );
            }

            let live_hkey = crate::views::hover_key("fr_live_row", idx);
            let live_ht = crate::views::hover_progress(live_hkey, 130.0, anim_on);
            live_section = live_section.child(
                div()
                    .id(("fr_live_row", idx))
                    .px(px(8.0))
                    .py(px(7.0))
                    .rounded(px(14.0))
                    .bg(crate::views::lerp_rgba(
                        if pal.is_legacy { pal.surface } else { pal.glass },
                        if pal.is_legacy { pal.surface_hover } else { pal.glass_elevated },
                        live_ht * 0.55,
                    ))
                    .border_1()
                    .border_color(if pal.is_legacy { pal.border } else { pal.glass_rim })
                    .on_hover(cx.listener(move |_, hovered: &bool, _, cx| {
                        crate::views::set_hover_state(live_hkey, *hovered);
                        cx.notify();
                    }))
                    .flex()
                    .items_start()
                    .gap(px(10.0))
                    .child({
                        let live_uid = p.sc_user_id;
                        div()
                            .id(("fr_live_av", idx))
                            .flex_shrink_0()
                            .cursor_pointer()
                            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                if live_uid > 0 {
                                    this.hub.open_artist(live_uid);
                                    cx.notify();
                                }
                            }))
                            .child(artwork_box(art, 42.0, 10.0, pal))
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.0))
                                    .child(
                                        div()
                                            .flex_shrink_0()
                                            .w(px(6.0))
                                            .h(px(6.0))
                                            .rounded(px(999.0))
                                            .bg(if p.is_playing {
                                                live_green
                                            } else {
                                                pal.text_muted
                                            }),
                                    )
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
                                            .child(title_str),
                                    ),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .text_xs()
                                    .text_color(pal.text_secondary)
                                    .whitespace_nowrap()
                                    .overflow_hidden()
                                    .truncate()
                                    .child(sub_str),
                            )
                            .child(actions),
                    ),
            );
        }
    }

    // Left scrollable list of SoundCloud friends with a critically-damped sliding selection capsule
    let sel_friend = app.hub.selected_friend.clone();
    let sel_fid = sel_friend.as_ref().map(|f| f.id).unwrap_or(0);
    let selected_idx = users_fallback
        .iter()
        .position(|u| sel_fid != 0 && u.id == sel_fid);

    let (panel_t, sel_y, sel_opacity) = {
        let mut st = friends_anim_store().lock();
        let now = Instant::now();
        let dt = now.duration_since(st.last_tick).as_secs_f32().clamp(0.001, 0.033);
        st.last_tick = now;

        let tab_changed = ftab != st.last_tab;
        if tab_changed {
            st.last_tab = ftab;
        }

        if let Some(idx) = selected_idx {
            let target_y = idx as f32 * FRIEND_ROW_PITCH;
            st.sel_target_y = target_y;
            st.sel_target_opacity = 1.0;
            if !anim_on || !st.sel_initialized || tab_changed {
                st.sel_y = target_y;
                st.sel_vel = 0.0;
                st.sel_active = false;
                st.sel_opacity = 1.0;
                st.sel_initialized = true;
            } else {
                if (st.sel_y - target_y).abs() > 0.25 || st.sel_vel.abs() > 0.5 {
                    st.sel_active = true;
                }
                if st.sel_active {
                    let accel = (target_y - st.sel_y) * 320.0 - st.sel_vel * 35.8;
                    st.sel_vel += accel * dt;
                    st.sel_y += st.sel_vel * dt;
                    if (target_y - st.sel_y).abs() < 0.2 && st.sel_vel.abs() < 0.5 {
                        st.sel_y = target_y;
                        st.sel_vel = 0.0;
                        st.sel_active = false;
                    }
                }
                let op_k = 1.0 - (-dt / 0.06).exp();
                st.sel_opacity += (1.0 - st.sel_opacity) * op_k;
                if (1.0 - st.sel_opacity).abs() < 0.004 {
                    st.sel_opacity = 1.0;
                }
            }
        } else {
            st.sel_target_opacity = 0.0;
            st.sel_active = false;
            if !anim_on {
                st.sel_opacity = 0.0;
            } else {
                let op_k = 1.0 - (-dt / 0.06).exp();
                st.sel_opacity += (0.0 - st.sel_opacity) * op_k;
                if st.sel_opacity < 0.004 {
                    st.sel_opacity = 0.0;
                }
            }
        }

        if sel_fid != st.last_friend_id {
            st.last_friend_id = sel_fid;
            st.enter_t = if anim_on { 0.0 } else { 1.0 };
        } else if st.enter_t < 1.0 {
            st.enter_t = (st.enter_t + dt / 0.28).min(1.0);
        }
        let inv = 1.0 - st.enter_t.clamp(0.0, 1.0);
        let eased = 1.0 - inv * inv * inv * inv * inv;
        (eased, st.sel_y, st.sel_opacity)
    };
    let active_accent = readable_accent(pal);
    let fr_scroll_h = app.smooth_scroll.handle("friends_list");
    let mut left_list = div()
        .id("friends_list")
        .track_scroll(&fr_scroll_h)
        .on_scroll(cx.listener(|this, ev: &gpui::ScrollEvent, _, cx| {
            let dy = f32::from(ev.delta.pixel_delta(px(52.0)).y);
            this.smooth_scroll.push_wheel_y("friends_list", dy, None);
            cx.stop_propagation();
            cx.notify();
        }))
        .flex_1()
        .w_full()
        .min_w_0()
        .overflow_y_scroll()
        .overflow_x_hidden()
        .pt(px(8.0));

    let mut rows_wrap = div()
        .relative()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(FRIEND_ROW_GAP));

    if users_fallback.is_empty() {
        rows_wrap = rows_wrap.child(
            div()
                .p(px(16.0))
                .text_xs()
                .text_color(pal.text_secondary)
                .child(if app.hub.loading_social {
                    loc("Loading friends from SoundCloud…", "Загружаем друзей из SoundCloud…")
                } else {
                    loc(
                        "Nobody here yet. Follow artists & friends!",
                        "Здесь пока пусто - подписывайся на друзей и артистов!",
                    )
                }),
        );
    } else if sel_opacity > 0.01 {
        let acc = pal.accent_rgb;
        rows_wrap = rows_wrap.child(
            div()
                .absolute()
                .left_0()
                .right_0()
                .top(px(sel_y))
                .h(px(FRIEND_ROW_H))
                .rounded(px(14.0))
                .opacity(sel_opacity)
                .bg(rgba_u8(acc[0], acc[1], acc[2], if pal.is_light { 36 } else { 44 }))
                .border_1()
                .border_color(rgba_u8(acc[0], acc[1], acc[2], if pal.is_light { 128 } else { 156 }))
                .shadow(vec![gpui::BoxShadow {
                    color: rgba_u8(acc[0], acc[1], acc[2], if pal.is_light { 24 } else { 36 }).into(),
                    offset: gpui::point(px(0.0), px(4.0)),
                    blur_radius: px(14.0),
                    spread_radius: px(0.0),
                    inset: false,
                }])
                .child(
                    div()
                        .absolute()
                        .left(px(3.0))
                        .top(px(14.0))
                        .bottom(px(14.0))
                        .w(px(3.0))
                        .rounded(px(99.0))
                        .bg(active_accent),
                ),
        );
    }

    let transp = rgba_u8(0, 0, 0, 0);
    let fr_idle_bg = if pal.is_legacy { pal.card } else { pal.glass };
    let fr_hov_bg = if pal.is_legacy {
        pal.card_hover
    } else {
        pal.glass_elevated
    };
    let fr_idle_rim = if pal.is_legacy {
        pal.border
    } else {
        pal.glass_rim
    };
    let fr_sel_base = crate::views::hover_key("fr_sel", ftab as usize);

    for (i, u) in users_fallback.into_iter().enumerate() {
        let selected = selected_idx == Some(i);
        let following = app.hub.followed_ids.contains(&u.id);
        let is_online = app.hub.live_friends.contains_key(&u.id);
        let uid = u.id;
        let uname = u.display_name().to_string();
        let u_click = u.clone();
        let av = app
            .images
            .get_or_load(u.avatar_hq().as_deref().unwrap_or(""));
        let fr_hkey = crate::views::hover_key("fr_user", i);
        let fr_ht = crate::views::hover_progress(fr_hkey, 130.0, anim_on);
        let fr_skey = fr_sel_base.wrapping_add(uid.wrapping_mul(0x9e3779b97f4a7c15));
        crate::views::set_hover_state(fr_skey, selected);
        let sel_t = crate::views::hover_progress(fr_skey, 180.0, anim_on);
        let unsel_bg = crate::views::lerp_rgba(fr_idle_bg, fr_hov_bg, fr_ht * 0.58);
        let fr_bg = crate::views::lerp_rgba(unsel_bg, transp, sel_t);
        let fr_border = crate::views::lerp_rgba(fr_idle_rim, transp, sel_t);
        let name_col = crate::views::lerp_rgba(pal.text_secondary, pal.text_primary, sel_t.max(fr_ht * 0.65));

        rows_wrap = rows_wrap.child(
            div()
                .id(("fr_user", i))
                .relative()
                .h(px(FRIEND_ROW_H))
                .px(px(12.0))
                .rounded(px(14.0))
                .bg(fr_bg)
                .border_1()
                .border_color(fr_border)
                .cursor_pointer()
                .active(|s| s.opacity(0.84))
                .on_hover(cx.listener(move |_, hovered: &bool, _, cx| {
                    crate::views::set_hover_state(fr_hkey, *hovered);
                    cx.notify();
                }))
                .flex()
                .items_center()
                .justify_between()
                .gap(px(10.0))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.hub.load_friend_activity(u_click.clone());
                    cx.notify();
                }))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .gap(px(10.0))
                        .child({
                            let uid_av = uid;
                            div()
                                .id(("fr_user_av", i))
                                .relative()
                                .flex_shrink_0()
                                .cursor_pointer()
                                .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.hub.open_artist(uid_av);
                                    cx.notify();
                                }))
                                .child(artwork_box(av, 38.0, 19.0, pal))
                                .children(is_online.then(|| {
                                    div()
                                        .absolute()
                                        .right(px(0.0))
                                        .bottom(px(0.0))
                                        .w(px(10.0))
                                        .h(px(10.0))
                                        .rounded(px(999.0))
                                        .bg(live_green_solid)
                                        .border_2()
                                        .border_color(pal.glass)
                                }))
                        })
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
                                        .min_w_0()
                                        .flex()
                                        .items_center()
                                        .child(artist_name_link(
                                            ("fr_user_nick", i),
                                            crate::views::hover_key("fr_user_nick", i),
                                            uname.clone(),
                                            uid,
                                            12.0,
                                            if selected {
                                                FontWeight::SEMIBOLD
                                            } else {
                                                FontWeight::MEDIUM
                                            },
                                            if selected { pal.text_primary } else { name_col },
                                            pal.text_primary,
                                            pal,
                                            anim_on,
                                            cx,
                                        )),
                                )
                                .child(div().text_xs().text_color(pal.text_secondary).child(
                                    if is_online {
                                        loc("Online in Nimbus", "Онлайн в Nimbus").to_string()
                                    } else {
                                        format!(
                                            "{} {} · {} {}",
                                            format_compact_num(u.followers_count),
                                            loc("fol.", "подп."),
                                            u.track_count,
                                            loc("tracks", "треков")
                                        )
                                    },
                                )),
                        ),
                )
                .child(
                    action_pill(
                        ("fr_follow", i),
                        if following {
                            loc("Following", "Вы подписаны")
                        } else {
                            loc("Follow", "Подписаться")
                        },
                        if following {
                            pal.surface
                        } else {
                            pal.pill_active_bg
                        },
                        if following {
                            pal.text_secondary
                        } else {
                            pal.pill_active_fg
                        },
                        pal,
                    )
                    .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.hub.toggle_follow(uid, &uname);
                        cx.notify();
                    })),
                ),
        );
    }
    left_list = left_list.child(rows_wrap);

    // Right column: SoundCloud public activity feed (likes, reposts, uploads with relative time)
    let panel_offset_x = (1.0 - panel_t) * 16.0;
    let header_offset_x = (1.0 - panel_t) * 10.0;
    let sel_av = sel_friend
        .as_ref()
        .and_then(|f| app.images.get_or_load(f.avatar_hq().as_deref().unwrap_or("")));
    let items: Vec<FriendActivityItem> = app.hub.friend_activity_items.clone();
    let queue_arc = Arc::new(
        items
            .iter()
            .map(|it| it.track.clone())
            .collect::<Vec<_>>(),
    );
    let cur_tid = snap.current_track.as_ref().map(|t| t.id);
    let is_playing_now = snap.state.is_active();

    let right_body: AnyElement = if app.hub.loading_friend_activity && items.is_empty() {
        div()
            .flex_1()
            .flex()
            .items_center()
            .justify_center()
            .text_sm()
            .text_color(pal.text_secondary)
            .child(loc(
                "Loading friend's SoundCloud activity…",
                "Загружаем активность друга из SoundCloud…",
            ))
            .into_any_element()
    } else if items.is_empty() {
        div()
            .flex_1()
            .flex()
            .items_center()
            .justify_center()
            .text_sm()
            .text_color(pal.text_muted)
            .child(loc(
                "No recent public likes, reposts, or uploads yet.",
                "Пока нет недавних лайков, репостов или новых треков.",
            ))
            .into_any_element()
    } else {
        let act_scroll_h = app.smooth_scroll.handle("friend_act_feed");
        let mut feed_col = div()
            .id("friend_act_feed")
            .track_scroll(&act_scroll_h)
            .on_scroll(cx.listener(|this, ev: &gpui::ScrollEvent, _, cx| {
                let dy = f32::from(ev.delta.pixel_delta(px(54.0)).y);
                this.smooth_scroll
                    .push_wheel_y("friend_act_feed", dy, None);
                cx.stop_propagation();
                cx.notify();
            }))
            .size_full()
            .min_w_0()
            .overflow_y_scroll()
            .overflow_x_hidden()
            .flex()
            .flex_col()
            .gap(px(4.0));

        for (idx, item) in items.iter().enumerate() {
            let tr = &item.track;
            let is_cur = cur_tid == Some(tr.id);
            let art = tr
                .small_artwork_url()
                .and_then(|u| app.images.get_or_load(&u));
            let rel_time = format_relative_time(item.created_at.as_deref());
            let kind_txt = activity_kind_label(item.kind);
            let meta_badge = if show_full_badge {
                Some(match rel_time {
                    Some(rt) => format!("{kind_txt} · {rt}"),
                    None => kind_txt.to_string(),
                })
            } else if show_kind_badge {
                Some(kind_txt.to_string())
            } else {
                None
            };
            let q_click = Arc::clone(&queue_arc);
            let tr_ctx = tr.clone();

            let act_hkey = crate::views::hover_key("fr_act_row", idx);
            let act_ht = crate::views::hover_progress(act_hkey, 130.0, anim_on);
            let act_bg = if is_cur {
                pal.accent_soft
            } else {
                crate::views::lerp_rgba(
                    if pal.is_legacy { pal.card } else { pal.glass },
                    if pal.is_legacy { pal.card_hover } else { pal.glass_elevated },
                    act_ht * 0.55,
                )
            };
            feed_col = feed_col.child(
                div()
                    .id(("fr_act_row", idx))
                    .px(px(10.0))
                    .py(px(8.0))
                    .rounded(px(14.0))
                    .bg(act_bg)
                    .border_1()
                    .border_color(if is_cur {
                        pal.accent
                    } else if pal.is_legacy {
                        pal.border
                    } else {
                        pal.glass_rim
                    })
                    .cursor_pointer()
                    .active(|s| s.opacity(0.82))
                    .on_hover(cx.listener(move |_, hovered: &bool, _, cx| {
                        crate::views::set_hover_state(act_hkey, *hovered);
                        cx.notify();
                    }))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.0))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if is_cur {
                            this.player_toggle_play_pause();
                        } else {
                            if !this.hub.jam_is_guest() {
                                this.audio.set_discord_context_title(None);
                            }
                            this.player_play_queue((*q_click).clone(), idx);
                        }
                        cx.notify();
                    }))
                    .on_mouse_down(
                        gpui::MouseButton::Right,
                        cx.listener(move |this, ev: &gpui::MouseDownEvent, _, cx| {
                            this.open_track_context_menu(tr_ctx.clone(), ev.position);
                            cx.stop_propagation();
                            cx.notify();
                        }),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(px(11.0))
                            .child(artwork_box(art, 42.0, 10.0, pal))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.0))
                                    .child(
                                        div()
                                            .w_full()
                                            .text_sm()
                                            .font_weight(if is_cur {
                                                FontWeight::SEMIBOLD
                                            } else {
                                                FontWeight::MEDIUM
                                            })
                                            .text_color(if is_cur {
                                                active_accent
                                            } else {
                                                pal.text_primary
                                            })
                                            .whitespace_nowrap()
                                            .overflow_hidden()
                                            .truncate()
                                            .child(tr.title.clone()),
                                    )
                                    .child(
                                        div()
                                            .w_full()
                                            .min_w_0()
                                            .flex()
                                            .items_center()
                                            .child(artist_name_link(
                                                ("fr_act_art", idx),
                                                crate::views::hover_key("fr_act_art", idx),
                                                tr.user.display_name().to_string(),
                                                tr.user.id,
                                                12.0,
                                                FontWeight::NORMAL,
                                                pal.text_secondary,
                                                pal.text_primary,
                                                pal,
                                                anim_on,
                                                cx,
                                            )),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .gap(px(10.0))
                            .children(meta_badge.map(|badge| {
                                div()
                                    .px(px(8.0))
                                    .py(px(3.0))
                                    .rounded(px(999.0))
                                    .bg(pal.surface)
                                    .text_xs()
                                    .text_color(pal.text_secondary)
                                    .whitespace_nowrap()
                                    .child(badge)
                            }))
                            .child(
                                div()
                                    .min_w(px(38.0))
                                    .flex_shrink_0()
                                    .whitespace_nowrap()
                                    .text_right()
                                    .text_xs()
                                    .text_color(if is_cur && is_playing_now {
                                        active_accent
                                    } else {
                                        pal.text_muted
                                    })
                                    .child(format_time_ms(tr.duration_ms())),
                            ),
                    ),
            );
        }

        feed_col.into_any_element()
    };

    let right_header = if let Some(ref f) = sel_friend {
        let fid = f.id;
        div()
            .w_full()
            .min_w_0()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(12.0))
            .pb(px(12.0))
            .border_b_1()
            .border_color(pal.border)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(12.0))
                    .child(
                        div()
                            .id("fr_hdr_av")
                            .flex_shrink_0()
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.hub.open_artist(fid);
                                cx.notify();
                            }))
                            .child(artwork_box(sel_av, 44.0, 22.0, pal)),
                    )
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
                                    .min_w_0()
                                    .flex()
                                    .items_center()
                                    .child(artist_name_link(
                                        "fr_hdr_nick",
                                        crate::views::hover_key_str("fr_hdr_nick"),
                                        f.display_name().to_string(),
                                        fid,
                                        17.0,
                                        FontWeight::BOLD,
                                        pal.text_primary,
                                        readable_accent(pal),
                                        pal,
                                        anim_on,
                                        cx,
                                    )),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .text_xs()
                                    .text_color(pal.text_secondary)
                                    .whitespace_nowrap()
                                    .overflow_hidden()
                                    .truncate()
                                    .child(format!(
                                        "{}: {} · {}",
                                        loc("Followers", "Подписчиков"),
                                        format_compact_num(f.followers_count),
                                        loc(
                                            "Likes, reposts and new releases on SoundCloud",
                                            "Лайки, репосты и новинки в SoundCloud",
                                        )
                                    )),
                            ),
                    ),
            )
            .child(
                action_pill(
                    "fr_open_prof",
                    loc("Open profile", "Открыть профиль"),
                    pal.surface,
                    pal.text_primary,
                    pal,
                )
                .flex_shrink_0()
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.hub.open_artist(fid);
                    cx.notify();
                })),
            )
            .into_any_element()
    } else {
        div()
            .text_base()
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(pal.text_secondary)
            .child(loc("Select a friend on the left", "Выбери друга слева"))
            .into_any_element()
    };

    // pb(px(108.0)) guarantees both glass columns terminate cleanly ABOVE the centered bottom player dock!
    div()
        .size_full()
        .min_w_0()
        .overflow_hidden()
        .px(px(pad_x))
        .pt(px(78.0))
        .pb(px(108.0))
        .flex()
        .flex_col()
        .gap(px(14.0))
        .child(
            div()
                .w_full()
                .min_w_0()
                .flex()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(px(12.0))
                .child(
                    div()
                        .text_2xl()
                        .font_weight(FontWeight::BOLD)
                        .text_color(pal.text_primary)
                        .child(loc("Friends & Community", "Друзья и Сообщество")),
                )
                .child(
                    div()
                        .min_w_0()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap(px(8.0))
                        .child(fr_tabs)
                        .child(
                            icon_btn(
                                "fr_refresh",
                                "icons/refresh.svg",
                                32.0,
                                15.0,
                                pal.text_secondary,
                                pal.glass,
                                pal.glass_elevated,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.hub.load_social();
                                this.hub.jam_client.reconnect();
                                cx.notify();
                            })),
                        ),
                ),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .flex()
                .gap(px(col_gap))
                .child(
                    div()
                        .w(px(left_w))
                        .h_full()
                        .min_w_0()
                        .flex_shrink_0()
                        .overflow_hidden()
                        .p(px(12.0))
                        .rounded(px(22.0))
                        .bg(pal.glass)
                        .border_1()
                        .border_color(pal.glass_rim)
                        .flex()
                        .flex_col()
                        .child(live_section)
                        .child(left_list),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .overflow_hidden()
                        .p(px(18.0))
                        .rounded(px(22.0))
                        .bg(pal.glass)
                        .border_1()
                        .border_color(pal.glass_rim)
                        .flex()
                        .flex_col()
                        .gap(px(12.0))
                        .child(
                            div()
                                .relative()
                                .left(px(header_offset_x))
                                .opacity(panel_t)
                                .child(right_header),
                        )
                        .child(
                            div()
                                .relative()
                                .left(px(panel_offset_x))
                                .opacity(panel_t)
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .child(right_body),
                        ),
                ),
        )
        .into_any_element()
}

fn render_leaderboard_panel(
    app: &mut NimbusGpuiApp,
    pal: &GpuiPalette,
    cx: &mut Context<NimbusGpuiApp>,
) -> AnyElement {
    let period = app.hub.leaderboard_period;
    let period_idx = match period {
        LeaderboardPeriod::Days7 => 0,
        LeaderboardPeriod::Days30 => 1,
        LeaderboardPeriod::AllTime => 2,
    };
    let period_labels = [
        SharedString::from(loc("7 days", "7 дней")),
        SharedString::from(loc("30 days", "30 дней")),
        SharedString::from(loc("All time", "Всё время")),
    ];
    let period_bar = sliding_pill_bar(
        app,
        "lb_period_seg",
        &period_labels,
        Some(period_idx),
        12.5,
        5.0,
        pal.glass_elevated,
        pal.card_hover,
        pal,
        true,
        cx,
        |this, idx, cx| {
            let next = match idx {
                0 => LeaderboardPeriod::Days7,
                1 => LeaderboardPeriod::Days30,
                _ => LeaderboardPeriod::AllTime,
            };
            this.hub.refresh_leaderboard(next);
            cx.notify();
        },
    );

    let show_me = app.hub.prefs.show_in_leaderboard;
    let my_uid = app.hub.current_user_id();
    let acc = pal.accent_rgb;
    let active_accent = readable_accent(pal);

    let privacy_pill = div()
        .id("lb_privacy_btn")
        .px(px(12.0))
        .py(px(6.0))
        .rounded(px(99.0))
        .cursor_pointer()
        .bg(if show_me {
            rgba_u8(acc[0], acc[1], acc[2], if pal.is_light { 34 } else { 42 })
        } else {
            pal.glass_elevated
        })
        .border_1()
        .border_color(if show_me {
            rgba_u8(acc[0], acc[1], acc[2], 120)
        } else {
            pal.glass_rim
        })
        .text_xs()
        .font_weight(FontWeight::MEDIUM)
        .text_color(if show_me {
            active_accent
        } else {
            pal.text_secondary
        })
        .child(if show_me {
            loc("Visible in top", "Я в топе: вкл")
        } else {
            loc("Hidden from top", "Я в топе: скрыт")
        })
        .on_click(cx.listener(|this, _, _, cx| {
            let next = !this.hub.prefs.show_in_leaderboard;
            this.hub.set_show_in_leaderboard(next);
            cx.notify();
        }));

    let mut list = div()
        .id("lb_scroll")
        .flex_1()
        .min_w_0()
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .gap(px(6.0))
        .pr(px(4.0));

    if app.hub.leaderboard_loading && app.hub.leaderboard.is_empty() {
        list = list.child(
            div()
                .py(px(36.0))
                .flex()
                .items_center()
                .justify_center()
                .text_sm()
                .text_color(pal.text_secondary)
                .child(loc("Loading leaderboard…", "Загрузка топа…")),
        );
    } else if let Some(ref err) = app.hub.leaderboard_error
        && app.hub.leaderboard.is_empty()
    {
        list = list.child(
            div()
                .py(px(36.0))
                .px(px(16.0))
                .flex()
                .flex_col()
                .items_center()
                .gap(px(6.0))
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(pal.text_primary)
                        .child(loc("Server unavailable", "Сервер недоступен")),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(pal.text_muted)
                        .child(err.clone()),
                ),
        );
    } else if app.hub.leaderboard.is_empty() {
        list = list.child(
            div()
                .py(px(36.0))
                .flex()
                .items_center()
                .justify_center()
                .text_sm()
                .text_color(pal.text_secondary)
                .child(loc(
                    "No listening activity recorded for this period yet",
                    "За этот период пока нет прослушиваний",
                )),
        );
    } else {
        for entry in app.hub.leaderboard.clone() {
            let is_me = my_uid == Some(entry.sc_user_id);
            let av = app
                .images
                .get_or_load(entry.avatar_url.as_deref().unwrap_or(""));
            let rank_color = match entry.rank {
                1 => rgba_u8(255, 206, 68, 255),
                2 => rgba_u8(204, 214, 228, 255),
                3 => rgba_u8(214, 146, 94, 255),
                _ => pal.text_muted,
            };
            let hours = entry.total_minutes / 60;
            let mins = entry.total_minutes % 60;
            let time_label = if hours > 0 {
                format!("{hours} {} {mins} {}", loc("h", "ч"), loc("m", "м"))
            } else {
                format!("{mins} {}", loc("min", "мин"))
            };
            list = list.child(
                div()
                    .w_full()
                    .px(px(14.0))
                    .py(px(10.0))
                    .rounded(px(14.0))
                    .bg(if is_me {
                        rgba_u8(acc[0], acc[1], acc[2], if pal.is_light { 28 } else { 36 })
                    } else {
                        pal.glass_elevated
                    })
                    .border_1()
                    .border_color(if is_me {
                        rgba_u8(acc[0], acc[1], acc[2], 140)
                    } else {
                        pal.glass_rim
                    })
                    .flex()
                    .items_center()
                    .gap(px(12.0))
                    .child(
                        div()
                            .w(px(32.0))
                            .flex_shrink_0()
                            .text_sm()
                            .font_weight(FontWeight::BOLD)
                            .text_color(rank_color)
                            .child(format!("#{}", entry.rank)),
                    )
                    .child(artwork_box(av, 36.0, 18.0, pal))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .truncate()
                                    .text_sm()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.text_primary)
                                    .child(entry.username),
                            )
                            .when(is_me, |el| {
                                el.child(
                                    div()
                                        .px(px(6.0))
                                        .py(px(1.0))
                                        .rounded(px(99.0))
                                        .bg(rgba_u8(acc[0], acc[1], acc[2], 48))
                                        .text_xs()
                                        .text_color(active_accent)
                                        .child(loc("You", "Вы")),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_xs()
                            .text_color(pal.text_muted)
                            .child(format!("{} {}", entry.plays, loc("plays", "просл."))),
                    )
                    .child(
                        div()
                            .w(px(86.0))
                            .flex_shrink_0()
                            .flex()
                            .justify_end()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(pal.text_primary)
                            .child(time_label),
                    ),
            );
        }
    }

    div()
        .flex_1()
        .min_w_0()
        .overflow_hidden()
        .p(px(18.0))
        .rounded(px(22.0))
        .bg(pal.glass)
        .border_1()
        .border_color(pal.glass_rim)
        .flex()
        .flex_col()
        .gap(px(12.0))
        .child(
            div()
                .w_full()
                .flex()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(px(10.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(10.0))
                        .child(
                            div()
                                .text_lg()
                                .font_weight(FontWeight::BOLD)
                                .text_color(pal.text_primary)
                                .child(loc("Top Listeners", "Топ слушателей")),
                        )
                        .child(period_bar),
                )
                .child(privacy_pill),
        )
        .child(list)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_presence(id: u64, name: &str, is_playing: bool) -> FriendPresence {
        FriendPresence {
            sc_user_id: id,
            username: name.to_string(),
            avatar_url: None,
            track_id: Some(100 + id),
            permalink_url: None,
            title: "Vibrator".to_string(),
            artist: "Pittkiid".to_string(),
            artwork_url: None,
            is_playing,
            position_ms: 12_000,
            duration_ms: 180_000,
            updated_at_ms: 0,
            jam_code: None,
        }
    }

    #[test]
    fn paused_friends_are_excluded_from_live_section() {
        let input = vec![
            mk_presence(1, "Максон", false),
            mk_presence(2, "zoya", true),
            mk_presence(3, "Alex", true),
            mk_presence(4, "Борис", false),
        ];
        let live = filter_active_listening_friends(input);
        assert_eq!(live.len(), 2, "only actively playing friends must appear in Live");
        assert!(live.iter().all(|p| p.is_playing));
        assert_eq!(live[0].username, "Alex");
        assert_eq!(live[1].username, "zoya");

        // When everyone is paused, Live list must be empty (no false "Сейчас слушают (1) Live").
        let only_paused = filter_active_listening_friends(vec![mk_presence(1, "Максон", false)]);
        assert!(only_paused.is_empty());
    }
}
