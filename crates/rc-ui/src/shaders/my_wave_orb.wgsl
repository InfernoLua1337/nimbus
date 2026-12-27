// Seamless full-bleed atmospheric stage shader for "Моя волна" (Apple Music × Yandex Music).
// Bleeds straight from y = 0 with soft vertical fade into the obsidian canvas (NO boxed rectangle!).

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
    let uv = in.uv;
    let aspect = u.resolution.x / max(u.resolution.y, 1.0);
    let speed = mix(0.20, 0.65, u.is_playing);
    let t = u.time * speed;
    let bass = clamp(u.bass_energy, 0.0, 1.0);
    let mid = clamp(u.mid_energy, 0.0, 1.0);

    // Velvety atmospheric fade out at the bottom so the hero merges effortlessly into the page.
    let v_fade = 1.0 - smoothstep(0.45, 1.0, uv.y);

    let c1 = desaturate(u.accent_primary.rgb, 0.35);
    let c2 = desaturate(u.accent_secondary.rgb, 0.38);

    // Centered wide organic studio aura behind the Play orb & display headline.
    let p = vec2<f32>((uv.x - 0.5) * aspect, uv.y - 0.42);
    let q = vec2<f32>(
        sin(p.y * 1.8 + t * 0.36) * 0.34 + cos(p.x * 1.15 - t * 0.24) * 0.26,
        cos(p.x * 1.5 - t * 0.28) * 0.24 + sin(p.y * 1.4 + t * 0.22) * 0.16
    );
    let warped = p + q * (0.72 + bass * 0.38);

    let core = exp(-dot(warped * vec2<f32>(0.55, 1.15), warped * vec2<f32>(0.55, 1.15)) * (1.15 - bass * 0.22));
    let drift_l = vec2<f32>(-0.52 + sin(t * 0.22) * 0.25, 0.06);
    let drift_r = vec2<f32>( 0.52 + cos(t * 0.19) * 0.25, 0.02);
    let lobe_l = exp(-dot(p - drift_l, p - drift_l) * 1.45);
    let lobe_r = exp(-dot(p - drift_r, p - drift_r) * 1.55);

    // Delicate breathing aurora ribbon.
    let silk = pow(max(0.0, 0.5 + 0.5 * sin(warped.x * 2.2 - warped.y * 1.8 + t * 0.52)), 2.8);

    var col = vec3<f32>(0.0);
    col += c1 * (core * (0.38 + bass * 0.18));
    col += c2 * ((lobe_l * 0.24 + lobe_r * 0.20) * (1.0 + mid * 0.22));
    col += mix(c1, vec3<f32>(0.92, 0.94, 0.98), 0.35) * (silk * core * (0.14 + bass * 0.10));

    // Like pulse ring expanding cleanly across the full-width stage.
    if (u.like_pulse > 0.001) {
        let lp = clamp(u.like_pulse, 0.0, 1.0);
        let prog = 1.0 - lp;
        let ring_d = abs(length(p * vec2<f32>(0.58, 1.0)) - (0.08 + prog * 1.35));
        let ring = exp(-ring_d * ring_d * 24.0) * lp * lp;
        col += vec3<f32>(0.96, 0.97, 1.0) * (ring * 0.36);
    }

    let grain = (hash12(in.pos.xy + fract(t) * 12.0) - 0.5) * 0.012;
    let alpha = clamp((core * 0.72 + lobe_l * 0.42 + lobe_r * 0.36) * v_fade, 0.0, 0.92);
    return vec4<f32>(clamp(col + vec3<f32>(grain), vec3<f32>(0.0), vec3<f32>(1.0)), alpha);
}
