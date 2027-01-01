#![cfg(target_os = "windows")]

mod directx_atlas;
mod directx_devices;
mod directx_renderer;

use parking_lot::Mutex;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::Duration;

use anyhow::{Context, Result};
use windows::Win32::Foundation::HWND;

use directx_devices::{DirectXDevices, try_to_recover_from_device_lost};
pub use directx_renderer::D3D11Renderer;

/// Live shader parameters pushed every frame by Nimbus (`rc-gpui`) to the D3D11 renderer.
#[derive(Clone, Copy, Debug)]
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
    /// 4x4 row-major cover RGB grid (`w` on `[0]` = blend weight 0..1) for true-to-artwork ambient gradients.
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

impl Default for NimbusShaderState {
    fn default() -> Self {
        Self {
            enabled: false,
            is_light: false,
            time_secs: 0.0,
            backdrop_alpha: 1.0,
            accent_primary: [0.55, 0.66, 0.94, 0.0],
            accent_secondary: [0.0, 0.0, 0.0, 0.0],
            cover_tint: [0.55, 0.66, 0.94, 0.0],
            cover_tint_2: [0.55, 0.66, 0.94, 0.0],
            cover_tint_3: [0.55, 0.66, 0.94, 0.0],
            cover_grid: [[0.0; 4]; 16],
            wave_rect_uv: [0.0, 0.0, 0.0, 0.0],
            mouse_uv: [-1.0, -1.0],
            bass_energy: 0.0,
            mid_energy: 0.0,
            like_pulse: 0.0,
            is_playing: 0.0,
            wave_intensity: 1.0,
            glass_refraction: 1.0,
            glass_dispersion: 0.35,
        }
    }
}

static NIMBUS_SHADER_STATE: Mutex<NimbusShaderState> = Mutex::new(NimbusShaderState {
    enabled: false,
    is_light: false,
    time_secs: 0.0,
    backdrop_alpha: 1.0,
    accent_primary: [0.55, 0.66, 0.94, 0.0],
    accent_secondary: [0.0, 0.0, 0.0, 0.0],
    cover_tint: [0.55, 0.66, 0.94, 0.0],
    cover_tint_2: [0.55, 0.66, 0.94, 0.0],
    cover_tint_3: [0.55, 0.66, 0.94, 0.0],
    cover_grid: [[0.0; 4]; 16],
    wave_rect_uv: [0.0, 0.0, 0.0, 0.0],
    mouse_uv: [-1.0, -1.0],
    bass_energy: 0.0,
    mid_energy: 0.0,
    like_pulse: 0.0,
    is_playing: 0.0,
    wave_intensity: 1.0,
    glass_refraction: 1.0,
    glass_dispersion: 0.35,
});

/// Updates the shared D3D11 Nimbus aurora + Liquid Glass shader uniforms for the next render pass.
pub fn set_nimbus_shader_state(state: NimbusShaderState) {
    *NIMBUS_SHADER_STATE.lock() = state;
}

/// Reads the current Nimbus shader uniforms.
pub fn nimbus_shader_state() -> NimbusShaderState {
    *NIMBUS_SHADER_STATE.lock()
}

/// Live uniform state for the volumetric HLSL metaball lava-lamp shader inside the "My Wave" card.
#[derive(Clone, Copy, Debug)]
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
    /// Independent auto-gained sub-bass (25–72 Hz) energy in `0.0..=1.0`.
    pub sub_swell: f32,
    /// Independent auto-gained kick/punch (72–185 Hz) energy in `0.0..=1.0`.
    pub kick_punch: f32,
    /// Independent auto-gained mid/vocal (250–2000 Hz) energy in `0.0..=1.0`.
    pub mid_warmth: f32,
    /// Independent auto-gained high/hat (2500–9000 Hz) energy in `0.0..=1.0`.
    pub high_sparkle: f32,
    pub energy_rms: f32,
    pub buoyancy: f32,
    pub mid_phase: f32,
    pub high_phase: f32,
}

