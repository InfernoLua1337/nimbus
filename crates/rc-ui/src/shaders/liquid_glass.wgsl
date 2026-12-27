// True Apple WWDC 2025–style Liquid Glass shader:
// Delicate curved optical meniscus refraction + ultra-subtle directional crystal specular glint
// (NO thick white cartoon chalk border!) over the Dual Kawase pre-blurred mip pyramid.

struct GlassSurfaceUniforms {
    screen_size: vec2<f32>,
    rect_origin: vec2<f32>,
    rect_size: vec2<f32>,
    corner_radius: f32,
    blur_amount: f32,
    tint_color: vec4<f32>,
    accent_color: vec4<f32>,
    refraction_strength: f32,
    dispersion: f32,
    rim_intensity: f32,
    bevel_px: f32,
    has_texture: f32,
    saturation: f32,
    time: f32,
    _pad: f32,
};

@group(0) @binding(0) var<uniform> u: GlassSurfaceUniforms;
@group(0) @binding(1) var bg_sharp: texture_2d<f32>;
@group(0) @binding(2) var bg_blur_mid: texture_2d<f32>;
@group(0) @binding(3) var bg_blur_deep: texture_2d<f32>;
@group(0) @binding(4) var bg_samp: sampler;

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) local_px: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) idx: u32) -> VsOut {
    var positions = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -3.0),
        vec2<f32>(-1.0,  1.0),
        vec2<f32>( 3.0,  1.0),
    );
    let p = positions[idx];
    let local_uv = vec2<f32>((p.x + 1.0) * 0.5, (1.0 - p.y) * 0.5);
    var out: VsOut;
    out.pos = vec4<f32>(p, 0.0, 1.0);
    out.local_px = local_uv * u.rect_size;
    return out;
}

fn sd_rounded_box(p: vec2<f32>, b: vec2<f32>, r: f32) -> f32 {
    let rad = min(r, min(b.x, b.y));
    let q = abs(p) - b + vec2<f32>(rad);
    return min(max(q.x, q.y), 0.0) + length(max(q, vec2<f32>(0.0))) - rad;
}

fn sd_rounded_box_grad(p: vec2<f32>, b: vec2<f32>, r: f32) -> vec2<f32> {
    let e = 0.75;
    let dx = sd_rounded_box(p + vec2<f32>(e, 0.0), b, r) - sd_rounded_box(p - vec2<f32>(e, 0.0), b, r);
    let dy = sd_rounded_box(p + vec2<f32>(0.0, e), b, r) - sd_rounded_box(p - vec2<f32>(0.0, e), b, r);
    let g = vec2<f32>(dx, dy);
    let len = length(g);
    if (len < 1e-4) {
        return vec2<f32>(0.0, -1.0);
    }
    return g / len;
}

fn sample_backdrop(uv: vec2<f32>, blur_amount: f32) -> vec3<f32> {
    let cuv = clamp(uv, vec2<f32>(0.004), vec2<f32>(0.996));
    if (u.has_texture < 0.5) {
        let p = cuv - vec2<f32>(0.5, 0.5);
        let l1 = exp(-dot(p - vec2<f32>(-0.24, -0.26), p - vec2<f32>(-0.24, -0.26)) * 2.1);
        let l2 = exp(-dot(p - vec2<f32>( 0.28,  0.22), p - vec2<f32>( 0.28,  0.22)) * 2.3);
        return vec3<f32>(0.075, 0.080, 0.102)
            + vec3<f32>(0.18, 0.21, 0.28) * (l1 * 0.48)
            + vec3<f32>(0.16, 0.15, 0.22) * (l2 * 0.42);
    }
    let b = clamp(blur_amount, 0.0, 1.0);
    if (b < 0.5) {
        let a = textureSample(bg_sharp, bg_samp, cuv).rgb;
        let m = textureSample(bg_blur_mid, bg_samp, cuv).rgb;
        return mix(a, m, b * 2.0);
    }
    let m = textureSample(bg_blur_mid, bg_samp, cuv).rgb;
    let d = textureSample(bg_blur_deep, bg_samp, cuv).rgb;
    return mix(m, d, (b - 0.5) * 2.0);
}

