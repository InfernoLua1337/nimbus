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

fn cover_uv(uv: vec2<f32>, aspect: f32, t: f32, bass: f32) -> vec2<f32> {
    let slow_drift = vec2<f32>(sin(t * 0.08) * 0.025, cos(t * 0.06) * 0.020);
    let zoom = 0.80 - bass * 0.022;
    var base_uv = (uv - vec2<f32>(0.5, 0.5)) * zoom + vec2<f32>(0.5, 0.5) + slow_drift;
    if (aspect > 1.0) {
        base_uv.y = (base_uv.y - 0.5) / aspect + 0.5;
    } else {
        base_uv.x = (base_uv.x - 0.5) * aspect + 0.5;
    }
    return clamp(base_uv, vec2<f32>(0.01), vec2<f32>(0.99));
}

// Samples precomputed Dual Kawase mip pyramid (1-2 taps per pixel, blazing fast at 360 Hz).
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

// Smooth atmospheric studio backdrop: rich blurred artwork + delicate light ribbons
// so floating Liquid Glass panels above have real color, light & edges to refract!
@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let uv = in.uv;
    let t = u.time;
    let aspect = u.resolution.x / max(u.resolution.y, 1.0);
    let p = vec2<f32>((uv.x - 0.5) * aspect, uv.y - 0.5);

    // Base velvety deep charcoal-indigo studio canvas (NOT pitch #000000!).
    var color = mix(vec3<f32>(0.055, 0.062, 0.088), vec3<f32>(0.095, 0.105, 0.138), clamp(1.0 - uv.y * 0.9, 0.0, 1.0));

    // Soft sculpted studio light lobes so glass panels always refract visible depth.
    let q1 = vec2<f32>(-0.34 * aspect + sin(t * 0.14) * 0.18, -0.28 + cos(t * 0.11) * 0.10);
    let q2 = vec2<f32>( 0.36 * aspect + cos(t * 0.12) * 0.16,  0.18 + sin(t * 0.10) * 0.12);
    let q3 = vec2<f32>( 0.05 * aspect + sin(t * 0.09) * 0.22, -0.10 + cos(t * 0.13) * 0.14);

    let lobe1 = exp(-dot(p - q1, p - q1) * (1.35 - u.bass_energy * 0.25));
    let lobe2 = exp(-dot(p - q2, p - q2) * 1.45);
    let lobe3 = exp(-dot(p - q3, p - q3) * 1.85);

    color += vec3<f32>(0.24, 0.29, 0.42) * (lobe1 * 0.55);
    color += vec3<f32>(0.22, 0.20, 0.30) * (lobe2 * 0.48);
    color += vec3<f32>(0.32, 0.34, 0.40) * (lobe3 * 0.26 * (1.0 + u.bass_energy * 0.3));

    // Real blurred album artwork blended richly (so Liquid Glass visibly refracts the cover colors!).
    if (u.has_texture > 0.5) {
        let cuv = cover_uv(uv, aspect, t, u.bass_energy);
        let art = sample_kawase_pyramid(cuv, max(u.blur_strength, 0.72));
        let luma = dot(art, vec3<f32>(0.299, 0.587, 0.114));
        // Keep natural rich album tones while preventing harsh neon clipping.
        let refined = mix(vec3<f32>(luma), art, 0.72);
        let boosted = refined * 0.78 + vec3<f32>(0.03, 0.034, 0.048);
        color = mix(color, boosted, 0.62);
    }

    // Subtle soft diagonal silk light sheen for optical contrast beneath Liquid Glass cards.
    let diag = exp(-pow((uv.x * 0.65 + uv.y * 0.55 - 0.52 + sin(t * 0.12) * 0.08) * 3.2, 2.0));
    color += vec3<f32>(0.90, 0.93, 1.0) * (diag * 0.045);

    // Expanding radial pulse on Like.
    if (u.like_pulse > 0.001) {
        let lp = clamp(u.like_pulse, 0.0, 1.0);
        let ring_r = 0.08 + (1.0 - lp) * 1.25;
        let dist = length(p);
        let ring = exp(-pow((dist - ring_r) * 7.0, 2.0)) * lp * lp;
        color += vec3<f32>(0.95, 0.96, 1.0) * (ring * 0.32);
    }

    // Subtle vignette preserves crisp text legibility.
    let vig = clamp(1.04 - length(uv - vec2<f32>(0.5, 0.46)) * 0.38, 0.64, 1.0);
    color *= vig;

    // Fine film grain stops 8-bit gradient banding.
    let grain = (hash12(in.pos.xy + fract(t * 0.25) * 32.0) - 0.5) * 0.016;
    color = clamp(color + vec3<f32>(grain), vec3<f32>(0.0), vec3<f32>(1.0));

    return vec4<f32>(color, 1.0);
}
