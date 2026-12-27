use crate::fonts::{font_medium, font_regular, font_semibold};
use crate::icons::{Icon, draw_icon};
use crate::theme::c32_with_alpha;
use egui::{
    Align2, Color32, CornerRadius, CursorIcon, Frame, Margin, Pos2, Rect, Response, Sense, Stroke,
    StrokeKind, TextEdit, Ui, Vec2,
};

/// Returns dark foreground on bright backgrounds (e.g. white accent pills/switches) and white on dark backgrounds.
pub fn contrast_fg(bg: Color32) -> Color32 {
    let lum = 0.299 * bg.r() as f32 + 0.587 * bg.g() as f32 + 0.114 * bg.b() as f32;
    if lum > 165.0 && bg.a() > 140 {
        Color32::from_rgb(16, 17, 21)
    } else {
        Color32::WHITE
    }
}

/// Small subtle `?` badge that shows an explanatory tooltip when hovered.
pub fn help_badge(ui: &mut Ui, id_salt: impl std::hash::Hash, tooltip: &str) {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
    let hovered = resp.hovered();
    let p = ui.painter();
    let fill = if hovered {
        Color32::from_rgba_unmultiplied(255, 255, 255, 38)
    } else {
        Color32::from_rgba_unmultiplied(255, 255, 255, 16)
    };
    let fg = if hovered {
        Color32::WHITE
    } else {
        Color32::from_rgb(156, 160, 172)
    };
    p.circle_filled(rect.center(), 7.5, fill);
    p.circle_stroke(
        rect.center(),
        7.5,
        Stroke::new(
            1.0,
            Color32::from_rgba_unmultiplied(255, 255, 255, if hovered { 90 } else { 32 }),
        ),
    );
    p.text(
        rect.center(),
        Align2::CENTER_CENTER,
        "?",
        font_semibold(10.0),
        fg,
    );
    let _ = id_salt;
    resp.on_hover_text(tooltip);
}

/// Плавный кастомный pill-тумблер (в духе macOS / Linear) с авто-контрастом бегунка (никогда не сливается белым на белом!).
pub fn toggle_switch(
    ui: &mut Ui,
    id_salt: impl std::hash::Hash + std::fmt::Debug,
    on: &mut bool,
    accent: Color32,
) -> bool {
    let size = Vec2::new(38.0, 21.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let mut changed = false;
    if resp.clicked() {
        *on = !*on;
        changed = true;
    }
    if resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }

    let t = ui
        .ctx()
        .animate_bool_responsive(ui.make_persistent_id(id_salt), *on);
    let off_bg = Color32::from_rgba_unmultiplied(120, 125, 140, 82);
    let bg = lerp_color(off_bg, accent, t);
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(11), bg);
    p.rect_stroke(
        rect,
        CornerRadius::same(11),
        Stroke::new(
            1.0,
            Color32::from_rgba_unmultiplied(255, 255, 255, if *on { 45 } else { 22 }),
        ),
        StrokeKind::Inside,
    );
    let knob_r = 7.5;
    let kx = rect.left() + 10.5 + t * (rect.width() - 21.0);
    let knob_on_col = contrast_fg(accent);
    let knob_col = lerp_color(Color32::WHITE, knob_on_col, t);
    p.circle_filled(Pos2::new(kx, rect.center().y), knob_r, knob_col);
    changed
}

/// Строка настройки с заголовком и нашим кастомным pill-тумблером справа.
pub fn toggle_row(
    ui: &mut Ui,
    id_salt: impl std::hash::Hash + std::fmt::Debug,
    label: &str,
    on: &mut bool,
    accent: Color32,
    text_color: Color32,
) -> bool {
    ui.horizontal(|ui| {
        ui.label(
            egui::RichText::new(label)
                .font(font_regular(13.0))
                .color(text_color),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            toggle_switch(ui, id_salt, on, accent)
        })
        .inner
    })
    .inner
}

