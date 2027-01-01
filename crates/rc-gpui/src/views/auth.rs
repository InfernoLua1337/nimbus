use crate::app::NimbusGpuiApp;
use crate::assets::icon_svg;
use crate::text_input::ActiveTextField;
use crate::theme::{GpuiPalette, chrome_glass, rgba_u8};
use crate::views::{
    action_pill_smooth, hover_key_str, hover_progress, lerp_rgba, render_loading_spinner,
    set_hover_state, text_box_display,
};
use gpui::{
    AnyElement, Context, FontWeight, div, linear_color_stop, linear_gradient, point, prelude::*, px,
};
use rc_net::{DesyncStrategy, NetMode};
use rc_ui_core::hub::AuthPhase;
use rc_ui_core::i18n::loc;

/// Full-stage atmospheric Nimbus sign-in screen — calm centered Liquid Glass monolith
/// with subtle cover-neutral ambient depth and zero topbar clutter.
pub fn render_auth_screen(
    app: &mut NimbusGpuiApp,
    pal: &GpuiPalette,
    cx: &mut Context<NimbusGpuiApp>,
) -> AnyElement {
    let waiting = matches!(app.hub.auth, AuthPhase::SigningIn | AuthPhase::CheckingSaved);
    let saved_cfg = app.hub.api.net().config();
    app.hub.net_draft.ensure_initialized(&saved_cfg);
    let anim_on = app.hub.prefs.animations_enabled && !app.hub.prefs.performance_profile.is_lite();
    let acc = pal.accent_rgb;
    let glass = chrome_glass(pal, 1.0);

    let card_bg: gpui::Background = if pal.is_legacy {
        pal.card.into()
    } else {
        glass.bg
    };
    let card_r = 26.0;
    let primary_shadow_alpha = if pal.is_light { 30 } else { 132 };
    let logo_tile_bg = linear_gradient(
        145.0,
        linear_color_stop(
            rgba_u8(acc[0], acc[1], acc[2], if pal.is_light { 42 } else { 62 }),
            0.0,
        ),
        linear_color_stop(glass.subtle_fill, 1.0),
    );
    let logo_rim = if pal.is_light {
        rgba_u8(acc[0], acc[1], acc[2], 70)
    } else {
        rgba_u8(255, 255, 255, 42)
    };

    let is_win11 = rc_ui_core::win_sys::is_windows_11();
    let use_light_shadow = !is_win11 || app.hub.prefs.performance_profile.is_lite();
    let card_shadows = if use_light_shadow {
        vec![gpui::BoxShadow {
            color: rgba_u8(0, 0, 0, primary_shadow_alpha.min(96)).into(),
            offset: point(px(0.0), px(12.0)),
            blur_radius: px(28.0),
            spread_radius: px(0.0),
            inset: false,
        }]
    } else {
        vec![
            gpui::BoxShadow {
                color: rgba_u8(0, 0, 0, primary_shadow_alpha).into(),
                offset: point(px(0.0), px(24.0)),
                blur_radius: px(64.0),
                spread_radius: px(0.0),
                inset: false,
            },
            gpui::BoxShadow {
                color: rgba_u8(255, 255, 255, if pal.is_light { 190 } else { 44 }).into(),
                offset: point(px(0.0), px(1.0)),
                blur_radius: px(1.5),
                spread_radius: px(0.0),
                inset: true,
            },
        ]
    };

    let mut card = div()
        .relative()
        .w(px(416.0))
        .max_w(px(440.0))
        .p(px(34.0))
        .rounded(px(card_r))
        .bg(card_bg)
        .border_1()
        .border_color(glass.rim)
        .shadow(card_shadows)
        .flex()
        .flex_col()
        .gap(px(20.0));

    // Centered sculptural brand lockup
    card = card.child(
        div()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(14.0))
            .child(
                div()
                    .w(px(62.0))
                    .h(px(62.0))
                    .rounded(px(20.0))
                    .bg(logo_tile_bg)
                    .border_1()
                    .border_color(logo_rim)
                    .shadow(vec![gpui::BoxShadow {
                        color: rgba_u8(acc[0], acc[1], acc[2], if pal.is_light { 42 } else { 64 }).into(),
                        offset: point(px(0.0), px(10.0)),
                        blur_radius: px(28.0),
                        spread_radius: px(0.0),
                        inset: false,
                    }])
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        icon_svg("icons/nimbus.svg")
                            .w(px(36.0))
                            .h(px(25.0))
                            .text_color(pal.text_primary),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(6.0))
                    .child(
                        div()
                            .text_size(px(24.0))
                            .font_weight(FontWeight::BOLD)
                            .text_color(pal.text_primary)
                            .child(loc("Welcome to Nimbus", "Вход в Nimbus")),
                    )
                    .child(
                        div()
                            .max_w(px(310.0))
                            .text_xs()
                            .text_center()
                            .text_color(pal.text_secondary)
                            .child(if waiting {
                                loc(
                                    "Connecting your SoundCloud session…",
                                    "Подключаем твой аккаунт SoundCloud…",
                                )
                            } else {
                                loc(
                                    "Sign in with SoundCloud to open your library, My Wave, and Jam.",
                                    "Подключи SoundCloud, чтобы слушать библиотеку, «Мою волну» и Jam.",
                                )
                            }),
                    ),
            ),
    );

    if waiting {
        let mut retry_note: Option<String> = None;
        let stage_msg = if matches!(app.hub.auth, AuthPhase::CheckingSaved) {
            loc("Checking saved session…", "Проверяем сохранённую сессию…").to_string()
        } else if let Some(ref st) = app.hub.browser_login_stage {
            match st {
                rc_core::auth::BrowserLoginStage::LaunchingBrowser => {
                    loc("Opening sign-in window…", "Открываем окно входа…").to_string()
                }
                rc_core::auth::BrowserLoginStage::WaitingForSignIn => loc(
                    "Finish signing in in the SoundCloud window Nimbus opened.",
                    "Заверши вход в окне SoundCloud, которое открыл Nimbus.",
                )
                .to_string(),
                rc_core::auth::BrowserLoginStage::SavingSession => {
                    loc("Saving session…", "Сохраняем сессию…").to_string()
                }
                rc_core::auth::BrowserLoginStage::VerifyingSession => {
                    loc("Confirming your SoundCloud account…", "Подтверждаем аккаунт SoundCloud…")
                        .to_string()
                }
                rc_core::auth::BrowserLoginStage::VerificationRetrying {
                    reason,
                    retry_in_secs,
                } => {
                    retry_note = Some(reason.clone());
                    format!(
                        "{} {retry_in_secs} {}…",
                        loc("Retrying confirmation in", "Повтор подтверждения через"),
                        loc("s", "с"),
                    )
                }
            }
        } else {
            loc("Verifying session…", "Проверяем сессию…").to_string()
        };

        card = card.child(
            div()
                .p(px(16.0))
                .rounded(px(16.0))
                .bg(glass.subtle_fill)
                .border_1()
                .border_color(glass.rim)
                .flex()
                .items_center()
                .gap(px(12.0))
                .child(render_loading_spinner(20.0, pal.accent, app.anim_elapsed_secs()))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(3.0))
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(pal.text_primary)
                                .child(stage_msg),
                        )
                        .children(retry_note.map(|reason| {
                            div().text_size(px(11.0)).text_color(pal.warn_amber).child(reason)
                        })),
                ),
        );

        let mut row = div().flex().items_center().justify_center().gap(px(8.0));
        if matches!(app.hub.auth, AuthPhase::SigningIn) {
            row = row.child(
                action_pill_smooth(
                    "auth_cancel",
                    "auth_cancel",
                    loc("Cancel", "Отмена"),
                    glass.subtle_fill,
                    glass.subtle_hover,
                    pal.text_primary,
                    pal.text_primary,
                    pal,
                    anim_on,
                    cx,
                )
                .h(px(38.0))
                .px(px(18.0))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.hub.cancel_signin();
                    cx.notify();
                })),
            );
        }
        if app.hub.api.has_token() {
            row = row.child(
                action_pill_smooth(
                    "auth_retry_check",
                    "auth_retry_check",
                    loc("Check again", "Проверить снова"),
                    pal.pill_active_bg,
                    lerp_rgba(pal.pill_active_bg, pal.accent, 0.25),
                    pal.pill_active_fg,
                    pal.pill_active_fg,
                    pal,
                    anim_on,
                    cx,
                )
                .h(px(38.0))
                .px(px(18.0))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.hub.retry_session_check_now();
                    cx.notify();
                })),
            );
        }
        card = card.child(row);
    } else {
        let has_auto = rc_core::auth::has_supported_login_browser();
        let has_token_input = !app.hub.token_input.trim().is_empty();
        let cta_hkey = hover_key_str("auth_primary_cta");
        let cta_ht = hover_progress(cta_hkey, 140.0, anim_on);
        let cta_bg = if pal.is_light {
            let base = rc_ui_core::theme::adaptive_tint_rgb(20, acc, 0.14, None);
            lerp_rgba(
                rgba_u8(base[0], base[1], base[2], 255),
                rgba_u8(acc[0], acc[1], acc[2], 255),
                cta_ht * 0.28,
            )
        } else {
            let base = rc_ui_core::theme::adaptive_tint_rgb(244, acc, 0.08, None);
            lerp_rgba(
                rgba_u8(base[0], base[1], base[2], 255),
                rgba_u8(255, 255, 255, 255),
                cta_ht,
            )
        };
        let cta_fg = if pal.is_light {
            rgba_u8(255, 255, 255, 255)
        } else {
            rgba_u8(14, 15, 20, 255)
        };

        // Sculptural primary CTA matching the Floating Stage Deck Play key
        card = card.child(
            div()
                .id(if has_auto { "auth_auto_browser" } else { "auth_open_default" })
                .w_full()
                .h(px(46.0))
                .rounded(px(15.0))
                .bg(cta_bg)
                .shadow(vec![gpui::BoxShadow {
                    color: rgba_u8(
                        acc[0],
                        acc[1],
                        acc[2],
                        (if pal.is_light { 38.0 } else { 44.0 } + cta_ht * 48.0) as u8,
                    )
                    .into(),
                    offset: point(px(0.0), px(6.0)),
                    blur_radius: px(20.0 + cta_ht * 8.0),
                    spread_radius: px(0.0),
                    inset: false,
                }])
                .cursor_pointer()
                .flex()
                .items_center()
                .justify_center()
                .gap(px(8.0))
                .on_hover(cx.listener(move |_, hovered: &bool, _, cx| {
                    set_hover_state(cta_hkey, *hovered);
                    cx.notify();
                }))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if has_auto {
                        this.hub.start_browser_auto_login();
                    } else {
                        this.hub.open_signin_page();
                    }
                    cx.notify();
                }))
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(cta_fg)
                        .child(loc("Sign in to SoundCloud", "Войти в SoundCloud")),
                ),
        );

        // Quick 1-click Auto-Bypass toggle directly visible on the sign-in card
        let cur_mode = app.hub.net_draft.mode;
        let bypass_on = cur_mode == NetMode::AutoAntiBlock;
        let proxy_on = cur_mode == NetMode::UpstreamProxy;
        let ab_hkey = hover_key_str("auth_quick_autobypass");
        let ab_ht = hover_progress(ab_hkey, 125.0, anim_on);
        let ab_dot = if bypass_on {
            pal.ok_green
        } else if proxy_on {
            pal.accent
        } else {
            pal.text_muted
        };
        let ab_border = if bypass_on {
            rgba_u8(52, 211, 153, if pal.is_light { 96 } else { 84 })
        } else {
            glass.rim
        };
        let ab_bg = lerp_rgba(
            if bypass_on {
                rgba_u8(16, 185, 129, if pal.is_light { 24 } else { 22 })
            } else {
                glass.subtle_fill
            },
            glass.subtle_hover,
            ab_ht * 0.65,
        );
        card = card.child(
            div()
                .id("auth_quick_autobypass")
                .w_full()
                .h(px(38.0))
                .px(px(14.0))
                .rounded(px(13.0))
                .bg(ab_bg)
                .border_1()
                .border_color(ab_border)
                .cursor_pointer()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(10.0))
                .on_hover(cx.listener(move |_, hovered: &bool, _, cx| {
                    set_hover_state(ab_hkey, *hovered);
                    cx.notify();
                }))
                .on_click(cx.listener(move |this, _, _, cx| {
                    let saved = this.hub.api.net().config();
                    let next = if this.hub.net_draft.mode == NetMode::AutoAntiBlock {
                        NetMode::Direct
                    } else {
                        NetMode::AutoAntiBlock
                    };
                    if this.hub.net_draft.set_mode(next, &saved) {
                        this.hub.apply_net_draft(
                            Some(if next == NetMode::AutoAntiBlock {
                                loc("Auto bypass enabled", "Авто обход включён")
                            } else {
                                loc("Direct connection enabled", "Прямое соединение включено")
                            }),
                            next == NetMode::AutoAntiBlock,
                        );
                    }
                    cx.notify();
                }))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(div().w(px(7.0)).h(px(7.0)).rounded_full().bg(ab_dot))
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(pal.text_primary)
                                .child(if bypass_on {
                                    loc("Auto bypass (DPI / DoH)", "Авто обход (DPI / DoH)")
                                } else if proxy_on {
                                    loc("Proxy active", "Активен прокси")
                                } else {
                                    loc("Auto bypass (for blocked ISP)", "Авто обход (если не открывается)")
                                }),
                        ),
                )
                .child(
                    div()
                        .px(px(8.0))
                        .py(px(2.0))
                        .rounded(px(999.0))
                        .bg(if bypass_on {
                            rgba_u8(16, 185, 129, if pal.is_light { 34 } else { 42 })
                        } else {
                            glass.subtle_fill
                        })
                        .text_size(px(10.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(if bypass_on {
                            pal.ok_green
                        } else if proxy_on {
                            pal.accent
                        } else {
                            pal.text_muted
                        })
                        .child(if bypass_on {
                            loc("ON", "ВКЛ")
                        } else if proxy_on {
                            loc("PROXY", "ПРОКСИ")
                        } else {
                            loc("OFF", "ВЫКЛ")
                        }),
                ),
        );

        // Error state: calm inline banner (only rendered on actual failure)
        if let AuthPhase::Required {
            error: Some(ref err),
        } = app.hub.auth
        {
            let err_bg = if pal.is_light {
                rgba_u8(225, 29, 72, 16)
            } else {
                rgba_u8(244, 63, 94, 22)
            };
            let err_border = if pal.is_light {
                rgba_u8(225, 29, 72, 54)
            } else {
                rgba_u8(244, 63, 94, 64)
            };
            let mut err_actions = div().flex().items_center().justify_between().gap(px(10.0));
            if has_auto {
                let rh = hover_key_str("auth_retry_lnk");
                let rt = hover_progress(rh, 120.0, anim_on);
                err_actions = err_actions.child(
                    div()
                        .id("auth_retry_browser")
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(lerp_rgba(pal.text_primary, pal.accent, rt))
                        .cursor_pointer()
                        .on_hover(cx.listener(move |_, hovered: &bool, _, cx| {
                            set_hover_state(rh, *hovered);
                            cx.notify();
                        }))
                        .child(loc("Try again", "Повторить вход"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.hub.start_browser_auto_login();
                            cx.notify();
                        })),
                );
            } else {
                err_actions = err_actions.child(div());
            }
            if saved_cfg.mode == NetMode::Direct {
                let bh = hover_key_str("auth_err_bypass_lnk");
                let bt = hover_progress(bh, 120.0, anim_on);
                err_actions = err_actions.child(
                    div()
                        .id("auth_err_enable_bypass")
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(lerp_rgba(pal.ok_green, pal.text_primary, bt * 0.35))
                        .cursor_pointer()
                        .on_hover(cx.listener(move |_, hovered: &bool, _, cx| {
                            set_hover_state(bh, *hovered);
                            cx.notify();
                        }))
                        .child(loc("Enable auto bypass", "Включить авто обход"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            let saved = this.hub.api.net().config();
                            if this
                                .hub
                                .net_draft
                                .set_mode(NetMode::AutoAntiBlock, &saved)
                            {
                                this.hub.apply_net_draft(
                                    Some(loc("Auto bypass enabled", "Авто обход включён")),
                                    true,
                                );
                            }
                            cx.notify();
                        })),
                );
            }
            let dh = hover_key_str("auth_diag_lnk");
            let dt = hover_progress(dh, 120.0, anim_on);
            err_actions = err_actions.child(
                div()
                    .id("auth_diag_link")
                    .text_xs()
                    .text_color(lerp_rgba(pal.text_muted, pal.text_primary, dt))
                    .cursor_pointer()
                    .on_hover(cx.listener(move |_, hovered: &bool, _, cx| {
                        set_hover_state(dh, *hovered);
                        cx.notify();
                    }))
                    .child(loc("Diagnostics", "Диагностика"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.hub.show_auth_diagnostics = true;
                        cx.notify();
                    })),
            );
            card = card.child(
                div()
                    .p(px(13.0))
                    .rounded(px(14.0))
                    .bg(err_bg)
                    .border_1()
                    .border_color(err_border)
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .child(div().text_xs().text_color(pal.err_red).child(err.clone()))
                    .child(err_actions),
            );
        }

        // Hairline divider + quiet secondary links row
        let token_panel_open = app.auth_show_token_panel || has_token_input;
        let net_hkey = hover_key_str("auth_net_lnk");
        let net_ht = hover_progress(net_hkey, 125.0, anim_on);
        let tok_hkey = hover_key_str("auth_tok_lnk");
        let tok_ht = hover_progress(tok_hkey, 125.0, anim_on);

        let mut footer = div()
            .pt(px(14.0))
            .border_t_1()
            .border_color(glass.divider)
            .flex()
            .items_center()
            .justify_center()
            .gap(px(14.0))
            .child(
                div()
                    .id("auth_toggle_net")
                    .text_xs()
                    .text_color(if app.hub.show_login_net_panel {
                        pal.text_primary
                    } else {
                        lerp_rgba(pal.text_muted, pal.text_primary, net_ht)
                    })
                    .cursor_pointer()
                    .on_hover(cx.listener(move |_, hovered: &bool, _, cx| {
                        set_hover_state(net_hkey, *hovered);
                        cx.notify();
                    }))
                    .child(loc("Network & bypass", "Сеть и обход"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.hub.show_login_net_panel = !this.hub.show_login_net_panel;
                        cx.notify();
                    })),
            )
            .child(div().w(px(1.0)).h(px(12.0)).bg(glass.divider))
            .child(
                div()
                    .id("auth_toggle_token")
                    .text_xs()
                    .text_color(if token_panel_open {
                        pal.text_primary
                    } else {
                        lerp_rgba(pal.text_muted, pal.text_primary, tok_ht)
                    })
                    .cursor_pointer()
                    .on_hover(cx.listener(move |_, hovered: &bool, _, cx| {
                        set_hover_state(tok_hkey, *hovered);
                        cx.notify();
                    }))
                    .child(loc("Sign in with token", "Вход по токену"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.auth_show_token_panel = !this.auth_show_token_panel;
                        if !this.auth_show_token_panel
                            && this.active_field == ActiveTextField::AuthToken
                        {
                            this.active_field = ActiveTextField::None;
                        }
                        cx.notify();
                    })),
            );
        if app.hub.api.has_token() {
            let sv_hkey = hover_key_str("auth_sv_lnk");
            let sv_ht = hover_progress(sv_hkey, 125.0, anim_on);
            footer = footer
                .child(div().w(px(1.0)).h(px(12.0)).bg(glass.divider))
                .child(
                    div()
                        .id("auth_retry_saved")
                        .text_xs()
                        .text_color(lerp_rgba(pal.text_muted, pal.text_primary, sv_ht))
                        .cursor_pointer()
                        .on_hover(cx.listener(move |_, hovered: &bool, _, cx| {
                            set_hover_state(sv_hkey, *hovered);
                            cx.notify();
                        }))
                        .child(loc("Saved session", "Проверить сессию"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.hub.retry_session_check_now();
                            cx.notify();
                        })),
                );
        }
        card = card.child(footer);

        // Collapsible recessed Proxy drawer
        if app.hub.show_login_net_panel {
            let mut net_box = div()
                .p(px(14.0))
                .rounded(px(16.0))
                .bg(glass.subtle_fill)
                .border_1()
                .border_color(glass.rim)
                .flex()
                .flex_col()
                .gap(px(10.0));

            let mode_cur = app.hub.net_draft.mode;
            let mut mode_row = div().flex().flex_wrap().gap(px(6.0));
            for (m, lbl) in [
                (NetMode::AutoAntiBlock, loc("Auto bypass", "Авто обход")),
                (NetMode::UpstreamProxy, loc("Proxy", "Прокси")),
                (NetMode::Direct, loc("Direct", "Прямое")),
            ] {
                let active = mode_cur == m;
                mode_row = mode_row.child(
                    action_pill_smooth(
                        ("auth_net_mode", m as usize),
                        if m == NetMode::AutoAntiBlock {
                            "auth_nm_auto"
                        } else if m == NetMode::UpstreamProxy {
                            "auth_nm_proxy"
                        } else {
                            "auth_nm_direct"
                        },
                        lbl,
                        if active { pal.pill_active_bg } else { glass.subtle_fill },
                        if active {
                            lerp_rgba(pal.pill_active_bg, pal.accent, 0.2)
                        } else {
                            glass.subtle_hover
                        },
                        if active { pal.pill_active_fg } else { pal.text_primary },
                        if active { pal.pill_active_fg } else { pal.text_primary },
                        pal,
                        anim_on,
                        cx,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let saved = this.hub.api.net().config();
                        if this.hub.net_draft.set_mode(m, &saved) {
                            this.hub.apply_net_draft(None, true);
                        }
                        cx.notify();
                    })),
                );
            }
            net_box = net_box.child(mode_row);

            if mode_cur == NetMode::AutoAntiBlock {
                let doh = app.hub.net_draft.use_doh;
                let sni = app.hub.net_draft.desync != DesyncStrategy::Disabled;
                net_box = net_box.child(
                    div()
                        .flex()
                        .gap(px(6.0))
                        .child(
                            action_pill_smooth(
                                "auth_doh_toggle",
                                "auth_doh_toggle",
                                if doh { "DoH: ON" } else { "DoH: OFF" },
                                if doh { pal.accent_soft } else { glass.subtle_fill },
                                glass.subtle_hover,
                                if doh { pal.accent } else { pal.text_secondary },
                                pal.text_primary,
                                pal,
                                anim_on,
                                cx,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.hub.net_draft.use_doh = !this.hub.net_draft.use_doh;
                                this.hub.net_draft.mark_dirty();
                                this.hub.apply_net_draft(None, true);
                                cx.notify();
                            })),
                        )
                        .child(
                            action_pill_smooth(
                                "auth_sni_toggle",
                                "auth_sni_toggle",
                                if sni { "SNI Desync: ON" } else { "SNI Desync: OFF" },
                                if sni { pal.accent_soft } else { glass.subtle_fill },
                                glass.subtle_hover,
                                if sni { pal.accent } else { pal.text_secondary },
                                pal.text_primary,
                                pal,
                                anim_on,
                                cx,
                            )
                            .on_click(cx.listener(|this, _, _, cx| {
                                let next = this.hub.net_draft.desync == DesyncStrategy::Disabled;
                                this.hub.net_draft.desync = if next {
                                    DesyncStrategy::Auto
                                } else {
                                    DesyncStrategy::Disabled
                                };
                                this.hub.net_draft.mark_dirty();
                                this.hub.apply_net_draft(None, true);
                                cx.notify();
                            })),
                        ),
                );
            }

            if matches!(mode_cur, NetMode::UpstreamProxy | NetMode::AutoAntiBlock) {
                let focused = app.active_field == ActiveTextField::ProxyUrl;
                let can_apply = app
                    .hub
                    .net_draft
                    .can_apply(&saved_cfg, app.hub.net_config_saving);
                let testing = app.hub.net_draft.probe_testing;
                net_box = net_box
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(pal.text_muted)
                            .child(if mode_cur == NetMode::AutoAntiBlock {
                                loc(
                                    "Fallback proxy (optional — auto bypass works without it)",
                                    "Резервный прокси (необязательно — авто обход работает и без него)",
                                )
                            } else {
                                loc("Proxy URL (SOCKS5 / HTTP)", "Адрес прокси (SOCKS5 / HTTP)")
                            }),
                    )
                    .child(
                        text_box_display(
                            "auth_proxy_input",
                            &app.hub.net_draft.upstream_proxy,
                            "socks5://127.0.0.1:1080",
                            focused,
                            false,
                            pal,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.active_field = ActiveTextField::ProxyUrl;
                            cx.notify();
                        })),
                    )
                    .child(
                        div()
                            .flex()
                            .gap(px(6.0))
                            .child(
                                action_pill_smooth(
                                    "auth_proxy_apply",
                                    "auth_proxy_apply",
                                    loc("Apply", "Применить"),
                                    if can_apply { pal.pill_active_bg } else { glass.subtle_fill },
                                    if can_apply {
                                        lerp_rgba(pal.pill_active_bg, pal.accent, 0.2)
                                    } else {
                                        glass.subtle_hover
                                    },
                                    if can_apply { pal.pill_active_fg } else { pal.text_secondary },
                                    if can_apply { pal.pill_active_fg } else { pal.text_primary },
                                    pal,
                                    anim_on,
                                    cx,
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.hub.apply_net_draft(
                                        Some(loc("Proxy saved", "Настройки прокси сохранены")),
                                        true,
                                    );
                                    cx.notify();
                                })),
                            )
                            .child(
                                action_pill_smooth(
                                    "auth_proxy_test",
                                    "auth_proxy_test",
                                    if testing {
                                        loc("Testing…", "Проверка…")
                                    } else {
                                        loc("Test", "Проверить")
                                    },
                                    glass.subtle_fill,
                                    glass.subtle_hover,
                                    pal.text_primary,
                                    pal.text_primary,
                                    pal,
                                    anim_on,
                                    cx,
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.hub.test_net_draft_connectivity();
                                    cx.notify();
                                })),
                            ),
                    );
            }

            if let Some(ref res) = app.hub.net_draft.probe_result {
                let (txt, col) = match res {
                    Ok(m) => (m.clone(), pal.ok_green),
                    Err(e) => (e.clone(), pal.warn_amber),
                };
                net_box = net_box.child(div().text_xs().text_color(col).child(txt));
            }
            if let Some(err) = app
                .hub
                .net_draft
                .last_validation_error
                .as_deref()
                .or(app.hub.net_config_error.as_deref())
            {
                net_box =
                    net_box.child(div().text_xs().text_color(pal.err_red).child(err.to_string()));
            }
            card = card.child(net_box);
        }

        // Collapsible recessed manual oauth_token drawer
        if token_panel_open {
            let token_focused = app.active_field == ActiveTextField::AuthToken;
            card = card.child(
                div()
                    .p(px(14.0))
                    .rounded(px(16.0))
                    .bg(glass.subtle_fill)
                    .border_1()
                    .border_color(glass.rim)
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(pal.text_muted)
                            .child(loc(
                                "DevTools (F12) → Application → Cookies → soundcloud.com → oauth_token.",
                                "DevTools (F12) → Application → Cookies → soundcloud.com → oauth_token.",
                            )),
                    )
                    .child(
                        text_box_display(
                            "auth_token_box",
                            &app.hub.token_input,
                            loc("Paste oauth_token (Ctrl+V)", "Вставь oauth_token (Ctrl+V)"),
                            token_focused,
                            true,
                            pal,
                        )
                        .h(px(36.0))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.active_field = ActiveTextField::AuthToken;
                            cx.notify();
                        })),
                    )
                    .child(
                        action_pill_smooth(
                            "auth_submit_token",
                            "auth_submit_token",
                            loc("Connect with token", "Войти по токену"),
                            if has_token_input { pal.accent } else { glass.subtle_fill },
                            if has_token_input {
                                lerp_rgba(pal.accent, pal.text_primary, 0.16)
                            } else {
                                glass.subtle_hover
                            },
                            if has_token_input { pal.accent_fg } else { pal.text_secondary },
                            if has_token_input { pal.accent_fg } else { pal.text_primary },
                            pal,
                            anim_on,
                            cx,
                        )
                        .w_full()
                        .h(px(36.0))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.hub.submit_manual_token();
                            cx.notify();
                        })),
                    ),
            );
        }
    }

    // Quiet atmospheric depth behind the centered monolith (soft ambient halo + concentric hairline ring)
    // On Windows 10 we fall back to an opaque smooth gradient to avoid laggy DWM Acrylic blur.
    let auth_bg: gpui::Background = if cfg!(target_os = "windows") && is_win11 && !pal.is_legacy {
        rgba_u8(0, 0, 0, 0).into()
    } else if pal.is_legacy {
        pal.bg.into()
    } else {
        let top = rc_ui_core::theme::adaptive_tint_rgb(
            if pal.is_light { 244 } else { 22 },
            acc,
            if pal.is_light { 0.14 } else { 0.18 },
            None,
        );
        let bot = rc_ui_core::theme::adaptive_tint_rgb(
            if pal.is_light { 230 } else { 11 },
            acc,
            0.10,
            None,
        );
        let a = if cfg!(target_os = "windows") && !is_win11 {
            255
        } else {
            (pal.bg.a * 255.0).round().clamp(0.0, 255.0) as u8
        };
        linear_gradient(
            155.0,
            linear_color_stop(rgba_u8(top[0], top[1], top[2], a), 0.0),
            linear_color_stop(rgba_u8(bot[0], bot[1], bot[2], a), 1.0),
        )
    };
    div()
        .relative()
        .size_full()
        .overflow_hidden()
        .flex()
        .items_center()
        .justify_center()
        .px(px(20.0))
        .bg(auth_bg)
        .child(
            div()
                .absolute()
                .w(px(660.0))
                .h(px(660.0))
                .rounded(px(330.0))
                .border_1()
                .border_color(rgba_u8(
                    acc[0],
                    acc[1],
                    acc[2],
                    if pal.is_light { 16 } else { 14 },
                )),
        )
        .child(
            div()
                .absolute()
                .w(px(460.0))
                .h(px(460.0))
                .rounded(px(230.0))
                .border_1()
                .border_color(rgba_u8(
                    255,
                    255,
                    255,
                    if pal.is_light { 24 } else { 12 },
                )),
        )
        .child(card)
        .into_any_element()
}