impl Default for NimbusLavaState {
    fn default() -> Self {
        Self {
            enabled: false,
            is_light: false,
            time_secs: 0.0,
            conv_phase: 0.0,
            play_mix: 0.0,
            liquid_top: [0.08, 0.04, 0.16],
            liquid_bot: [0.26, 0.09, 0.22],
            wax_hot: [0.98, 0.42, 0.14],
            wax_cool: [0.76, 0.14, 0.24],
            bulb_glow: [1.0, 0.78, 0.26],
            sub_swell: 0.0,
            kick_punch: 0.0,
            mid_warmth: 0.0,
            high_sparkle: 0.0,
            energy_rms: 0.0,
            buoyancy: 0.0,
            mid_phase: 0.0,
            high_phase: 0.0,
        }
    }
}

static NIMBUS_LAVA_STATE: Mutex<NimbusLavaState> = Mutex::new(NimbusLavaState {
    enabled: false,
    is_light: false,
    time_secs: 0.0,
    conv_phase: 0.0,
    play_mix: 0.0,
    liquid_top: [0.08, 0.04, 0.16],
    liquid_bot: [0.26, 0.09, 0.22],
    wax_hot: [0.98, 0.42, 0.14],
    wax_cool: [0.76, 0.14, 0.24],
    bulb_glow: [1.0, 0.78, 0.26],
    sub_swell: 0.0,
    kick_punch: 0.0,
    mid_warmth: 0.0,
    high_sparkle: 0.0,
    energy_rms: 0.0,
    buoyancy: 0.0,
    mid_phase: 0.0,
    high_phase: 0.0,
});

/// Updates the D3D11 HLSL lava-lamp uniforms for the next render pass.
pub fn set_nimbus_lava_state(state: NimbusLavaState) {
    *NIMBUS_LAVA_STATE.lock() = state;
}

/// Reads the current HLSL lava-lamp shader uniforms.
pub fn nimbus_lava_state() -> NimbusLavaState {
    *NIMBUS_LAVA_STATE.lock()
}

/// Live uniform state for the editorial Year in Review ("Итоги года") HLSL shader.
#[derive(Clone, Copy, Debug)]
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
    pub param_a: f32, // per-slide shader parameter (e.g. split ratio 0..1 on slide 8, rewind frac on slide 1)
    pub is_playing: f32,
    pub dir: f32,     // transition direction (+1.0 forward, -1.0 backward)
}

impl Default for NimbusRecapState {
    fn default() -> Self {
        Self {
            enabled: false,
            bg_a: [0.16, 0.06, 0.34],
            bg_b: [0.05, 0.04, 0.14],
            slide_idx: 0.0,
            accent: [1.0, 0.45, 0.25],
            accent2: [0.28, 0.88, 0.84],
            time_secs: 0.0,
            energy: 0.16,
            slide_t: 0.0,
            param_a: 0.5,
            is_playing: 0.0,
            dir: 1.0,
        }
    }
}

static NIMBUS_RECAP_STATE: Mutex<NimbusRecapState> = Mutex::new(NimbusRecapState {
    enabled: false,
    bg_a: [0.16, 0.06, 0.34],
    bg_b: [0.05, 0.04, 0.14],
    slide_idx: 0.0,
    accent: [1.0, 0.45, 0.25],
    accent2: [0.28, 0.88, 0.84],
    time_secs: 0.0,
    energy: 0.16,
    slide_t: 0.0,
    param_a: 0.5,
    is_playing: 0.0,
    dir: 1.0,
});

/// Updates the D3D11 HLSL Year in Review shader uniforms for the next render pass.
pub fn set_nimbus_recap_state(state: NimbusRecapState) {
    *NIMBUS_RECAP_STATE.lock() = state;
}

/// Reads the current Year in Review HLSL shader uniforms.
pub fn nimbus_recap_state() -> NimbusRecapState {
    *NIMBUS_RECAP_STATE.lock()
}

/// Subpixel GPU UV transform for the Now Playing ambient album cover (`PolychromeSprite`).
/// Bypasses GPUI's integer sub-tile UV rounding when `image_bounds == bounds`, and optionally
/// SDF-clips the cover against the enclosing rounded glass panel so corners never poke out on scroll.
#[derive(Clone, Copy, Debug)]
pub struct NimbusCoverUvState {
    pub enabled: bool,
    /// Target sprite bounds in scaled device pixels: `[origin_x, origin_y, width, height]`.
    pub rect_px: [f32; 4],
    /// Zoom factor (`>= 1.0`, typically `1.06..1.125`).
    pub scale: f32,
    /// Fractional UV offset `[u, v]` clamped inside the zoom margin so edges never expose.
    pub offset_uv: [f32; 2],
    /// Optional enclosing rounded panel bounds in scaled device pixels: `[origin_x, origin_y, width, height]`.
    pub clip_rect_px: [f32; 4],
    /// Corner radius in scaled device pixels for `clip_rect_px` (`<= 0.0` disables SDF panel clipping).
    pub clip_radius_px: f32,
}