/// Строка настройки с заголовком, иконкой `?` (пояснение при наведении) и тумблером справа.
pub fn toggle_row_with_help(
    ui: &mut Ui,
    id_salt: impl std::hash::Hash + std::fmt::Debug + Copy,
    label: &str,
    help: &str,
    on: &mut bool,
    accent: Color32,
    text_color: Color32,
) -> bool {
    ui.horizontal(|ui| {
        ui.label(
            egui::RichText::new(label)
                .font(font_regular(13.0))
                .color(text_color),
        );
        help_badge(ui, (id_salt, "help"), help);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            toggle_switch(ui, id_salt, on, accent)
        })
        .inner
    })
    .inner
}

/// Тонкий высокоточный слайдер (3px дорожка + аккуратная белая точка при ховере) вместо стандартного `egui::Slider`.
pub fn sleek_slider(
    ui: &mut Ui,
    id_salt: impl std::hash::Hash + std::fmt::Debug,
    val: &mut f32,
    range: std::ops::RangeInclusive<f32>,
    width: f32,
    accent: Color32,
) -> bool {
    let (min_v, max_v) = (*range.start(), *range.end());
    let span = (max_v - min_v).max(0.0001);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width.max(22.0), 22.0), Sense::hover());
    let resp = ui.interact(rect, ui.make_persistent_id(&id_salt), Sense::click_and_drag());
    let mut changed = false;

    if (resp.clicked() || resp.dragged() || resp.drag_started())
        && rect.width() > 6.0
        && let Some(pos) = resp.interact_pointer_pos()
    {
        let norm = ((pos.x - rect.left()) / rect.width()).clamp(0.0, 1.0);
        let new_val = min_v + norm * span;
        if (new_val - *val).abs() > 0.0001 {
            *val = new_val;
            changed = true;
        }
    }
    if resp.hovered() || resp.dragged() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }

    let frac = ((*val - min_v) / span).clamp(0.0, 1.0);
    let active_t = ui.ctx().animate_bool_responsive(
        ui.make_persistent_id(id_salt),
        resp.hovered() || resp.dragged(),
    );
    let p = ui.painter();
    let cy = rect.center().y;
    let track_h = 3.0 + active_t * 1.0;

    let bg_rect = Rect::from_min_max(
        Pos2::new(rect.left(), cy - track_h * 0.5),
        Pos2::new(rect.right(), cy + track_h * 0.5),
    );
    p.rect_filled(
        bg_rect,
        CornerRadius::same(2),
        Color32::from_rgba_unmultiplied(255, 255, 255, 36),
    );

    let fill_x = rect.left() + rect.width() * frac;
    let fill_rect = Rect::from_min_max(
        Pos2::new(rect.left(), cy - track_h * 0.5),
        Pos2::new(fill_x, cy + track_h * 0.5),
    );
    p.rect_filled(fill_rect, CornerRadius::same(2), accent);

    let knob_r = 5.0 + active_t * 1.8;
    if active_t > 0.05 {
        p.circle_filled(
            Pos2::new(fill_x, cy),
            knob_r + 3.5,
            c32_with_alpha(accent, (active_t * 58.0) as u8),
        );
    }
    p.circle_filled(Pos2::new(fill_x, cy), knob_r, Color32::WHITE);
    changed
}

