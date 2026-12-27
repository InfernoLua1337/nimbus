use egui::{Color32, Context, Id};

pub use rc_ui_core::anim::{
    AnimKind, AnimSlot, EasingCurve, FramePacing, FrameScheduleInput, Transition,
    TransitionManager, compute_frame_pacing, exp_smooth, smooth_color,
};

const ANIM_DELAY_KEY: &str = "rc_anim_frame_delay_ms";

/// Stores the active frame pacing interval (0 = Immediate / monitor Hz or unlimited) for widgets.
pub fn set_anim_frame_delay_ms(ctx: &Context, delay_ms: u64) {
    ctx.data_mut(|d| d.insert_temp(Id::unique(ANIM_DELAY_KEY), delay_ms));
}

/// Schedules the next animation frame respecting monitor refresh rate (up to 360 Hz),
/// user FPS limit, and Lite/UltraLite/Battery profiles instead of hardcoding 16ms/33ms.
pub fn request_paced_repaint(ctx: &Context) {
    let delay_ms = ctx
        .data(|d| d.get_temp::<u64>(Id::unique(ANIM_DELAY_KEY)))
        .unwrap_or(0);
    if delay_ms == 0 {
        ctx.request_repaint();
    } else {
        ctx.request_repaint_after(std::time::Duration::from_millis(delay_ms));
    }
}

pub fn float_rgb_to_c32(c: [f32; 4]) -> Color32 {
    Color32::from_rgba_unmultiplied(
        (c[0].clamp(0.0, 1.0) * 255.0) as u8,
        (c[1].clamp(0.0, 1.0) * 255.0) as u8,
        (c[2].clamp(0.0, 1.0) * 255.0) as u8,
        (c[3].clamp(0.0, 1.0) * 255.0) as u8,
    )
}
