// Seamless full-bleed atmospheric stage shader for "Моя волна" (Dark AND Light modes!).
// `u.bg_color.a >= 0.5` selects airy Light mode.

struct WaveOrbUniforms {
    resolution: vec2<f32>,
    time: f32,
    bass_energy: f32,
    mid_energy: f32,
    like_pulse: f32,
    is_playing: f32,
    corner_radius: f32,
    accent_primary: vec4<f32>,
    accent_secondary: vec4<f32>,
    bg_color: vec4<f32>, // .a = is_light
};

@group(0) @binding(0) var<uniform> u: WaveOrbUniforms;

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) local_px: vec2<f32>,
    @location(1) uv: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) idx: u32) -> VsOut {
    var positions = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -3.0),
        vec2<f32>(-1.0,  1.0),
        vec2<f32>( 3.0,  1.0),
    );
    let p = positions[idx];
    let uv = vec2<f32>((p.x + 1.0) * 0.5, (1.0 - p.y) * 0.5);
    var out: VsOut;
    out.pos = vec4<f32>(p, 0.0, 1.0);
    out.uv = uv;
    out.local_px = uv * u.resolution;
    return out;
}

fn hash12(p: vec2<f32>) -> f32 {
    var p3 = fract(vec3<f32>(p.xyx) * 0.1031);
    p3 += dot(p3, p3.yzx + 33.33);
    return fract((p3.x + p3.y) * p3.z);
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let uv = in.uv;
    let is_light = u.bg_color.a >= 0.5;
    let aspect = u.resolution.x / max(u.resolution.y, 1.0);
    let speed = mix(0.24, 0.70, u.is_playing);
    let t = u.time * speed;
    let bass = clamp(u.bass_energy, 0.0, 1.0);
    let mid = clamp(u.mid_energy, 0.0, 1.0);

    let v_fade = 1.0 - smoothstep(0.45, 1.0, uv.y);

    let p = vec2<f32>((uv.x - 0.5) * aspect, uv.y - 0.42);
    let q = vec2<f32>(
        sin(p.y * 1.9 + t * 0.36) * 0.32 + cos(p.x * 1.2 - t * 0.24) * 0.24,
        cos(p.x * 1.6 - t * 0.28) * 0.22 + sin(p.y * 1.4 + t * 0.22) * 0.16
    );
    let warped = p + q * (0.72 + bass * 0.38);

    let core = exp(-dot(warped * vec2<f32>(0.55, 1.12), warped * vec2<f32>(0.55, 1.12)) * (1.10 - bass * 0.22));
    let lobe_l = exp(-dot(p - vec2<f32>(-0.55 + sin(t * 0.22) * 0.22, 0.06), p - vec2<f32>(-0.55 + sin(t * 0.22) * 0.22, 0.06)) * 1.35);
    let lobe_r = exp(-dot(p - vec2<f32>( 0.55 + cos(t * 0.19) * 0.22, 0.02), p - vec2<f32>( 0.55 + cos(t * 0.19) * 0.22, 0.02)) * 1.45);
    let silk = pow(max(0.0, 0.5 + 0.5 * sin(warped.x * 2.2 - warped.y * 1.8 + t * 0.52)), 2.8);

    var col: vec3<f32>;
    var alpha: f32;
    if (is_light) {
        col = vec3<f32>(0.58, 0.69, 0.94) * (core * 0.55)
            + vec3<f32>(0.72, 0.64, 0.92) * (lobe_l * 0.42)
            + vec3<f32>(0.56, 0.78, 0.92) * (lobe_r * 0.38)
            + vec3<f32>(1.0) * (silk * core * 0.22);
        alpha = clamp((core * 0.36 + lobe_l * 0.22 + lobe_r * 0.20) * v_fade, 0.0, 0.48);
    } else {
        let c1 = vec3<f32>(0.34, 0.46, 0.78);
        let c2 = vec3<f32>(0.42, 0.34, 0.68);
        col = c1 * (core * (0.42 + bass * 0.18))
            + c2 * ((lobe_l * 0.28 + lobe_r * 0.24) * (1.0 + mid * 0.22))
            + vec3<f32>(0.78, 0.85, 1.0) * (silk * core * (0.14 + bass * 0.10));
        alpha = clamp((core * 0.62 + lobe_l * 0.38 + lobe_r * 0.32) * v_fade, 0.0, 0.85);
    }

    if (u.like_pulse > 0.001) {
        let lp = clamp(u.like_pulse, 0.0, 1.0);
        let prog = 1.0 - lp;
        let ring_d = abs(length(p * vec2<f32>(0.58, 1.0)) - (0.08 + prog * 1.35));
        let ring = exp(-ring_d * ring_d * 24.0) * lp * lp;
        col += select(vec3<f32>(0.92, 0.96, 1.0), vec3<f32>(0.32, 0.46, 0.82), is_light) * (ring * 0.36);
    }

    let grain = (hash12(in.pos.xy + fract(t) * 12.0) - 0.5) * 0.010;
    return vec4<f32>(clamp(col + vec3<f32>(grain), vec3<f32>(0.0), vec3<f32>(1.0)), alpha);
}