/// Тот самый 2px скруббер плеера с сайта `soundcloud.com` (оранжевая полоса + точка появляется при наведении!).
pub fn sc_scrubber(
    ui: &mut Ui,
    id_salt: impl std::hash::Hash + std::fmt::Debug,
    progress: f32,
    buffered: f32,
    width: f32,
    played_color: Color32,
) -> Option<f32> {
    let (rect, resp) =
        ui.allocate_exact_size(Vec2::new(width.max(60.0), 20.0), Sense::click_and_drag());
    let mut sought = None;
    let pointer_frac = resp
        .interact_pointer_pos()
        .filter(|_| rect.width() > 4.0)
        .map(|pos| ((pos.x - rect.left()) / rect.width()).clamp(0.0, 0.999));
    // Track live dragged position smoothly while dragging AND seek on click or release!
    let display_prog = if resp.dragged() {
        pointer_frac.unwrap_or(progress)
    } else {
        progress
    };
    if (resp.clicked() || resp.drag_stopped()) && let Some(f) = pointer_frac {
        sought = Some(f);
    }
    if resp.hovered() || resp.dragged() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }

    let hover_t = ui.ctx().animate_bool_responsive(
        ui.make_persistent_id(id_salt),
        resp.hovered() || resp.dragged(),
    );
    let p = ui.painter();
    let cy = rect.center().y;
    let h = 2.0 + hover_t * 1.4;

    // Дорожка фона
    p.rect_filled(
        Rect::from_min_max(
            Pos2::new(rect.left(), cy - h * 0.5),
            Pos2::new(rect.right(), cy + h * 0.5),
        ),
        CornerRadius::same(1),
        Color32::from_rgba_unmultiplied(255, 255, 255, 38),
    );
    // Буферизованный участок
    if buffered > 0.01 {
        p.rect_filled(
            Rect::from_min_max(
                Pos2::new(rect.left(), cy - h * 0.5),
                Pos2::new(
                    rect.left() + rect.width() * buffered.clamp(0.0, 1.0),
                    cy + h * 0.5,
                ),
            ),
            CornerRadius::same(1),
            Color32::from_rgba_unmultiplied(255, 255, 255, 68),
        );
    }
    // Проигранный участок с мягким свечением на кончике
    let px = rect.left() + rect.width() * display_prog.clamp(0.0, 1.0);
    let played_rect = Rect::from_min_max(
        Pos2::new(rect.left(), cy - h * 0.5),
        Pos2::new(px, cy + h * 0.5),
    );
    p.rect_filled(played_rect, CornerRadius::same(1), played_color);
    if display_prog > 0.01 || resp.dragged() {
        p.circle_filled(
            Pos2::new(px, cy),
            4.5 + hover_t * 3.0,
            c32_with_alpha(played_color, (38.0 + hover_t * 48.0) as u8),
        );
    }
    // Точка появляется плавно при ховере или перетаскивании
    if hover_t > 0.02 || resp.dragged() {
        p.circle_filled(Pos2::new(px, cy), 4.8 * hover_t.max(if resp.dragged() { 1.0 } else { 0.0 }), played_color);
    }
    sought
}

/// Чистая векторная кнопка-иконка без уродливой стандартной рамки egui, с живым hover/press-масштабом.
#[allow(clippy::too_many_arguments)]
pub fn icon_btn(
    ui: &mut Ui,
    id_salt: impl std::hash::Hash + std::fmt::Debug,
    icon: Icon,
    box_size: Vec2,
    icon_size: f32,
    bg: Color32,
    hover_bg: Color32,
    fg: Color32,
    hover_fg: Color32,
    radius: f32,
) -> Response {
    let (rect, resp) = ui.allocate_exact_size(box_size, Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    let id = ui.make_persistent_id(&id_salt);
    let ht = ui.ctx().animate_bool_responsive(id, resp.hovered());
    let pt = ui
        .ctx()
        .animate_bool_responsive(id.with("press"), resp.is_pointer_button_down_on());
    let fill = lerp_color(bg, hover_bg, ht);
    let col = lerp_color(fg, hover_fg, ht);

    let p = ui.painter();
    let scale = 1.0 + ht * 0.06 - pt * 0.11;
    let draw_rect = Rect::from_center_size(rect.center(), rect.size() * scale);
    if fill.a() > 0 {
        p.rect_filled(draw_rect, CornerRadius::same(radius as u8), fill);
    }
    let icon_rect = Rect::from_center_size(rect.center(), Vec2::splat(icon_size * scale));
    draw_icon(p, icon_rect, icon, col);
    resp
}

/// Круглая кнопка Play / Pause с живым пружинным масштабом при наведении и нажатии.
pub fn circle_play_btn(
    ui: &mut Ui,
    id_salt: impl std::hash::Hash + std::fmt::Debug,
    is_playing: bool,
    diameter: f32,
    bg: Color32,
    icon_color: Color32,
) -> Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(diameter), Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    let id = ui.make_persistent_id(&id_salt);
    let ht = ui.ctx().animate_bool_responsive(id, resp.hovered());
    let pt = ui
        .ctx()
        .animate_bool_responsive(id.with("press"), resp.is_pointer_button_down_on());
    let p = ui.painter();
    let scale = 1.0 + ht * 0.075 - pt * 0.095;
    let r = diameter * 0.5 * scale;
    if ht > 0.02 {
        p.circle_filled(
            rect.center() + Vec2::new(0.0, 2.0 + ht * 2.0),
            r + 2.0,
            Color32::from_rgba_unmultiplied(0, 0, 0, (70.0 * ht) as u8),
        );
    }
    p.circle_filled(rect.center(), r, bg);
    let ic = if is_playing { Icon::Pause } else { Icon::Play };
    let icon_sz = diameter * 0.44 * scale;
    draw_icon(
        p,
        Rect::from_center_size(rect.center(), Vec2::splat(icon_sz)),
        ic,
        icon_color,
    );
    resp
}

