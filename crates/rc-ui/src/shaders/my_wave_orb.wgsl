// Smooth Yandex-Music-style generative fluid aura shader for "Моя волна".
// Renders continuous organic domain-warped gradients (zero flat concentric circles!)
// reacting to FFT bass/mid energy and Like-button radial pulse waves.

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
    let speed = mix(0.28, 0.95, u.is_playing);
    let t = u.time * speed;
    let bass = clamp(u.bass_energy, 0.0, 1.0);
    let mid = clamp(u.mid_energy, 0.0, 1.0);

    // Coordinate space centered slightly right so title/controls on the left stay crystal clear.
    let center = vec2<f32>(0.70, 0.52);
    var p = vec2<f32>((uv.x - center.x) * aspect, uv.y - center.y);

    // Fluid domain warping (3 silky harmonic layers, zero sharp edges).
    let q = vec2<f32>(
        sin(p.y * 2.2 + t * 0.45) * 0.24 + cos(p.x * 1.6 - t * 0.32) * 0.16,
        cos(p.x * 2.4 - t * 0.41) * 0.22 + sin(p.y * 1.8 + t * 0.29) * 0.14
    );
    let r = vec2<f32>(
        sin((p.y + q.y) * 3.1 - t * 0.62) * 0.12,
        cos((p.x + q.x) * 2.9 + t * 0.54) * 0.12
    );
    let warped = p + q * (0.75 + bass * 0.45) + r * (0.55 + mid * 0.4);

    // Primary glowing liquid orb + secondary warm drift lobe + ambient left wash.
    let dist_main = length(warped * vec2<f32>(0.88, 1.05));
    let orb_main = exp(-dist_main * dist_main * (1.75 - bass * 0.42));

    let lobe2_pos = vec2<f32>(
        sin(t * 0.38) * 0.55 - 0.35,
        cos(t * 0.29) * 0.22 + 0.08
    );
    let dist_lobe2 = length((p - lobe2_pos) * vec2<f32>(0.72, 1.12));
    let orb_sec = exp(-dist_lobe2 * dist_lobe2 * 1.8);

    // Soft left horizon mist connecting controls into the living aura.
    let left_wash = exp(-length((uv - vec2<f32>(0.18, 0.85)) * vec2<f32>(1.15, 2.2)) * 2.2);

    // Crisp silk highlight ridge inside the liquid field (subtle aurora fold).
    let fold = pow(max(0.0, 0.5 + 0.5 * sin(warped.x * 3.8 + warped.y * 2.4 - t * 0.8)), 3.0);

    var col = u.bg_color.rgb;
    let prim = u.accent_primary.rgb;
    let sec = u.accent_secondary.rgb;

    col += prim * (orb_main * (0.58 + bass * 0.32));
    col += sec * (orb_sec * (0.42 + mid * 0.22));
    col += mix(prim, sec, 0.5) * (fold * orb_main * (0.28 + bass * 0.18));
    col += prim * (left_wash * 0.18);

    // Subtle soft radial core bloom right behind the visual center.
    let core = exp(-dist_main * dist_main * 5.2);
    col += mix(prim, vec3<f32>(1.0, 0.94, 0.86), 0.38) * (core * (0.22 + bass * 0.26));

    // Smooth Like-button expanding liquid ripple.
    if (u.like_pulse > 0.001) {
        let lp = clamp(u.like_pulse, 0.0, 1.0);
        let prog = 1.0 - lp;
        let ring_d = abs(length(p * vec2<f32>(0.85, 1.0)) - (0.12 + prog * 1.65));
        let ring = exp(-ring_d * ring_d * 28.0) * lp * lp;
        col += mix(prim, vec3<f32>(1.0), 0.35) * (ring * 0.95);
    }

    // Gentle soft glass top specular sheen (very subtle, zero harsh border!).
    let top_sheen = pow(max(0.0, 1.0 - uv.y * 2.8), 2.4) * 0.07;
    col += vec3<f32>(1.0) * top_sheen;

    // Anti-banding film micro-grain.
    let grain = (hash12(in.pos.xy + fract(t) * 16.0) - 0.5) * 0.014;
    col = clamp(col + vec3<f32>(grain), vec3<f32>(0.0), vec3<f32>(1.0));

    // Crisp hairline inner rim only when corner_radius > 0.
    let rim = smoothstep(-1.6, -0.4, d_box) * (1.0 - smoothstep(-0.2, 0.8, d_box));
    col += vec3<f32>(1.0) * (rim * 0.09);

    return vec4<f32>(col, mask);
}
