// Physical Liquid Glass surface shader:
// Analytic rounded-rect SDF + Snell meniscus refraction + subtle Cauchy chromatic dispersion
// + Schlick Fresnel rim + directional specular highlight over Dual Kawase mip pyramid.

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
    let cuv = clamp(uv, vec2<f32>(0.005), vec2<f32>(0.995));
    if (u.has_texture < 0.5) {
        // Clean studio fallback glow when no album texture is uploaded yet.
        let glow = exp(-length((cuv - vec2<f32>(0.3, 0.15)) * vec2<f32>(1.1, 1.5)) * 2.1);
        return u.tint_color.rgb * 0.65 + u.accent_color.rgb * (glow * 0.24);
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

    // Crisp anti-aliased rounded-rect mask.
    let alpha_mask = 1.0 - smoothstep(-0.75, 0.75, d);
    if (alpha_mask <= 0.001) {
        discard;
    }

    let bevel = max(u.bevel_px, 6.0);
    let edge_t = clamp(1.0 + d / bevel, 0.0, 1.0); // 0 in interior, 1 at outer rim
    let meniscus = edge_t * edge_t * (3.0 - 2.0 * edge_t);

    let g2 = sd_rounded_box_grad(p, half_sz, u.corner_radius);
    let slope = meniscus * 0.85;
    let normal = normalize(vec3<f32>(g2.x * slope, g2.y * slope, 1.0));

    // Snell's law refraction (IOR ~ 1.48) strongest along the curved glass meniscus.
    let ior_inv = 1.0 / 1.48;
    let refract_vec = refract(vec3<f32>(0.0, 0.0, -1.0), normal, ior_inv);
    let base_uv = (u.rect_origin + in.local_px) / max(u.screen_size, vec2<f32>(1.0));
    let refract_uv = refract_vec.xy * (u.refraction_strength * 0.045 * meniscus);

    // Subtle Cauchy chromatic dispersion (RGB wavelength split only at outer bevel).
    let disp = u.dispersion * 0.006 * meniscus;
    let col_r = sample_backdrop(base_uv + refract_uv * (1.0 - disp * 18.0) - g2 * disp, u.blur_amount).r;
    let col_g = sample_backdrop(base_uv + refract_uv, u.blur_amount).g;
    let col_b = sample_backdrop(base_uv + refract_uv * (1.0 + disp * 18.0) + g2 * disp, u.blur_amount).b;
    var glass = vec3<f32>(col_r, col_g, col_b);

    // Gentle optical vibrancy boost so colors stay alive beneath frosted tint.
    let luma = dot(glass, vec3<f32>(0.299, 0.587, 0.114));
    glass = mix(vec3<f32>(luma), glass, clamp(u.saturation, 0.6, 1.45));

    // Interior frosted tint keeps text WCAG AA legible.
    glass = mix(glass * 0.72, u.tint_color.rgb, clamp(u.tint_color.a, 0.08, 0.92));

    // Schlick Fresnel reflection + directional studio specular meniscus rim.
    let view_dot = clamp(normal.z, 0.0, 1.0);
    let fresnel = 0.04 + 0.96 * pow(1.0 - view_dot, 3.2);
    let light_dir = normalize(vec3<f32>(-0.52, -0.78, 0.35));
    let spec_top = pow(max(dot(normal, light_dir), 0.0), 18.0);
    let spec_bot = pow(max(dot(normal, normalize(vec3<f32>(0.5, 0.8, 0.35))), 0.0), 12.0);
    let rim_line = smoothstep(-2.4, -0.5, d) * (1.0 - smoothstep(-0.35, 0.5, d));
    let inner_bevel = smoothstep(-8.0, -1.0, d) * meniscus;

    let rim_col = mix(vec3<f32>(1.0), u.accent_color.rgb, 0.16);
    glass += rim_col * (fresnel * 0.22 * u.rim_intensity);
    glass += vec3<f32>(1.0) * (rim_line * (0.20 + spec_top * 0.55) * u.rim_intensity);
    glass += u.accent_color.rgb * (rim_line * spec_bot * 0.24 * u.rim_intensity);
    glass += vec3<f32>(1.0) * (inner_bevel * 0.05 * u.rim_intensity);

    // Subtle anti-banding micro grain.
    let grain = (hash12(in.pos.xy + fract(u.time * 0.2) * 16.0) - 0.5) * 0.008;
    glass = clamp(glass + vec3<f32>(grain), vec3<f32>(0.0), vec3<f32>(1.0));

    return vec4<f32>(glass, alpha_mask * 0.98);
}