#[derive(Clone, Copy)]
struct SlidingPillState {
    x: f32,
    w: f32,
    vx: f32,
    vw: f32,
    hx: f32,
    hw: f32,
    h_alpha: f32,
}

/// Apple iOS 26-style Liquid Glass sliding pill bar with true underdamped spring physics,
/// subtle velocity stretch (liquid droplet widens slightly while gliding left/right!),
/// and zero layout overflow (exact mathematical slot rects, no spacing drift).
/// Returns `Some(clicked_index)`.
#[allow(clippy::too_many_arguments)]
pub fn liquid_sliding_pill_bar(
    ui: &mut Ui,
    id_salt: impl std::hash::Hash + std::fmt::Debug,
    rect: Rect,
    labels: &[&str],
    active_idx: Option<usize>,
    font_size: f32,
    active_fill: Color32,
    active_fg: Color32,
    idle_fg: Color32,
    animate: bool,
) -> (Option<usize>, bool) {
    let n = labels.len();
    if n == 0 {
        return (None, false);
    }
    let id = egui::Id::unique(("lq_slide_pill", id_salt));
    let dt = ui.input(|i| i.unstable_dt).clamp(0.001, 0.033);

    // Measure text widths to allocate natural balanced slots that ALWAYS sum exactly to rect.width().
    let mut text_ws: Vec<f32> = Vec::with_capacity(n);
    let mut sum_w = 0.0_f32;
    for &lbl in labels {
        let g = ui.painter().layout_no_wrap(lbl.to_string(), font_semibold(font_size), idle_fg);
        let tw = g.size().x + 24.0;
        text_ws.push(tw);
        sum_w += tw;
    }
    let scale_x = if sum_w > 1.0 { rect.width() / sum_w } else { 1.0 };
    let mut slots: Vec<Rect> = Vec::with_capacity(n);
    let mut cx = rect.left();
    for (i, &tw) in text_ws.iter().enumerate() {
        let sw = if i + 1 == n {
            (rect.right() - cx).max(1.0)
        } else {
            (tw * scale_x).max(1.0)
        };
        slots.push(Rect::from_min_size(Pos2::new(cx, rect.top()), Vec2::new(sw, rect.height())));
        cx += sw;
    }

    let safe_active = active_idx.map(|idx| idx.min(n - 1));
    let target = slots[safe_active.unwrap_or(0)];

    // Check pointer hover across slots FIRST so the hover droplet tracks smoothly before text paints.
    let mut hovered_slot: Option<usize> = None;
    let mut clicked: Option<usize> = None;
    let mut any_busy = false;
    for (i, &sr) in slots.iter().enumerate() {
        let resp = ui.interact(sr, id.with(("slot", i)), Sense::click());
        if resp.hovered() {
            hovered_slot = Some(i);
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        any_busy |= resp.hovered() || resp.is_pointer_button_down_on();
        if resp.clicked() {
            clicked = Some(i);
        }
    }

    let mut st = ui
        .ctx()
        .data(|d| d.get_temp::<SlidingPillState>(id))
        .unwrap_or(SlidingPillState {
            x: target.left(),
            w: target.width(),
            vx: 0.0,
            vw: 0.0,
            hx: target.left(),
            hw: target.width(),
            h_alpha: 0.0,
        });

    let mut need_repaint = false;
    if animate {
        // Critically damped buttery Apple spring (smooth crisp deceleration, ZERO jittery wobble/stretch!).
        let k = 320.0_f32;
        let damp = 35.8_f32; // ~ 2 * sqrt(320) -> true critical damping!
        let ax = (target.left() - st.x) * k - st.vx * damp;
        let aw = (target.width() - st.w) * k - st.vw * damp;
        st.vx += ax * dt;
        st.vw += aw * dt;
        st.x += st.vx * dt;
        st.w = (st.w + st.vw * dt).max(16.0);

        // Snap cleanly once settled so idle CPU stays at 0%!
        if (target.left() - st.x).abs() < 0.2
            && (target.width() - st.w).abs() < 0.2
            && st.vx.abs() < 1.5
            && st.vw.abs() < 1.5
        {
            st.x = target.left();
            st.w = target.width();
            st.vx = 0.0;
            st.vw = 0.0;
        } else {
            need_repaint = true;
        }

        // Secondary hover pill glides briskly beneath hovered non-active tab.
        let (htx, htw, hta) = if let Some(hi) = hovered_slot.filter(|&i| Some(i) != safe_active) {
            (slots[hi].left(), slots[hi].width(), 1.0)
        } else {
            (st.hx, st.hw, 0.0)
        };
        if st.h_alpha < 0.01 && hta > 0.5 {
            st.hx = htx;
            st.hw = htw;
        }
        st.hx = crate::anim::exp_smooth(st.hx, htx, 22.0, dt);
        st.hw = crate::anim::exp_smooth(st.hw, htw, 22.0, dt);
        st.h_alpha = crate::anim::exp_smooth(st.h_alpha, hta, 18.0, dt);
        if (st.h_alpha - hta).abs() > 0.01 || (st.h_alpha > 0.02 && (st.hx - htx).abs() > 0.3) {
            need_repaint = true;
        }
    } else {
        st.x = target.left();
        st.w = target.width();
        st.vx = 0.0;
        st.vw = 0.0;
        st.h_alpha = if hovered_slot.is_some_and(|i| Some(i) != safe_active) { 1.0 } else { 0.0 };
        if let Some(hi) = hovered_slot {
            st.hx = slots[hi].left();
            st.hw = slots[hi].width();
        }
    }

    // Store clamped to container width so window resize never lags behind.
    if st.x < rect.left() - 12.0 || st.x + st.w > rect.right() + 12.0 {
        st.x = target.left();
        st.w = target.width();
        st.vx = 0.0;
        st.vw = 0.0;
    }
    ui.ctx().data_mut(|d| d.insert_temp(id, st));
    if need_repaint && safe_active.is_some() {
        crate::anim::request_paced_repaint(ui.ctx());
    } else if need_repaint && st.h_alpha > 0.01 {
        crate::anim::request_paced_repaint(ui.ctx());
    }

    let p = ui.painter();
    let cr_val = (rect.height() * 0.5) as u8;

    // 1. Subtle sliding hover ghost droplet.
    if st.h_alpha > 0.02 {
        let hr = Rect::from_min_size(Pos2::new(st.hx, rect.top()), Vec2::new(st.hw, rect.height()));
        p.rect_filled(
            hr,
            CornerRadius::same(cr_val),
            Color32::from_rgba_unmultiplied(255, 255, 255, (20.0 * st.h_alpha) as u8),
        );
    }

    // 2. Active crisp gliding capsule (no unnatural stretching deformation!).
    let drop_rect = Rect::from_min_size(
        Pos2::new(st.x.clamp(rect.left(), (rect.right() - st.w).max(rect.left())), rect.top()),
        Vec2::new(st.w.min(rect.width()), rect.height()),
    );
    let drop_cr = CornerRadius::same((drop_rect.height() * 0.5) as u8);
    if safe_active.is_some() {
        p.rect_filled(drop_rect, drop_cr, active_fill);
        // Subtle 0.8px hairline rim highlight.
        p.rect_stroke(
            drop_rect,
            drop_cr,
            Stroke::new(0.8, Color32::from_rgba_unmultiplied(255, 255, 255, 36)),
            StrokeKind::Inside,
        );
    }

    // 3. Labels centered cleanly inside each exact slot rect.
    for (i, &sr) in slots.iter().enumerate() {
        let is_active = safe_active == Some(i);
        let overlap = if safe_active.is_some() {
            ((sr.right().min(drop_rect.right()) - sr.left().max(drop_rect.left())) / sr.width().max(1.0)).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let fg = lerp_color(idle_fg, active_fg, overlap.max(if is_active { 0.85 } else { 0.0 }));
        p.text(
            sr.center(),
            Align2::CENTER_CENTER,
            labels[i],
            if is_active {
                font_semibold(font_size)
            } else {
                font_medium(font_size)
            },
            fg,
        );
    }

    (clicked, any_busy)
}

/// Современная pill-кнопка (как `Create account`, `Follow`, `Continue` на soundcloud.com).
#[allow(clippy::too_many_arguments)]
pub fn pill_btn(
    ui: &mut Ui,
    id_salt: impl std::hash::Hash + std::fmt::Debug,
    label: &str,
    leading_icon: Option<Icon>,
    min_size: Vec2,
    bg: Color32,
    hover_bg: Color32,
    fg: Color32,
    border: Option<Color32>,
    radius: f32,
) -> Response {
    let effective_fg = {
        let bg_lum = 0.299 * bg.r() as f32 + 0.587 * bg.g() as f32 + 0.114 * bg.b() as f32;
        let fg_lum = 0.299 * fg.r() as f32 + 0.587 * fg.g() as f32 + 0.114 * fg.b() as f32;
        // Guard against unreadable white-on-white pills when accent is white!
        if bg.a() > 160 && (bg_lum - fg_lum).abs() < 60.0 {
            contrast_fg(bg)
        } else {
            fg
        }
    };
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_string(), font_semibold(13.0), effective_fg);
    let icon_space = if leading_icon.is_some() { 24.0 } else { 0.0 };
    let w = (galley.size().x + icon_space + 28.0).max(min_size.x);
    let h = min_size.y.max(32.0);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, h), Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    let id = ui.make_persistent_id(&id_salt);
    let ht = ui.ctx().animate_bool_responsive(id, resp.hovered());
    let pt = ui
        .ctx()
        .animate_bool_responsive(id.with("press"), resp.is_pointer_button_down_on());
    let fill = lerp_color(bg, hover_bg, ht);
    let cr = CornerRadius::same(radius.min(h * 0.5) as u8);
    let p = ui.painter();
    let draw_rect = if pt > 0.01 {
        Rect::from_center_size(rect.center(), rect.size() * (1.0 - pt * 0.038))
    } else {
        rect
    };
    p.rect_filled(draw_rect, cr, fill);
    if let Some(bc) = border {
        p.rect_stroke(draw_rect, cr, Stroke::new(1.0, bc), StrokeKind::Inside);
    }

    let content_w = galley.size().x + if leading_icon.is_some() { 22.0 } else { 0.0 };
    let mut cx = draw_rect.center().x - content_w * 0.5;
    if let Some(ic) = leading_icon {
        let ir = Rect::from_center_size(Pos2::new(cx + 8.0, draw_rect.center().y), Vec2::splat(16.0));
        draw_icon(p, ir, ic, effective_fg);
        cx += 22.0;
    }
    p.galley(
        Pos2::new(cx, draw_rect.center().y - galley.size().y * 0.5),
        galley,
        effective_fg,
    );
    resp
}

