use crate::fonts::{txt_bold, txt_med, txt_reg, txt_semi};
use crate::i18n::loc;
use crate::icons::{Icon, draw_brand_logo, draw_icon};
use crate::kit::{contrast_fg, icon_btn};
use egui::{
    Align, Align2, Area, Color32, Context, CornerRadius, CursorIcon, Frame, Id, Key, Layout,
    Margin, Order, ScrollArea, Sense, Vec2,
};

pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

pub const WHATS_NEW_ITEMS: &[(Icon, &str, &str)] = &[
    (
        Icon::Flame,
        "Nimbus 1.2.1 · Рилсы",
        "Листай колёсиком или стрелками. Новые рекомендации подгружаются заранее. Обновление сохраняет список недавних треков, чтобы они не вернулись в следующую подборку.",
    ),
    (
        Icon::Sparkles,
        "Эквалайзер и оформление",
        "Выбирай 10, 15 или 31 полосу, вставляй фильтры PK из Equalizer APO и сохраняй раскладки в студии. Громкость теперь применяется до лимитера.",
    ),
    (
        Icon::Shield,
        "Nimbus 1.2.0 — автоподхват аккаунта и экран входа SoundCloud",
        "Автоматический подхват аккаунта SoundCloud из установленных браузеров, экран входа 1-в-1 с сайтом SoundCloud, быстрый вход по cookie и настройка обхода/прокси прямо на экране входа.",
    ),
    (
        Icon::Sparkles,
        "Живой фон: GIF и зацикленные видео",
        "На фон Glass Studio теперь можно ставить не только картинки, но и анимированные GIF, WebP и зацикленные видео (MP4, WebM, MOV, WMV, AVI, MKV) с автоматической паузой при сворачивании.",
    ),
    (
        Icon::Shield,
        "Nimbus 1.1.1 — вход через SoundCloud",
        "Официальная страница входа открывается во временном изолированном профиле браузера; после входа сессия подключается автоматически. Настройки обхода и прокси также применяются к этому окну.",
    ),
    (
        Icon::Sparkles,
        "Свои настройки звука",
        "Сохраняй эквалайзер, скорость и эффекты одним пресетом. Чтобы смягчить перегруз на басах, включи автоматический запас громкости.",
    ),
    (
        Icon::HeartFilled,
        "Лайки и очередь",
        "Кнопка «Слушать всё» загружает оставшиеся страницы и учитывает фильтр и сортировку. В ленте можно оставить только репосты.",
    ),
    (
        Icon::Sparkles,
        "Nimbus 1.1.0 — визуальный апгрейд и стабильность",
        "Стартовое сплеш-окно по центру с плавным раскрытием, сглаженное меню трея со шрифтом Onest, скользящая анимация плашки сайдбара и обновлённый нижний плеер без обрезки тултипов.",
    ),
    (
        Icon::Lyrics,
        "Караоке Apple Music Sing и быстрый Whisper",
        "Плавная 60 FPS волна по словам, стильные бейджи секций (Интро / Куплет / Припев / Бридж / Аутро), живой прогресс скачивания и отмены Whisper, кэш движка и выбор модели Base / Small.",
    ),
    (
        Icon::HeartFilled,
        "Discord Rich Presence с обложкой трека",
        "Обложка текущего трека 500×500, прогресс-бар прослушивания, кнопка перехода на SoundCloud и корректное обновление статуса при паузе и завершении.",
    ),
    (
        Icon::Shield,
        "Браузер по умолчанию, CAPTCHA и сетевые настройки",
        "Ссылки и вход открываются вкладкой в реальном браузере по умолчанию (с запасным режимом обхода без VPN), защита от дублей плейлистов, ускоренный старт потоков и исправленные миксы.",
    ),
    (
        Icon::Sliders,
        "Производительность и исправления",
        "Снижена нагрузка в простое на Главной и экране входа, исправлены лимиты памяти Ultra-Lite, добавлены недостающие переводы Zen-режима и текста.",
    ),
];

