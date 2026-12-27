// Apple iOS 26 / macOS Tahoe-inspired Liquid Glass fragment shader:
// - Continuous-curvature squircle / capsule SDF
// - True elliptical/spherical convex meniscus bevel profile (sqrt(1 - (1 - t)^2))
// - Exact Snell's law refraction (air -> crown glass n=1.52) with subtle center magnification
// - 6-band spectral chromatic dispersion concentrated strictly in high-curvature rim zones
// - LIVE scrolled artwork tile refraction (bends actual cover colors moving beneath the capsule!)
// - Interactive cursor-tracking dual Fresnel specular arcs + internal caustic bounce + micro depth shadow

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
    hover_t: f32,
};

struct GlassLiveTile {
    rect: vec4<f32>,     // x, y, w, h in logical screen px
    corners: vec4<u32>,  // packed RGBA8: TL, TR, BL, BR
};

struct GlassSceneUniforms {
    mouse_pos: vec2<f32>,
    tile_count: u32,
    _pad: u32,
    tiles: array<GlassLiveTile, 32>,
};

@group(0) @binding(0) var<uniform> u: GlassSurfaceUniforms;
@group(0) @binding(1) var bg_sharp: texture_2d<f32>;
@group(0) @binding(2) var bg_blur_mid: texture_2d<f32>;
@group(0) @binding(3) var bg_blur_deep: texture_2d<f32>;
@group(0) @binding(4) var bg_samp: sampler;
@group(0) @binding(5) var<uniform> scene: GlassSceneUniforms;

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

fn unpack_rgb(c: u32) -> vec3<f32> {
    let r = f32(c & 255u) / 255.0;
    let g = f32((c >> 8u) & 255u) / 255.0;
    let b = f32((c >> 16u) & 255u) / 255.0;
    // Approximate sRGB -> linear lift for accurate light blending.
    return pow(vec3<f32>(r, g, b), vec3<f32>(1.15));
}

fn sd_rounded_box(p: vec2<f32>, b: vec2<f32>, r: f32) -> f32 {
    let rad = min(r, min(b.x, b.y));
    let q = abs(p) - b + vec2<f32>(rad);
    return min(max(q.x, q.y), 0.0) + length(max(q, vec2<f32>(0.0))) - rad;
}

// Continuous-curvature Apple pill/squircle blend for silky highlight gradients along corners.
fn sd_glass_shape(p: vec2<f32>, b: vec2<f32>, r: f32) -> f32 {
    let d_round = sd_rounded_box(p, b, r);
    let is_pill = r >= min(b.x, b.y) * 0.90;
    if (is_pill) {
        return d_round;
    }
    let rad = min(r, min(b.x, b.y));
    let inner = max(b - vec2<f32>(rad), vec2<f32>(0.0));
    let q = max(abs(p) - inner, vec2<f32>(0.0)) / max(rad, 1.0);
    let super_d = (pow(pow(q.x, 3.0) + pow(q.y, 3.0), 1.0 / 3.0) - 1.0) * rad;
    return mix(d_round, super_d, 0.38);
}

fn sd_glass_grad(p: vec2<f32>, b: vec2<f32>, r: f32) -> vec2<f32> {
    let e = 0.85;
    let dx = sd_glass_shape(p + vec2<f32>(e, 0.0), b, r) - sd_glass_shape(p - vec2<f32>(e, 0.0), b, r);
    let dy = sd_glass_shape(p + vec2<f32>(0.0, e), b, r) - sd_glass_shape(p - vec2<f32>(0.0, e), b, r);
    let g = vec2<f32>(dx, dy);
    let len = length(g);
    if (len < 1e-4) {
        return vec2<f32>(0.0, -1.0);
    }
    return g / len;
}