/// Сегментный переключатель (как в Apple Settings / Figma) вместо `radio_value`.
#[allow(clippy::too_many_arguments)]
pub fn segmented_bar<T: Copy + PartialEq>(
    ui: &mut Ui,
    current: &mut T,
    options: &[(T, &str)],
    bg: Color32,
    active_bg: Color32,
    fg: Color32,
    active_fg: Color32,
    radius: f32,
) -> bool {
    let mut changed = false;
    Frame::new()
        .fill(bg)
        .corner_radius(CornerRadius::same(radius as u8))
        .inner_margin(Margin::same(3))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                for &(val, label) in options {
                    let active = *current == val;
                    let galley = ui.painter().layout_no_wrap(
                        label.to_string(),
                        font_medium(12.0),
                        if active { active_fg } else { fg },
                    );
                    let w = galley.size().x + 20.0;
                    let (r, resp) = ui.allocate_exact_size(Vec2::new(w, 26.0), Sense::click());
                    if resp.hovered() {
                        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                    }
                    let seg_id = ui.scope_id().with(("seg_item", label));
                    let sel_t = ui.ctx().animate_bool_responsive(seg_id, active);
                    let hov_t = ui.ctx().animate_bool_responsive(seg_id.with("hov"), resp.hovered() && !active);
                    let cr = CornerRadius::same((radius - 2.0).max(4.0) as u8);
                    if sel_t > 0.02 {
                        ui.painter().rect_filled(
                            r,
                            cr,
                            c32_with_alpha(active_bg, (active_bg.a() as f32 * sel_t) as u8),
                        );
                    } else if hov_t > 0.02 {
                        ui.painter().rect_filled(
                            r,
                            cr,
                            Color32::from_rgba_unmultiplied(active_fg.r(), active_fg.g(), active_fg.b(), (18.0 * hov_t) as u8),
                        );
                    }
                    ui.painter().galley(
                        Pos2::new(
                            r.center().x - galley.size().x * 0.5,
                            r.center().y - galley.size().y * 0.5,
                        ),
                        galley,
                        lerp_color(fg, active_fg, sel_t),
                    );
                    if resp.clicked() && !active {
                        *current = val;
                        changed = true;
                    }
                }
            });
        });
    changed
}