pub fn render_whats_new_modal(ctx: &Context, open: &mut bool) -> bool {
    let anim_t = ctx.animate_bool_with_time(Id::unique("whats_new_anim"), *open, 0.18);
    if !*open && anim_t <= 0.01 {
        return false;
    }
    let ease = 1.0 - (1.0 - anim_t).powi(3);
    let alpha = ease.clamp(0.0, 1.0);
    let slide_y = (1.0 - ease) * 14.0;

    if *open && ctx.input(|i| i.key_pressed(Key::Escape)) {
        *open = false;
        return true;
    }

    let mut closed = false;
    let screen = ctx.content_rect();

    Area::new(Id::unique("whats_new_bg"))
        .order(Order::Foreground)
        .fixed_pos(screen.min)
        .show(ctx, |ui| {
            let r = ui.allocate_rect(screen, if *open { Sense::click() } else { Sense::hover() });
            ui.painter()
                .rect_filled(screen, 0.0, Color32::from_rgba_unmultiplied(6, 7, 10, (155.0 * alpha) as u8));
            if *open && r.clicked() {
                *open = false;
                closed = true;
            }
        });

    Area::new(Id::unique("whats_new_modal"))
        .order(Order::Foreground)
        .anchor(Align2::CENTER_CENTER, Vec2::new(0.0, slide_y))
        .show(ctx, |ui| {
            ui.multiply_opacity(alpha);
            let card_w = 456.0_f32.min(screen.width() - 48.0);
            let max_list_h = (screen.height() - 220.0).clamp(180.0, 340.0);
            let sz_id = Id::unique("rc_whats_new_h");
            let prev_h = ctx.data(|d| d.get_temp::<f32>(sz_id)).unwrap_or(440.0).clamp(180.0, screen.height() - 60.0);
            let mr = egui::Rect::from_min_size(ui.cursor().min, Vec2::new(card_w + 44.0, prev_h));
            ui.painter().add(egui::epaint::Shadow {
                offset: [0, 14],
                blur: 36,
                spread: 0,
                color: Color32::from_rgba_unmultiplied(0, 0, 0, (140.0 * alpha) as u8),
            }.as_shape(mr, CornerRadius::same(20)));
            let lp = crate::gpu_glass::LiquidGlassParams::obsidian_panel(
                0x00A1_7A0E_0089,
                20.0,
                Color32::from_rgb(245, 246, 250),
                0.76 * alpha,
            );
            crate::gpu_glass::paint_liquid_glass_rect(ctx, ui.painter(), mr, lp);

            let fr = Frame::new()
                .fill(Color32::TRANSPARENT)
                .corner_radius(CornerRadius::same(20))
                .inner_margin(Margin::symmetric(22, 18))
                .show(ui, |ui| {
                    ui.set_width(card_w);

                    // Clean header: logo + title + subtle version pill + close X
                    ui.horizontal(|ui| {
                        let (lr, _) = ui.allocate_exact_size(Vec2::new(26.0, 18.0), Sense::hover());
                        draw_brand_logo(ctx, ui.painter(), lr, Color32::WHITE);
                        ui.add_space(4.0);
                        ui.label(txt_bold(
                            loc("What's New", "Что нового"),
                            17.5,
                            Color32::WHITE,
                        ));
                        ui.add_space(4.0);
                        Frame::new()
                            .fill(Color32::from_rgba_unmultiplied(255, 255, 255, 14))
                            .corner_radius(CornerRadius::same(6))
                            .inner_margin(Margin::symmetric(7, 2))
                            .show(ui, |ui| {
                                ui.label(txt_med(
                                    format!("v{APP_VERSION}"),
                                    11.0,
                                    Color32::from_rgb(176, 182, 196),
                                ));
                            });
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if icon_btn(
                                ui,
                                "wn_close_x",
                                Icon::Close,
                                Vec2::splat(26.0),
                                12.0,
                                Color32::TRANSPARENT,
                                Color32::from_rgba_unmultiplied(255, 255, 255, 20),
                                Color32::from_rgb(156, 162, 176),
                                Color32::WHITE,
                                8.0,
                            )
                            .clicked()
                            {
                                *open = false;
                                closed = true;
                            }
                        });
                    });

                    ui.add_space(12.0);
                    let div_col = Color32::from_rgba_unmultiplied(255, 255, 255, 14);
                    let (div_r, _) = ui.allocate_exact_size(Vec2::new(card_w, 1.0), Sense::hover());
                    ui.painter().rect_filled(div_r, 0.0, div_col);
                    ui.add_space(8.0);

                    ScrollArea::vertical()
                        .max_height(max_list_h)
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            for (i, (ic, title, desc)) in WHATS_NEW_ITEMS.iter().enumerate() {
                                ui.horizontal_top(|ui| {
                                    let (box_r, _) =
                                        ui.allocate_exact_size(Vec2::splat(30.0), Sense::hover());
                                    ui.painter().rect_filled(
                                        box_r,
                                        CornerRadius::same(9),
                                        Color32::from_rgba_unmultiplied(255, 255, 255, 12),
                                    );
                                    draw_icon(
                                        ui.painter(),
                                        box_r.shrink(7.0),
                                        *ic,
                                        Color32::from_rgb(232, 236, 244),
                                    );
                                    ui.add_space(8.0);
                                    ui.vertical(|ui| {
                                        ui.label(txt_semi(*title, 13.0, Color32::WHITE));
                                        ui.add_space(1.0);
                                        ui.label(txt_reg(
                                            *desc,
                                            11.5,
                                            Color32::from_rgb(152, 158, 174),
                                        ));
                                    });
                                });
                                if i + 1 < WHATS_NEW_ITEMS.len() {
                                    ui.add_space(8.0);
                                    let (sr, _) = ui.allocate_exact_size(
                                        Vec2::new(card_w - 8.0, 1.0),
                                        Sense::hover(),
                                    );
                                    ui.painter().rect_filled(
                                        sr,
                                        0.0,
                                        Color32::from_rgba_unmultiplied(255, 255, 255, 9),
                                    );
                                    ui.add_space(8.0);
                                }
                            }
                        });

                    ui.add_space(14.0);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let btn_bg = Color32::WHITE;
                        if ui
                            .add(
                                egui::Button::new(txt_semi(
                                    loc("Continue", "Продолжить"),
                                    13.0,
                                    contrast_fg(btn_bg),
                                ))
                                .fill(btn_bg)
                                .corner_radius(CornerRadius::same(10))
                                .min_size(Vec2::new(124.0, 34.0)),
                            )
                            .on_hover_cursor(CursorIcon::PointingHand)
                            .clicked()
                        {
                            *open = false;
                            closed = true;
                        }
                    });
                });
            ctx.data_mut(|d| d.insert_temp(sz_id, fr.response.rect.height()));
        });

    closed
}