impl Default for NimbusCoverUvState {
    fn default() -> Self {
        Self {
            enabled: false,
            rect_px: [0.0; 4],
            scale: 1.0,
            offset_uv: [0.0, 0.0],
            clip_rect_px: [0.0; 4],
            clip_radius_px: 0.0,
        }
    }
}

static NIMBUS_COVER_UV_STATE: Mutex<NimbusCoverUvState> = Mutex::new(NimbusCoverUvState {
    enabled: false,
    rect_px: [0.0; 4],
    scale: 1.0,
    offset_uv: [0.0, 0.0],
    clip_rect_px: [0.0; 4],
    clip_radius_px: 0.0,
});

/// Updates the GPU subpixel UV transform for the ambient cover sprite on the next render pass.
pub fn set_nimbus_cover_uv_state(state: NimbusCoverUvState) {
    *NIMBUS_COVER_UV_STATE.lock() = state;
}

/// Reads the current GPU subpixel UV transform for the ambient cover sprite.
pub fn nimbus_cover_uv_state() -> NimbusCoverUvState {
    *NIMBUS_COVER_UV_STATE.lock()
}

/// Text rendering preferences used by the D3D11 glyph shaders.
#[derive(Clone, Copy)]
pub struct FontRenderingParams {
    pub gamma_ratios: [f32; 4],
    pub grayscale_enhanced_contrast: f32,
    pub subpixel_enhanced_contrast: f32,
    pub is_bgr: bool,
}

/// Shared D3D11 devices for windows in one graphics session.
#[derive(Clone)]
pub struct D3D11Session {
    devices: DirectXDevices,
    disable_direct_composition: bool,
    invalidate_devices: Arc<AtomicBool>,
}

impl D3D11Session {
    /// Creates the device set shared by the windows of a platform instance.
    pub fn new(disable_direct_composition: bool) -> Result<Self> {
        Ok(Self {
            devices: DirectXDevices::new().context("Creating DirectX devices")?,
            disable_direct_composition,
            invalidate_devices: Arc::new(AtomicBool::new(false)),
        })
    }

    /// Whether windows need a DirectComposition presentation target.
    pub fn uses_direct_composition(&self) -> bool {
        !self.disable_direct_composition
    }

    /// Creates the renderer for a window with the platform's font preferences.
    pub fn create_renderer(
        &self,
        hwnd: HWND,
        font_params: FontRenderingParams,
    ) -> Result<D3D11Renderer> {
        D3D11Renderer::new(
            hwnd,
            &self.devices,
            self.disable_direct_composition,
            font_params,
            self.invalidate_devices.clone(),
        )
        .context("Creating DirectX renderer")
    }

    /// Rebuilds one window's resources using the recovered session's devices.
    pub fn recover_renderer(&self, renderer: &mut D3D11Renderer) -> Result<()> {
        renderer.handle_device_lost(&self.devices)
    }

    /// True for snapshots of the same session, including after device replacement.
    pub fn same_session(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.invalidate_devices, &other.invalidate_devices)
    }

    /// Returns a check for the frame thread. On device loss the callback receives
    /// the replacement session snapshot to install before drawing again.
    pub fn device_monitor(
        &self,
        on_recovered: impl Fn(&D3D11Session) + Send + 'static,
    ) -> impl FnMut() -> Result<()> + Send + 'static {
        let mut graphics = self.clone();
        move || {
            let device_lost = unsafe { graphics.devices.device.GetDeviceRemovedReason() };
            if let Err(error) = device_lost {
                log::error!("DirectX device lost detected: {error:?}");
            } else if !graphics.invalidate_devices.swap(false, Ordering::Acquire) {
                return Ok(());
            }

            // Recreating the device too soon after loss can leave windows blank.
            std::thread::sleep(Duration::from_millis(350));
            graphics.devices = try_to_recover_from_device_lost(|| {
                DirectXDevices::new()
                    .context("Failed to recreate new DirectX devices after device lost")
            })?;
            log::info!("DirectX devices successfully recreated.");

            on_recovered(&graphics);
            Ok(())
        }
    }
}
