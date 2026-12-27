// Apple WWDC 2025–style Physical Liquid Glass surface shader:
// Analytic rounded-rect SDF + prominent Snell meniscus refraction + delicate Cauchy dispersion
// + Schlick Fresnel glass edge + crisp dual-directional specular rim over Dual Kawase mip pyramid.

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
    let e = 0.85;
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
        let l1 = exp(-dot(p - vec2<f32>(-0.28, -0.22), p - vec2<f32>(-0.28, -0.22)) * 2.4);
        let l2 = exp(-dot(p - vec2<f32>( 0.30,  0.24), p - vec2<f32>( 0.30,  0.24)) * 2.6);
        return vec3<f32>(0.08, 0.09, 0.12)
            + vec3<f32>(0.22, 0.27, 0.38) * (l1 * 0.52)
            + vec3<f32>(0.20, 0.19, 0.28) * (l2 * 0.45);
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

    let alpha_mask = 1.0 - smoothstep(-0.75, 0.75, d);
    if (alpha_mask <= 0.001) {
        discard;
    }

    // Thick sculpted curved meniscus bevel (optical glass signature!).
    let bevel = max(u.bevel_px, 12.0);
    let edge_t = clamp(1.0 + d / bevel, 0.0, 1.0); // 0 inside flat core, 1 at rim
    let meniscus = edge_t * edge_t * (3.0 - 2.0 * edge_t);

    let g2 = sd_rounded_box_grad(p, half_sz, u.corner_radius);
    let slope = meniscus * 1.15;
    let normal = normalize(vec3<f32>(g2.x * slope, g2.y * slope, 1.0));

    // Prominent Snell's law ray bending (IOR 1.50) along the glass curve.
    let ior_inv = 1.0 / 1.50;
    let refract_vec = refract(vec3<f32>(0.0, 0.0, -1.0), normal, ior_inv);
    let base_uv = (u.rect_origin + in.local_px) / max(u.screen_size, vec2<f32>(1.0));
    let refract_uv = refract_vec.xy * (u.refraction_strength * 0.068 * meniscus);

    // Subtle Cauchy chromatic dispersion (RGB prism split right on the curved glass bevel!).
    let disp = u.dispersion * 0.010 * meniscus;
    let r = sample_backdrop(base_uv + refract_uv * (1.0 - disp * 20.0) - g2 * disp, u.blur_amount).r;
    let g = sample_backdrop(base_uv + refract_uv, u.blur_amount).g;
    let b = sample_backdrop(base_uv + refract_uv * (1.0 + disp * 20.0) + g2 * disp, u.blur_amount).b;
    var glass = vec3<f32>(r, g, b);

    // Optical vibrancy boost so refracted cover colors stay luminous through the frost.
    let luma = dot(glass, vec3<f32>(0.299, 0.587, 0.114));
    glass = mix(vec3<f32>(luma), glass, clamp(u.saturation, 0.7, 1.45));

    // Frosted translucent tint — deliberately light so refracted color breathes right through!
    glass = mix(glass * 0.88, u.tint_color.rgb, clamp(u.tint_color.a, 0.12, 0.72));

    // Broad upper glass sheen gradient (physical curved slab reflection).
    let local_y = in.local_px.y / max(u.rect_size.y, 1.0);
    let slab_sheen = pow(max(0.0, 1.0 - local_y * 1.65), 2.0) * 0.09;
    glass += vec3<f32>(1.0) * slab_sheen;

    // Schlick Fresnel + dual-directional specular rim (top-left bright catch, soft bottom-right bounce).
    let view_dot = clamp(normal.z, 0.0, 1.0);
    let fresnel = 0.06 + 0.94 * pow(1.0 - view_dot, 2.8);
    let light_tl = normalize(vec3<f32>(-0.55, -0.78, 0.32));
    let light_br = normalize(vec3<f32>( 0.55,  0.80, 0.35));
    let spec_tl = pow(max(dot(normal, light_tl), 0.0), 10.0);
    let spec_br = pow(max(dot(normal, light_br), 0.0), 12.0);
    let rim_line = smoothstep(-2.0, -0.45, d) * (1.0 - smoothstep(-0.30, 0.55, d));
    let inner_glow = smoothstep(-14.0, -1.0, d) * meniscus;

    glass += vec3<f32>(0.94, 0.96, 1.0) * (fresnel * 0.28 * u.rim_intensity);
    glass += vec3<f32>(1.0) * (rim_line * (0.28 + spec_tl * 0.68 + spec_br * 0.28) * u.rim_intensity);
    glass += vec3<f32>(0.92, 0.95, 1.0) * (inner_glow * 0.11 * u.rim_intensity);

    // Subtle anti-banding grain.
    let grain = (hash12(in.pos.xy + fract(u.time * 0.2) * 16.0) - 0.5) * 0.009;
    glass = clamp(glass + vec3<f32>(grain), vec3<f32>(0.0), vec3<f32>(1.0));

    // Slightly translucent body so scroll content beneath gently shows through!
    return vec4<f32>(glass, alpha_mask * 0.94);
}
