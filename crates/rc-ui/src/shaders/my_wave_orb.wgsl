// Calm editorial atmospheric shader for "Моя волна" (Yandex Music Desktop × Liquid Glass).
// Soft low-saturation studio light diffusing behind frosted glass (ZERO neon flashlights!).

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
    bg_color: vec4<f32>,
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

fn sd_rounded_box(p: vec2<f32>, b: vec2<f32>, r: f32) -> f32 {
    let rad = min(r, min(b.x, b.y));
    let q = abs(p) - b + vec2<f32>(rad);
    return min(max(q.x, q.y), 0.0) + length(max(q, vec2<f32>(0.0))) - rad;
}

fn hash12(p: vec2<f32>) -> f32 {
    var p3 = fract(vec3<f32>(p.xyx) * 0.1031);
    p3 += dot(p3, p3.yzx + 33.33);
    return fract((p3.x + p3.y) * p3.z);
}

fn desaturate(c: vec3<f32>, amount: f32) -> vec3<f32> {
    let l = dot(c, vec3<f32>(0.299, 0.587, 0.114));
    return mix(c, vec3<f32>(l), amount);
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let half_sz = u.resolution * 0.5;
    let d_box = sd_rounded_box(in.local_px - half_sz, half_sz, u.corner_radius);
    let mask = 1.0 - smoothstep(-1.0, 1.0, d_box);
    if (mask <= 0.001) {
        discard;
    }

    let uv = in.uv;
    let aspect = u.resolution.x / max(u.resolution.y, 1.0);
    let speed = mix(0.18, 0.58, u.is_playing);
    let t = u.time * speed;
    let bass = clamp(u.bass_energy, 0.0, 1.0);
    let mid = clamp(u.mid_energy, 0.0, 1.0);

    // Gentle desaturated studio tones (never neon!).
    let c1 = desaturate(u.accent_primary.rgb, 0.42);
    let c2 = desaturate(u.accent_secondary.rgb, 0.45);

    let center = vec2<f32>(0.72, 0.50);
    let p = vec2<f32>((uv.x - center.x) * aspect, uv.y - center.y);

    // Slow silky liquid warp.
    let q = vec2<f32>(
        sin(p.y * 1.9 + t * 0.35) * 0.28 + cos(p.x * 1.4 - t * 0.25) * 0.18,
        cos(p.x * 2.1 - t * 0.31) * 0.24 + sin(p.y * 1.6 + t * 0.22) * 0.16
    );
    let warped = p + q * (0.7 + bass * 0.35);

    let d1 = length(warped * vec2<f32>(0.72, 1.02));
    let mist1 = exp(-d1 * d1 * (1.25 - bass * 0.24));

    let lobe2 = vec2<f32>(sin(t * 0.28) * 0.52 - 0.58, cos(t * 0.23) * 0.18 + 0.16);
    let d2 = length((p - lobe2) * vec2<f32>(0.68, 1.15));
    let mist2 = exp(-d2 * d2 * 1.35);

    // Soft glass horizon ribbon folding smoothly across the right half.
    let silk = pow(max(0.0, 0.5 + 0.5 * sin(warped.x * 2.8 + warped.y * 1.9 - t * 0.55)), 2.5);

    var col = u.bg_color.rgb;
    col += c1 * (mist1 * (0.30 + bass * 0.14));
    col += c2 * (mist2 * (0.24 + mid * 0.10));
    col += mix(c1, vec3<f32>(0.88, 0.90, 0.94), 0.35) * (silk * mist1 * (0.10 + bass * 0.08));

    // Subtle soft Like pulse wave.
    if (u.like_pulse > 0.001) {
        let lp = clamp(u.like_pulse, 0.0, 1.0);
        let prog = 1.0 - lp;
        let ring_d = abs(length(p * vec2<f32>(0.85, 1.0)) - (0.16 + prog * 1.55));
        let ring = exp(-ring_d * ring_d * 24.0) * lp * lp;
        col += vec3<f32>(0.94, 0.95, 0.98) * (ring * 0.28);
    }

    // Subtle frosted-glass top highlight & crisp inner edge.
    let sheen = pow(max(0.0, 1.0 - uv.y * 2.6), 2.2) * 0.045;
    col += vec3<f32>(1.0) * sheen;

    let grain = (hash12(in.pos.xy + fract(t) * 12.0) - 0.5) * 0.014;
    col = clamp(col + vec3<f32>(grain), vec3<f32>(0.0), vec3<f32>(1.0));

    let rim = smoothstep(-1.4, -0.35, d_box) * (1.0 - smoothstep(-0.2, 0.65, d_box));
    col += vec3<f32>(1.0) * (rim * 0.075);

    return vec4<f32>(col, mask);
}
