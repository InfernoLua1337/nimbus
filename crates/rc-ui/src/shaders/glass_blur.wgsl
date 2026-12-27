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

fn cover_uv(uv: vec2<f32>, aspect: f32, t: f32) -> vec2<f32> {
    let slow_drift = vec2<f32>(sin(t * 0.05) * 0.015, cos(t * 0.04) * 0.012);
    let zoom = 0.72;
    var base_uv = (uv - vec2<f32>(0.5, 0.5)) * zoom + vec2<f32>(0.5, 0.5) + slow_drift;
    if (aspect > 1.0) {
        base_uv.y = (base_uv.y - 0.5) / aspect + 0.5;
    } else {
        base_uv.x = (base_uv.x - 0.5) * aspect + 0.5;
    }
    return clamp(base_uv, vec2<f32>(0.02), vec2<f32>(0.98));
}

fn sample_kawase_pyramid(uv: vec2<f32>) -> vec3<f32> {
    let m = textureSample(bg_blur_mid, bg_samp, uv).rgb;
    let d = textureSample(bg_blur_deep, bg_samp, uv).rgb;
    return mix(m, d, 0.78);
}

// Clean, refined midnight-graphite canvas (Apple Music Dark × liquidglassdesign.com):
// Deep cool neutral obsidian with sculpted subtle light planes so floating Liquid Glass
// capsules look crisp, glassy, and NEVER turn muddy brown/red from random dark covers.
@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let uv = in.uv;
    let t = u.time;
    let aspect = u.resolution.x / max(u.resolution.y, 1.0);
    let p = vec2<f32>((uv.x - 0.5) * aspect, uv.y - 0.5);

    // Base rich obsidian-slate gradient (#0B0D12 bottom -> #131722 top).
    let base_bot = vec3<f32>(0.042, 0.048, 0.064);
    let base_top = vec3<f32>(0.072, 0.084, 0.114);
    var color = mix(base_bot, base_top, clamp(1.0 - uv.y * 0.92, 0.0, 1.0));

    // Soft architectural cool-slate ambient glow near top horizon (gives Liquid Glass real light to catch).
    let q1 = vec2<f32>(-0.28 * aspect + sin(t * 0.09) * 0.10, -0.34);
    let q2 = vec2<f32>( 0.30 * aspect + cos(t * 0.08) * 0.10, -0.26);
    let lobe1 = exp(-dot(p - q1, p - q1) * 1.45);
    let lobe2 = exp(-dot(p - q2, p - q2) * 1.60);
    color += vec3<f32>(0.10, 0.13, 0.21) * (lobe1 * 0.42);
    color += vec3<f32>(0.085, 0.105, 0.165) * (lobe2 * 0.34);

    // Whisper-subtle desaturated cover echo (14% max!) so artwork inspires mood without muddying UI.
    if (u.has_texture > 0.5) {
        let cuv = cover_uv(uv, aspect, t);
        let art = sample_kawase_pyramid(cuv);
        let luma = dot(art, vec3<f32>(0.299, 0.587, 0.114));
        let calm = mix(vec3<f32>(luma), art, 0.45);
        // Clamp brightness gently so bright white covers don't bleach the obsidian theme.
        let toned = clamp(calm * 0.32, vec3<f32>(0.0), vec3<f32>(0.22));
        let top_mask = smoothstep(0.95, 0.05, uv.y);
        color = mix(color, color + toned * 0.65, 0.42 * top_mask);
    }

    // Expanding subtle white-silver ripple on Like.
    if (u.like_pulse > 0.001) {
        let lp = clamp(u.like_pulse, 0.0, 1.0);
        let ring_r = 0.08 + (1.0 - lp) * 1.25;
        let dist = length(p);
        let ring = exp(-pow((dist - ring_r) * 7.5, 2.0)) * lp * lp;
        color += vec3<f32>(0.90, 0.94, 1.0) * (ring * 0.22);
    }

    // Gentle edge vignette keeps focus centered.
    let vig = clamp(1.03 - length(uv - vec2<f32>(0.5, 0.45)) * 0.30, 0.72, 1.0);
    color *= vig;

    // Fine anti-banding film dither.
    let grain = (hash12(in.pos.xy + fract(t * 0.1) * 16.0) - 0.5) * 0.010;
    color = clamp(color + vec3<f32>(grain), vec3<f32>(0.0), vec3<f32>(1.0));

    return vec4<f32>(color, 1.0);
}
