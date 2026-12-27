// Living sculpted aurora/silk backdrop shader for BOTH New Dark and New Light modes!
// Uses u._pad0.x >= 0.5 as `is_light` flag. Never looks like a flat solid fill!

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
    _pad0: vec2<f32>, // _pad0.x = is_light (0.0 dark / 1.0 light)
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

fn cover_uv(uv: vec2<f32>, aspect: f32, t: f32) -> vec2<f32> {
    let slow_drift = vec2<f32>(sin(t * 0.06) * 0.025, cos(t * 0.05) * 0.020);
    let zoom = 0.78;
    var base_uv = (uv - vec2<f32>(0.5, 0.5)) * zoom + vec2<f32>(0.5, 0.5) + slow_drift;
    if (aspect > 1.0) {
        base_uv.y = (base_uv.y - 0.5) / aspect + 0.5;
    } else {
        base_uv.x = (base_uv.x - 0.5) * aspect + 0.5;
    }
    return clamp(base_uv, vec2<f32>(0.02), vec2<f32>(0.98));
}

fn sample_kawase(uv: vec2<f32>) -> vec3<f32> {
    let m = textureSample(bg_blur_mid, bg_samp, uv).rgb;
    let d = textureSample(bg_blur_deep, bg_samp, uv).rgb;
    return mix(m, d, 0.80);
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let uv = in.uv;
    let t = u.time;
    let is_light = u._pad0.x >= 0.5;
    let aspect = u.resolution.x / max(u.resolution.y, 1.0);
    let p = vec2<f32>((uv.x - 0.5) * aspect, uv.y - 0.5);
    let bass = clamp(u.bass_energy, 0.0, 1.0);

    // Domain-warped flowing silk coordinates (slow, hypnotic, museum-grade motion).
    let w = vec2<f32>(
        sin(p.y * 2.1 + t * 0.14) * 0.24 + cos(p.x * 1.4 - t * 0.11) * 0.18,
        cos(p.x * 1.8 - t * 0.12) * 0.20 + sin(p.y * 1.5 + t * 0.10) * 0.14
    );
    let wp = p + w * (0.85 + bass * 0.25);

    // Sculpted layered aurora ribbons that give floating Liquid Glass REAL light & depth to bend!
    let c1 = vec2<f32>(-0.46 * aspect + sin(t * 0.09) * 0.18, -0.32 + cos(t * 0.07) * 0.12);
    let c2 = vec2<f32>( 0.48 * aspect + cos(t * 0.08) * 0.20, -0.18 + sin(t * 0.09) * 0.14);
    let c3 = vec2<f32>( 0.02 * aspect + sin(t * 0.07) * 0.28,  0.34 + cos(t * 0.06) * 0.10);

    let lobe1 = exp(-dot(wp - c1, wp - c1) * 1.15);
    let lobe2 = exp(-dot(wp - c2, wp - c2) * 1.25);
    let lobe3 = exp(-dot(wp - c3, wp - c3) * 1.30);

    // Delicate diagonal flowing silk caustic crest.
    let ribbon_d = abs(wp.y + sin(wp.x * 1.9 + t * 0.16) * 0.22 + 0.08);
    let silk = exp(-ribbon_d * ribbon_d * 10.0) * (0.55 + 0.45 * cos(wp.x * 1.2 - t * 0.12));

    // Tighter, subtle cursor-tracking ambient aura (never oversized!)
    let mx = clamp(u.frost_grain, -0.5, 1.5);
    let my = clamp(u.glow_intensity, -0.5, 1.5);
    let has_ptr = mx >= 0.0 && my >= 0.0;
    let m_pt = vec2<f32>((mx - 0.5) * aspect, my - 0.5);
    let ptr_glow = select(0.0, exp(-dot(p - m_pt, p - m_pt) * 11.5), has_ptr);
    let music_pulse = clamp(u.bass_energy, 0.0, 1.0) * u.wave_intensity;

    var color: vec3<f32>;
    if (is_light) {
        color = mix(vec3<f32>(0.905, 0.920, 0.952), vec3<f32>(0.968, 0.974, 0.988), clamp(1.0 - uv.y * 0.8, 0.0, 1.0));
        color = mix(color, vec3<f32>(0.76, 0.81, 0.92), lobe1 * (0.44 + music_pulse * 0.16));
        color = mix(color, vec3<f32>(0.84, 0.80, 0.92), lobe2 * 0.38);
        color = mix(color, vec3<f32>(0.78, 0.87, 0.92), lobe3 * 0.32);
        color += vec3<f32>(1.0) * (silk * (0.14 + music_pulse * 0.10));
        // Unmistakable soft slate-blue halo around cursor on Light theme
        color = mix(color, vec3<f32>(0.54, 0.64, 0.86), ptr_glow * 0.38);
    } else {
        // Sleek deep charcoal-graphite obsidian palette (Apple Music Dark / Linear feel)
        color = mix(vec3<f32>(0.032, 0.034, 0.044), vec3<f32>(0.056, 0.060, 0.078), clamp(1.0 - uv.y * 0.85, 0.0, 1.0));
        color += vec3<f32>(0.052, 0.058, 0.088) * (lobe1 * (0.68 + music_pulse * 0.50));
        color += vec3<f32>(0.060, 0.050, 0.082) * (lobe2 * (0.58 + music_pulse * 0.34));
        color += vec3<f32>(0.036, 0.054, 0.074) * (lobe3 * (0.46 + music_pulse * 0.24));
        color += vec3<f32>(0.18, 0.20, 0.28) * (silk * (0.10 + music_pulse * 0.18));
        // Subtle compact halo near cursor
        color += vec3<f32>(0.20, 0.23, 0.32) * (ptr_glow * 0.13);
    }

    // Current playing track cover accent smoothly blended into BOTH Dark & Light themes (`u.bg_tint`).
    if (u.bg_tint.a > 0.005) {
        let ca = clamp(u.bg_tint.a, 0.0, 1.0);
        let luma_c = dot(u.bg_tint.rgb, vec3<f32>(0.299, 0.587, 0.114));
        let rich = mix(vec3<f32>(luma_c), u.bg_tint.rgb, 0.96);
        let cover_bloom = lobe1 * 0.55 + lobe2 * 0.35 + 0.25;
        if (is_light) {
            let pastel = mix(vec3<f32>(0.82), rich, 0.78);
            color = mix(color, pastel, clamp(ca * cover_bloom * 0.56, 0.0, 0.62));
        } else {
            color += rich * (ca * cover_bloom * 0.22);
        }
    }

    // Whisper-calm cover mood echo (keeps the app cohesive without turning muddy brown/red!).
    if (u.has_texture > 0.5) {
        let cuv = cover_uv(uv, aspect, t);
        let art = sample_kawase(cuv);
        let luma = dot(art, vec3<f32>(0.299, 0.587, 0.114));
        let calm = mix(vec3<f32>(luma), art, 0.50);
        if (is_light) {
            let pastel = mix(vec3<f32>(0.94), clamp(calm, vec3<f32>(0.2), vec3<f32>(0.95)), 0.45);
            color = mix(color, pastel, 0.14);
        } else {
            let moody = clamp(calm * 0.42, vec3<f32>(0.0), vec3<f32>(0.26));
            color += moody * (0.28 + 0.12 * lobe1);
        }
    }

    // Expanding liquid ripple on Like.
    if (u.like_pulse > 0.001) {
        let lp = clamp(u.like_pulse, 0.0, 1.0);
        let ring_r = 0.08 + (1.0 - lp) * 1.25;
        let dist = length(p);
        let ring = exp(-pow((dist - ring_r) * 7.5, 2.0)) * lp * lp;
        let ring_col = select(vec3<f32>(0.88, 0.93, 1.0), vec3<f32>(0.35, 0.50, 0.85), is_light);
        color += ring_col * (ring * 0.24);
    }

    // Time-of-day Atmosphere subtle ambient temperature shift (`u.accent_secondary`).
    if (u.accent_secondary.a > 0.001) {
        color = clamp(color + u.accent_secondary.rgb * u.accent_secondary.a, vec3<f32>(0.0), vec3<f32>(1.0));
    }

    // Glass Mood Lens: smooth radial bloom adopting hovered cover's palette (`u.accent_primary`).
    if (u.accent_primary.a > 0.002) {
        let ml_strength = clamp(u.accent_primary.a, 0.0, 1.0);
        let ml_bloom = exp(-dot(p, p) * 1.35) * 0.72 + 0.28;
        let ml_col = select(
            u.accent_primary.rgb * 0.30,
            mix(vec3<f32>(0.92), u.accent_primary.rgb, 0.45),
            is_light
        );
        color = mix(color, clamp(color + ml_col, vec3<f32>(0.0), vec3<f32>(1.0)), ml_strength * ml_bloom * select(0.58, 0.30, is_light));
    }

    let grain = (hash12(in.pos.xy + fract(t * 0.08) * 16.0) - 0.5) * select(0.011, 0.008, is_light);
    color = clamp(color + vec3<f32>(grain), vec3<f32>(0.0), vec3<f32>(1.0));
    return vec4<f32>(color, 1.0);
}