pub struct SearchBoxOutcome {
    pub submitted: bool,
    pub changed: bool,
    pub focused: bool,
    pub rect: Rect,
}

/// Чистое поле поиска SoundCloud (#303030 без синей дебажной рамки + векторная лупа справа).
#[allow(clippy::too_many_arguments)]
pub fn sc_search_box(
    ui: &mut Ui,
    query: &mut String,
    placeholder: &str,
    width: f32,
    bg: Color32,
    fg: Color32,
    muted: Color32,
    radius: f32,
) -> SearchBoxOutcome {
    let mut submitted = false;
    let mut changed = false;
    let mut focused = false;
    let edit_id = ui.scope_id().with(("sc_search_input", placeholder));
    let ir = Frame::new()
        .fill(bg)
        .corner_radius(CornerRadius::same(radius as u8))
        .inner_margin(Margin::symmetric(10, 5))
        .show(ui, |ui| {
            ui.set_width((width - 20.0).max(90.0));
            ui.horizontal(|ui| {
                let edit = TextEdit::singleline(query)
                    .id(edit_id)
                    .frame(Frame::NONE)
                    .font(font_regular(13.0))
                    .text_color(fg)
                    .hint_text(
                        egui::RichText::new(placeholder)
                            .font(font_regular(13.0))
                            .color(muted),
                    )
                    .desired_width((ui.available_width() - 24.0).max(60.0));
                let resp = ui.add(edit);
                changed = resp.changed();
                focused = resp.has_focus();
                if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    submitted = true;
                }
                let (ir, iresp) = ui.allocate_exact_size(Vec2::splat(16.0), Sense::click());
                if iresp.hovered() {
                    ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                }
                draw_icon(ui.painter(), ir, Icon::Search, muted);
                if iresp.clicked() {
                    submitted = true;
                }
            });
        });
    if !focused
        && !submitted
        && ui.rect_contains_pointer(ir.response.rect)
        && ui.input(|i| i.pointer.primary_clicked())
    {
        ui.ctx().memory_mut(|m| m.request_focus(edit_id));
        focused = true;
    }
    SearchBoxOutcome {
        submitted,
        changed,
        focused,
        rect: ir.response.rect,
    }
}

