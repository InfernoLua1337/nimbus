//! Cross-platform bridge for Nimbus custom GPU shader uniforms.
//!
//! On Windows this forwards directly to the vendored `gpui_renderer_d3d11` crate.
//! On Linux/other targets it provides compatible no-op state types and setters so
//! the UI compiles and runs cleanly on `gpui_renderer_wgpu` until WGPU shaders land.

#[cfg(target_os = "windows")]
pub use gpui_renderer_d3d11::{
    NimbusCoverUvState, NimbusLavaState, NimbusRecapState, NimbusShaderState,
    set_nimbus_cover_uv_state, set_nimbus_lava_state, set_nimbus_recap_state,
    set_nimbus_shader_state,
};

#[cfg(not(target_os = "windows"))]
mod fallback {
    #[derive(Clone, Copy, Debug, Default)]
    pub struct NimbusShaderState {
        pub enabled: bool,
        pub is_light: bool,
        pub time_secs: f32,
        pub backdrop_alpha: f32,
        pub accent_primary: [f32; 4],
        pub accent_secondary: [f32; 4],
        pub cover_tint: [f32; 4],
        pub cover_tint_2: [f32; 4],
        pub cover_tint_3: [f32; 4],
        pub cover_grid: [[f32; 4]; 16],
        pub wave_rect_uv: [f32; 4],
        pub mouse_uv: [f32; 2],
        pub bass_energy: f32,
        pub mid_energy: f32,
        pub like_pulse: f32,
        pub is_playing: f32,
        pub wave_intensity: f32,
        pub glass_refraction: f32,
        pub glass_dispersion: f32,
    }

    pub fn set_nimbus_shader_state(_state: NimbusShaderState) {}

    #[derive(Clone, Copy, Debug, Default)]
    pub struct NimbusLavaState {
        pub enabled: bool,
        pub is_light: bool,
        pub time_secs: f32,
        pub conv_phase: f32,
        pub play_mix: f32,
        pub liquid_top: [f32; 3],
        pub liquid_bot: [f32; 3],
        pub wax_hot: [f32; 3],
        pub wax_cool: [f32; 3],
        pub bulb_glow: [f32; 3],
        pub sub_swell: f32,
        pub kick_punch: f32,
        pub mid_warmth: f32,
        pub high_sparkle: f32,
        pub energy_rms: f32,
        pub buoyancy: f32,
        pub mid_phase: f32,
        pub high_phase: f32,
    }

    pub fn set_nimbus_lava_state(_state: NimbusLavaState) {}

    #[derive(Clone, Copy, Debug, Default)]
    pub struct NimbusRecapState {
        pub enabled: bool,
        pub bg_a: [f32; 3],
        pub bg_b: [f32; 3],
        pub slide_idx: f32,
        pub accent: [f32; 3],
        pub accent2: [f32; 3],
        pub time_secs: f32,
        pub energy: f32,
        pub slide_t: f32,
        pub param_a: f32,
        pub is_playing: f32,
        pub dir: f32,
    }

    pub fn set_nimbus_recap_state(_state: NimbusRecapState) {}

    #[derive(Clone, Copy, Debug, Default)]
    pub struct NimbusCoverUvState {
        pub enabled: bool,
        pub rect_px: [f32; 4],
        pub scale: f32,
        pub offset_uv: [f32; 2],
        pub clip_rect_px: [f32; 4],
        pub clip_radius_px: f32,
    }

    pub fn set_nimbus_cover_uv_state(_state: NimbusCoverUvState) {}
}

#[cfg(not(target_os = "windows"))]
pub use fallback::{
    NimbusCoverUvState, NimbusLavaState, NimbusRecapState, NimbusShaderState,
    set_nimbus_cover_uv_state, set_nimbus_lava_state, set_nimbus_recap_state,
    set_nimbus_shader_state,
};
