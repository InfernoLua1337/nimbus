struct Uniforms {
    resolution: vec2<f32>,
    time: f32,
    blur_strength: f32,
    accent_primary: vec4<f32>,
    accent_secondary: vec4<f32>,
    bg_tint: vec4<f32>,
    frost_grain: f32,
    glow_intensity: f32,
    bass_energy: f32,
    has_texture: f32,
    like_pulse: f32,
    wave_intensity: f32,
    _pad0: vec2<f32>,
};

@group(0) @binding(0) var<uniform> u: Uniforms;
@group(0) @binding(1) var bg_sharp: texture_2d<f32>;
@group(0) @binding(2) var bg_blur_mid: texture_2d<f32>;
@group(0) @binding(3) var bg_blur_deep: texture_2d<f32>;
@group(0) @binding(4) var bg_samp: sampler;

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) idx: u32) -> VsOut {
    var positions = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -3.0),
        vec2<f32>(-1.0,  1.0),
        vec2<f32>( 3.0,  1.0),
    );
    let p = positions[idx];
    var out: VsOut;
    out.pos = vec4<f32>(p, 0.0, 1.0);
    out.uv = vec2<f32>((p.x + 1.0) * 0.5, (1.0 - p.y) * 0.5);
    return out;
}

fn hash12(p: vec2<f32>) -> f32 {
    var p3 = fract(vec3<f32>(p.xyx) * 0.1031);
    p3 += dot(p3, p3.yzx + 33.33);
    return fract((p3.x + p3.y) * p3.z);
}

// Smooth organic domain-warped aura inspired by Yandex Music "Моя волна".
fn sample_aura_field(uv: vec2<f32>, aspect: f32, t: f32, bass: f32) -> vec3<f32> {
    let p = vec2<f32>((uv.x - 0.5) * aspect, uv.y - 0.5);
    let drift = t * 0.16;
    let w1 = sin(p.x * 2.1 + drift + sin(p.y * 1.9 - drift * 0.7) * 1.15);
    let w2 = cos(p.y * 2.4 - drift * 0.8 + cos(p.x * 1.7 + drift * 0.5) * 1.1);
    let swirl = 0.5 + 0.5 * (w1 * 0.58 + w2 * 0.42);

    let orb1_c = vec2<f32>(-0.28 * aspect + sin(t * 0.19) * 0.18, -0.26 + cos(t * 0.15) * 0.09);
    let orb2_c = vec2<f32>( 0.34 * aspect + cos(t * 0.14) * 0.16,  0.22 + sin(t * 0.12) * 0.11);
    let orb1 = exp(-dot(p - orb1_c, p - orb1_c) * (1.85 - bass * 0.35));
    let orb2 = exp(-dot(p - orb2_c, p - orb2_c) * 2.25);

    let pulse = 1.0 + bass * 0.42;
    let primary = u.accent_primary.rgb * (orb1 * (0.28 + 0.18 * swirl) * pulse);
    let secondary = u.accent_secondary.rgb * (orb2 * (0.20 + 0.14 * (1.0 - swirl)));
    return primary + secondary;
}

fn cover_uv(uv: vec2<f32>, aspect: f32, t: f32, bass: f32) -> vec2<f32> {
    let slow_drift = vec2<f32>(sin(t * 0.09) * 0.014, cos(t * 0.07) * 0.012);
    let zoom = 0.86 - bass * 0.018;
    var base_uv = (uv - vec2<f32>(0.5, 0.5)) * zoom + vec2<f32>(0.5, 0.5) + slow_drift;
    if (aspect > 1.0) {
        base_uv.y = (base_uv.y - 0.5) / aspect + 0.5;
    } else {
        base_uv.x = (base_uv.x - 0.5) * aspect + 0.5;
    }
    return clamp(base_uv, vec2<f32>(0.01), vec2<f32>(0.99));
}

// Samples the precomputed Dual Kawase mip pyramid (1-2 bilinear taps instead of 24-tap loop!).
fn sample_kawase_pyramid(uv: vec2<f32>, blur_amount: f32) -> vec3<f32> {
    let b = clamp(blur_amount, 0.0, 1.0);
    if (b < 0.5) {
        let a = textureSample(bg_sharp, bg_samp, uv).rgb;
        let m = textureSample(bg_blur_mid, bg_samp, uv).rgb;
        return mix(a, m, b * 2.0);
    }
    let m = textureSample(bg_blur_mid, bg_samp, uv).rgb;
    let d = textureSample(bg_blur_deep, bg_samp, uv).rgb;
    return mix(m, d, (b - 0.5) * 2.0);
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let uv = in.uv;
    let t = u.time;
    let aspect = u.resolution.x / max(u.resolution.y, 1.0);

    var color = u.bg_tint.rgb;
    let aura_gain = u.glow_intensity * (0.85 + u.wave_intensity * 0.55);
    color += sample_aura_field(uv, aspect, t, u.bass_energy) * aura_gain;

    // Pre-blurred album artwork blended smoothly into the obsidian field.
    if (u.has_texture > 0.5) {
        let cuv = cover_uv(uv, aspect, t, u.bass_energy);
        let art = sample_kawase_pyramid(cuv, u.blur_strength);
        let luma = dot(art, vec3<f32>(0.299, 0.587, 0.114));
        let refined_art = mix(vec3<f32>(luma), art, 0.88) * 0.56;
        let mix_factor = clamp(0.40 * (0.35 + u.glow_intensity * 0.65), 0.10, 0.50);
        color = mix(color, refined_art + u.bg_tint.rgb * 0.36, mix_factor);
    }

    // Radial "Like" ripple pulse inspired by Yandex Music "Моя волна".
    if (u.like_pulse > 0.001) {
        let lp = clamp(u.like_pulse, 0.0, 1.0);
        let progress = 1.0 - lp;
        let center = vec2<f32>(0.5, 0.52);
        let dist = length((uv - center) * vec2<f32>(aspect, 1.0));
        let ring_r = 0.06 + progress * 1.15;
        let ring = exp(-pow((dist - ring_r) * 7.5, 2.0)) * lp * lp;
        color += u.accent_primary.rgb * (ring * 0.72);
    }

    // Subtle edge vignette keeps text contrast crisp on wide displays.
    let vig = clamp(1.07 - length(uv - vec2<f32>(0.5, 0.48)) * 0.44, 0.66, 1.0);
    color *= vig;

    // Fine anti-banding film grain.
    let grain = (hash12(in.pos.xy + fract(t * 0.35) * 32.0) - 0.5) * (0.016 * u.frost_grain);
    color = clamp(color + vec3<f32>(grain), vec3<f32>(0.0), vec3<f32>(1.0));

    return vec4<f32>(color, u.bg_tint.a);
}