/// Красивый ряд круглых свайтчей цвета + точечный пикер (для Студии 2-го режима).
pub fn color_swatch_row(
    ui: &mut Ui,
    label: &str,
    color: &mut [u8; 4],
    swatches: &[[u8; 4]],
    text_color: Color32,
) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.label(
            egui::RichText::new(label)
                .font(font_regular(12.5))
                .color(text_color),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            changed |= ui.color_edit_button_srgba_unmultiplied(color).changed();
            for &sw in swatches.iter().rev() {
                let (r, resp) = ui.allocate_exact_size(Vec2::splat(18.0), Sense::click());
                if resp.hovered() {
                    ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                }
                let c = Color32::from_rgb(sw[0], sw[1], sw[2]);
                let sel = color[0] == sw[0] && color[1] == sw[1] && color[2] == sw[2];
                ui.painter().circle_filled(r.center(), 7.0, c);
                if sel {
                    ui.painter()
                        .circle_stroke(r.center(), 8.8, Stroke::new(1.5, Color32::WHITE));
                }
                if resp.clicked() {
                    *color = sw;
                    changed = true;
                }
            }
        });
    });
    changed
}

/// Аккуратная текстовая вкладка с 2px белой полосой снизу (1-в-1 вкладки `Home / Feed / Library` на soundcloud.com).
pub fn sc_nav_tab(
    ui: &mut Ui,
    label: &str,
    active: bool,
    height: f32,
    active_col: Color32,
    inactive_col: Color32,
) -> Response {
    let galley = ui.painter().layout_no_wrap(
        label.to_string(),
        if active {
            font_semibold(13.5)
        } else {
            font_medium(13.5)
        },
        if active { active_col } else { inactive_col },
    );
    let w = galley.size().x + 22.0;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, height), Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    let col = if active || resp.hovered() {
        active_col
    } else {
        inactive_col
    };
    let p = ui.painter();
    p.text(
        rect.center(),
        Align2::CENTER_CENTER,
        label,
        if active {
            font_semibold(13.5)
        } else {
            font_medium(13.5)
        },
        col,
    );
    if active {
        p.rect_filled(
            Rect::from_min_max(
                Pos2::new(rect.left() + 6.0, rect.bottom() - 2.0),
                Pos2::new(rect.right() - 6.0, rect.bottom()),
            ),
            CornerRadius::ZERO,
            active_col,
        );
    }
    resp
}

/// Тот же `sc_nav_tab`, но без статичной полосы снизу — для скользящего анимированного индикатора.
pub fn sc_nav_tab_plain(
    ui: &mut Ui,
    label: &str,
    active: bool,
    height: f32,
    active_col: Color32,
    inactive_col: Color32,
) -> Response {
    let galley = ui.painter().layout_no_wrap(
        label.to_string(),
        if active {
            font_semibold(13.5)
        } else {
            font_medium(13.5)
        },
        if active { active_col } else { inactive_col },
    );
    let w = galley.size().x + 22.0;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, height), Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    let col = if active || resp.hovered() {
        active_col
    } else {
        inactive_col
    };
    ui.painter().text(
        rect.center(),
        Align2::CENTER_CENTER,
        label,
        if active {
            font_semibold(13.5)
        } else {
            font_medium(13.5)
        },
        col,
    );
    resp
}

#[inline]
pub fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let mix = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgba_unmultiplied(
        mix(a.r(), b.r()),
        mix(a.g(), b.g()),
        mix(a.b(), b.b()),
        mix(a.a(), b.a()),
    )
}