fn sample_backdrop_tex(uv: vec2<f32>, blur_amount: f32) -> vec3<f32> {
    let cuv = clamp(uv, vec2<f32>(0.004), vec2<f32>(0.996));
    if (u.has_texture < 0.5) {
        let p = cuv - vec2<f32>(0.5, 0.5);
        let l1 = exp(-dot(p - vec2<f32>(-0.24, -0.26), p - vec2<f32>(-0.24, -0.26)) * 2.2);
        let l2 = exp(-dot(p - vec2<f32>( 0.28,  0.22), p - vec2<f32>( 0.28,  0.22)) * 2.4);
        return vec3<f32>(0.068, 0.074, 0.098)
            + vec3<f32>(0.18, 0.22, 0.34) * (l1 * 0.58)
            + vec3<f32>(0.16, 0.14, 0.24) * (l2 * 0.45);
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

// Samples the live scrolled album covers beneath the glass with smooth Gaussian-like bleed
// so moving covers physically melt, magnify, and prism-split right through the glass meniscus!
fn sample_live_scene(screen_px: vec2<f32>, blur_amount: f32) -> vec3<f32> {
    let uv = screen_px / max(u.screen_size, vec2<f32>(1.0));
    var base = sample_backdrop_tex(uv, blur_amount);

    let count = min(scene.tile_count, 32u);
    if (count == 0u) {
        return base;
    }
    var acc_col = vec3<f32>(0.0);
    var acc_w = 0.0;
    let feather = mix(8.0, 34.0, clamp(blur_amount, 0.0, 1.0));
    for (var i = 0u; i < count; i = i + 1u) {
        let tile = scene.tiles[i];
        let half_t = tile.rect.zw * 0.5;
        let center_t = tile.rect.xy + half_t;
        let d_t = sd_rounded_box(screen_px - center_t, half_t, 12.0);
        // Smooth optical bleed radius so album light spills & refracts beautifully across bezel.
        let w = 1.0 - smoothstep(-feather * 0.55, feather * 1.15, d_t);
        if (w > 0.002) {
            let tuv = clamp((screen_px - tile.rect.xy) / max(tile.rect.zw, vec2<f32>(1.0)), vec2<f32>(0.0), vec2<f32>(1.0));
            let c_tl = unpack_rgb(tile.corners.x);
            let c_tr = unpack_rgb(tile.corners.y);
            let c_bl = unpack_rgb(tile.corners.z);
            let c_br = unpack_rgb(tile.corners.w);
            let c_top = mix(c_tl, c_tr, tuv.x);
            let c_bot = mix(c_bl, c_br, tuv.x);
            let c_tile = mix(c_top, c_bot, tuv.y);
            // Soften internal contrast slightly when deeply frosted.
            let luma = dot(c_tile, vec3<f32>(0.299, 0.587, 0.114));
            let lively = mix(vec3<f32>(luma), c_tile, 1.24);
            // Weight brightest tile nearest center without washing out overlapping edges.
            acc_col += lively * w;
            acc_w += w;
        }
    }
    if (acc_w > 0.001) {
        let tile_col = acc_col / max(acc_w, 1.0);
        let blend = clamp(acc_w * 0.88, 0.0, 0.90);
        base = mix(base, tile_col, blend);
    }
    return base;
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
    let d = sd_glass_shape(p, half_sz, u.corner_radius);

    let alpha_mask = 1.0 - smoothstep(-0.75, 0.75, d);
    if (alpha_mask <= 0.001) {
        discard;
    }

    let screen_px = u.rect_origin + in.local_px;
    let hov = clamp(u.hover_t, 0.0, 1.0);

    // 1. TRUE convex meniscus height profile (spherical droplet slope, NOT flat linear!).
    let bevel = max(u.bevel_px, 16.0);
    // dist_in: 0 at outer edge -> 1 deep inside panel
    let dist_in = clamp(-d / bevel, 0.0, 1.0);
    let inv = 1.0 - dist_in;
    // Derivative of sqrt(1 - inv^2) rises dramatically near the glass rim = real lens curve!
    let dome_h = sqrt(max(0.0, 1.0 - inv * inv));
    let slope = inv / max(dome_h, 0.24);
    let rim_curve = clamp(slope * 0.52, 0.0, 1.45) * pow(1.0 - dist_in, 0.85);

    let g2 = sd_glass_grad(p, half_sz, u.corner_radius);
    // 3D curved glass normal pointing toward viewer (+Z) and outward along curved meniscus.
    let n_xy = g2 * clamp(rim_curve * (0.88 + hov * 0.18), 0.0, 0.96);
    let normal = normalize(vec3<f32>(n_xy.x, n_xy.y, sqrt(max(0.04, 1.0 - dot(n_xy, n_xy)))));

    // 2. Exact Snell's law refraction (air n=1.0 -> optical crown glass n=1.52)
    //    plus subtle wide-lens magnification pulling center pixels gently outward.
    let incident = vec3<f32>(0.0, 0.0, -1.0);
    let refr = refract(incident, normal, 1.0 / 1.52);
    let lens_mag = p * (-0.018 * (1.0 + hov * 0.45));
    let refract_px = refr.xy * (u.refraction_strength * 34.0 * (1.0 + hov * 0.22)) + lens_mag;

    // 3. 6-band spectral chromatic dispersion (concentrated strictly on high-curvature rim!).
    let disp_amp = u.dispersion * 10.5 * clamp(rim_curve, 0.0, 1.2) * (1.0 + hov * 0.25);
    let disp_dir = g2;
    let c0 = sample_live_scene(screen_px + refract_px - disp_dir * (disp_amp * 1.00), u.blur_amount); // red
    let c1 = sample_live_scene(screen_px + refract_px - disp_dir * (disp_amp * 0.55), u.blur_amount); // amber
    let c2 = sample_live_scene(screen_px + refract_px - disp_dir * (disp_amp * 0.10), u.blur_amount); // green
    let c3 = sample_live_scene(screen_px + refract_px + disp_dir * (disp_amp * 0.35), u.blur_amount); // cyan
    let c4 = sample_live_scene(screen_px + refract_px + disp_dir * (disp_amp * 0.80), u.blur_amount); // blue
    let c5 = sample_live_scene(screen_px + refract_px + disp_dir * (disp_amp * 1.20), u.blur_amount); // violet

    var glass = vec3<f32>(
        c0.r * 0.65 + c1.r * 0.35,
        c1.g * 0.20 + c2.g * 0.55 + c3.g * 0.25,
        c3.b * 0.22 + c4.b * 0.48 + c5.b * 0.30,
    );

    // Rich Liquid Glass vibrance boost so album hues glow like stained crystal inside dark frost.
    let luma = dot(glass, vec3<f32>(0.299, 0.587, 0.114));
    glass = mix(vec3<f32>(luma), glass, clamp(u.saturation, 1.0, 1.55));
    // Slight lifted optical clarity in the meniscus ring (classic iOS 26 bright glass rim!).
    glass *= mix(0.96, 1.26, clamp(rim_curve * 0.85, 0.0, 1.0));

    // Delicate smoked obsidian tint preserves WCAG AA white text legibility while letting art sing.
    let tint_a = clamp(u.tint_color.a, 0.18, 0.46) * (1.0 - hov * 0.08);
    glass = mix(glass * 0.78, u.tint_color.rgb, tint_a);

    // 4. Interactive cursor-tracking specular key-light (glides live across the glass!)
    let rel_mouse = scene.mouse_pos - (u.rect_origin + half_sz);
    let m_dist = length(rel_mouse);
    let has_mouse = select(0.0, 1.0, scene.mouse_pos.x > -500.0 && scene.mouse_pos.y > -500.0);
    let m_dir = normalize(rel_mouse / max(half_sz, vec2<f32>(1.0)));
    // Blend gentle upper-left daylight sun with pointer proximity light.
    let sun_dir = normalize(vec3<f32>(-0.32, -0.78, 0.54));
    let ptr_pull = clamp(1.0 - m_dist / 420.0, 0.0, 1.0) * has_mouse;
    let light_dir = normalize(mix(sun_dir, normalize(vec3<f32>(m_dir.x * 0.8, m_dir.y * 0.8 - 0.35, 0.62)), ptr_pull * 0.68));
    let half_vec = normalize(light_dir + vec3<f32>(0.0, 0.0, 1.0));

    // Schlick Fresnel reflection (glass R0 ≈ 0.04, spikes dramatically at grazing meniscus edge!).
    let cos_theta = clamp(dot(vec3<f32>(0.0, 0.0, 1.0), normal), 0.0, 1.0);
    let fresnel = 0.04 + 0.96 * pow(1.0 - cos_theta, 3.6);

    // Crisp dual specular highlights (key-light arc + opposite internal caustic bounce).
    let spec_key = pow(max(dot(normal, half_vec), 0.0), 22.0) * (0.58 + hov * 0.28);
    let opp_dir = normalize(vec3<f32>(-light_dir.x, -light_dir.y, 0.45));
    let spec_caustic = pow(max(dot(normal, opp_dir), 0.0), 14.0) * 0.24;

    // Soft glass sheen drifting subtly under the pointer.
    let ptr_local = scene.mouse_pos - screen_px;
    let ptr_spot = exp(-dot(ptr_local, ptr_local) / (2.0 * 115.0 * 115.0)) * ptr_pull * (0.09 + hov * 0.08);
    let local_y = in.local_px.y / max(u.rect_size.y, 1.0);
    let dome_sheen = pow(max(0.0, 1.0 - local_y * 2.1), 2.3) * 0.085;

    // Subtle dark internal thickness shadow right behind the meniscus makes glass feel 3D!
    let inner_thickness = smoothstep(0.0, 0.28, dist_in) * (1.0 - smoothstep(0.28, 0.92, dist_in)) * 0.08;
    glass *= (1.0 - inner_thickness);

    // Add Fresnel rim, caustic bounce, pointer sheen, and ultra-crisp 0.8px optical hairline glint.
    let prism_tint = mix(vec3<f32>(0.96, 0.98, 1.0), vec3<f32>(0.80, 0.90, 1.0), fresnel * 0.45);
    glass += prism_tint * ((spec_key + spec_caustic) * u.rim_intensity * clamp(rim_curve + 0.12, 0.0, 1.2));
    glass += vec3<f32>(0.95, 0.97, 1.0) * (fresnel * 0.26 * u.rim_intensity);
    glass += vec3<f32>(1.0) * (dome_sheen + ptr_spot);

    // Razor-thin directional hairline edge (brightest where catching light, invisible in shadow!).
    let hairline = smoothstep(-1.10, -0.22, d) * (1.0 - smoothstep(-0.14, 0.42, d));
    let dir_catch = clamp(dot(g2, light_dir.xy) * 0.65 + 0.35, 0.0, 1.0);
    let opp_catch = clamp(dot(g2, -light_dir.xy) * 0.55 + 0.15, 0.0, 1.0) * 0.48;
    glass += vec3<f32>(0.98, 0.99, 1.0) * (hairline * (dir_catch * 0.34 + opp_catch * 0.18 + 0.04) * u.rim_intensity);

    // Film micro-grain prevents 8-bit gradient banding.
    let grain = (hash12(in.pos.xy + fract(u.time * 0.12) * 16.0) - 0.5) * 0.008;
    glass = clamp(glass + vec3<f32>(grain), vec3<f32>(0.0), vec3<f32>(1.0));

    // Slightly more opaque on outer meniscus where total internal reflection occurs!
    let final_a = clamp(mix(0.68, 0.90, clamp(fresnel * 0.85, 0.0, 1.0)) + hov * 0.04, 0.0, 0.94);
    return vec4<f32>(glass, alpha_mask * final_a);
}