fn hash12(p: vec2<f32>) -> f32 {
    var p3 = fract(vec3<f32>(p.xyx) * 0.1031);
    p3 += dot(p3, p3.yzx + 33.33);
    return fract((p3.x + p3.y) * p3.z);
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let half_sz = u.rect_size * 0.5;
    let p = in.local_px - half_sz;
    let d = sd_rounded_box(p, half_sz, u.corner_radius);

    // Smooth anti-aliased edge.
    let alpha_mask = 1.0 - smoothstep(-0.7, 0.7, d);
    if (alpha_mask <= 0.001) {
        discard;
    }

    // Subtle physical curved glass bevel.
    let bevel = max(u.bevel_px, 14.0);
    let edge_t = clamp(1.0 + d / bevel, 0.0, 1.0);
    let meniscus = edge_t * edge_t * (3.0 - 2.0 * edge_t);

    let g2 = sd_rounded_box_grad(p, half_sz, u.corner_radius);
    let normal = normalize(vec3<f32>(g2.x * meniscus * 0.78, g2.y * meniscus * 0.78, 1.0));

    // Snell's law optical refraction along the curved rim.
    let refract_vec = refract(vec3<f32>(0.0, 0.0, -1.0), normal, 1.0 / 1.48);
    let base_uv = (u.rect_origin + in.local_px) / max(u.screen_size, vec2<f32>(1.0));
    let refract_uv = refract_vec.xy * (u.refraction_strength * 0.052 * meniscus);

    // Delicate chromatic dispersion (whisper-thin prism edge, never loud rainbows).
    let disp = u.dispersion * 0.0045 * meniscus;
    let r = sample_backdrop(base_uv + refract_uv - g2 * disp, u.blur_amount).r;
    let g = sample_backdrop(base_uv + refract_uv, u.blur_amount).g;
    let b = sample_backdrop(base_uv + refract_uv + g2 * disp, u.blur_amount).b;
    var glass = vec3<f32>(r, g, b);

    // Rich translucent saturation so underlying cover hues sing subtly through dark frost.
    let luma = dot(glass, vec3<f32>(0.299, 0.587, 0.114));
    glass = mix(vec3<f32>(luma), glass, clamp(u.saturation, 0.8, 1.4));

    // Deep crystal tint keeps white text high-contrast (WCAG AA) while staying visibly glass!
    glass = mix(glass * 0.66, u.tint_color.rgb, clamp(u.tint_color.a, 0.24, 0.56));

    // Soft top-down curved glass surface sheen + delicate bottom internal caustic bounce.
    let local_y = in.local_px.y / max(u.rect_size.y, 1.0);
    let top_sheen = pow(max(0.0, 1.0 - local_y * 2.2), 2.1) * 0.095;
    let bot_caustic = pow(max(0.0, local_y * 2.0 - 1.0), 2.4) * 0.045;
    glass += vec3<f32>(1.0) * (top_sheen + bot_caustic);

    // REAL Apple Liquid Glass hairline glint: razor-thin 0.8px directional specular ONLY
    // (brightest on top edge / top-left corner, nearly invisible along vertical sides!).
    let top_bias = clamp(-g2.y * 0.78 + 0.22, 0.0, 1.0);
    let bot_bounce = clamp(g2.y * 0.55 - 0.15, 0.0, 1.0) * 0.42;
    let hairline = smoothstep(-1.10, -0.22, d) * (1.0 - smoothstep(-0.14, 0.42, d));
    let glint = (top_bias * 0.26 + bot_bounce * 0.16 + 0.035) * u.rim_intensity;
    glass += vec3<f32>(0.96, 0.97, 1.0) * (hairline * glint);

    // Subtle film micro-grain prevents 8-bit banding.
    let grain = (hash12(in.pos.xy + fract(u.time * 0.15) * 16.0) - 0.5) * 0.008;
    glass = clamp(glass + vec3<f32>(grain), vec3<f32>(0.0), vec3<f32>(1.0));

    // Translucent crystal body so scrolled album artwork visibly glides beneath!
    return vec4<f32>(glass, alpha_mask * 0.74);
}
