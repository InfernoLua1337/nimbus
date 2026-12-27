// Adaptive Dark & Light Apple HIG / liquidglassdesign.com Liquid Glass shader.
// Actually samples `bg_blur_mid` + `bg_blur_deep` Kawase mipmaps blended with live `scene.tiles`!
// `u.accent_color.a >= 0.5` selects Light frosted pearl crystal; `< 0.5` selects Dark smoked crystal.

struct GlassSurfaceUniforms {
    screen_size: vec2<f32>,
    rect_origin: vec2<f32>,
    rect_size: vec2<f32>,
    corner_radius: f32,
    blur_amount: f32,
    tint_color: vec4<f32>,
    accent_color: vec4<f32>, // .a = is_light (0.0 dark / 1.0 light)
    refraction_strength: f32,
    dispersion: f32,
    rim_intensity: f32,
    bevel_px: f32,
    has_texture: f32,
    saturation: f32,         // interior frosted alpha floor (0.74..0.94)
    time: f32,
    hover_t: f32,
};

struct GlassLiveTile {
    rect: vec4<f32>,
    corners: vec4<u32>,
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
    return vec3<f32>(
        f32(c & 255u) / 255.0,
        f32((c >> 8u) & 255u) / 255.0,
        f32((c >> 16u) & 255u) / 255.0,
    );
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

fn sample_backdrop_tex(uv: vec2<f32>, is_light: bool) -> vec3<f32> {
    let cuv = clamp(uv, vec2<f32>(0.005), vec2<f32>(0.995));
    if (u.has_texture < 0.5) {
        if (is_light) {
            return mix(vec3<f32>(0.88, 0.91, 0.96), vec3<f32>(0.96, 0.97, 0.99), 1.0 - cuv.y);
        }
        return mix(vec3<f32>(0.055, 0.072, 0.112), vec3<f32>(0.095, 0.122, 0.190), 1.0 - cuv.y);
    }
    let m = textureSample(bg_blur_mid, bg_samp, cuv).rgb;
    let d = textureSample(bg_blur_deep, bg_samp, cuv).rgb;
    let art = mix(m, d, clamp(u.blur_amount, 0.35, 0.95));
    let luma = dot(art, vec3<f32>(0.299, 0.587, 0.114));
    let calm = mix(vec3<f32>(luma), art, 0.42);
    if (is_light) {
        return mix(vec3<f32>(0.92, 0.94, 0.98), clamp(calm, vec3<f32>(0.35), vec3<f32>(0.98)), 0.25);
    }
    let base_dark = mix(vec3<f32>(0.055, 0.070, 0.108), vec3<f32>(0.092, 0.116, 0.175), 1.0 - cuv.y);
    return mix(base_dark, clamp(calm * 0.48, vec3<f32>(0.0), vec3<f32>(0.30)), 0.32);
}

fn sample_live_scene(screen_px: vec2<f32>, is_light: bool) -> vec3<f32> {
    let uv = screen_px / max(u.screen_size, vec2<f32>(1.0));
    var base = sample_backdrop_tex(uv, is_light);

    let count = min(scene.tile_count, 32u);
    if (count == 0u) {
        return base;
    }
    var acc_col = vec3<f32>(0.0);
    var acc_w = 0.0;
    let feather = 38.0;
    for (var i = 0u; i < count; i = i + 1u) {
        let tile = scene.tiles[i];
        let half_t = tile.rect.zw * 0.5;
        let center_t = tile.rect.xy + half_t;
        let d_t = sd_rounded_box(screen_px - center_t, half_t, 12.0);
        let w = 1.0 - smoothstep(-feather * 0.5, feather * 1.1, d_t);
        if (w > 0.004) {
            let tuv = clamp((screen_px - tile.rect.xy) / max(tile.rect.zw, vec2<f32>(1.0)), vec2<f32>(0.0), vec2<f32>(1.0));
            let c_top = mix(unpack_rgb(tile.corners.x), unpack_rgb(tile.corners.y), tuv.x);
            let c_bot = mix(unpack_rgb(tile.corners.z), unpack_rgb(tile.corners.w), tuv.x);
            let c_tile = mix(c_top, c_bot, tuv.y);
            let luma = dot(c_tile, vec3<f32>(0.299, 0.587, 0.114));
            let calm = mix(vec3<f32>(luma), c_tile, 0.55);
            let toned = select(calm * 0.42, mix(vec3<f32>(0.92), calm, 0.32), is_light);
            acc_col += toned * w;
            acc_w += w;
        }
    }
    if (acc_w > 0.001) {
        let tile_col = acc_col / max(acc_w, 1.0);
        base = mix(base, tile_col, clamp(acc_w * select(0.45, 0.30, is_light), 0.0, 0.45));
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
    let d = sd_rounded_box(p, half_sz, u.corner_radius);

    let alpha_mask = 1.0 - smoothstep(-0.7, 0.7, d);
    if (alpha_mask <= 0.001) {
        discard;
    }

    let is_light = u.accent_color.a >= 0.5;
    let screen_px = u.rect_origin + in.local_px;
    let hov = clamp(u.hover_t, 0.0, 1.0);

    // Quadratic convex meniscus bevel profile.
    let bevel = max(u.bevel_px, 14.0);
    let dist_in = clamp(-d / bevel, 0.0, 1.0);
    let t = 1.0 - dist_in;
    let rim_strength = t * t;

    let g2 = sd_rounded_box_grad(p, half_sz, u.corner_radius);
    let n_xy = g2 * rim_strength * 0.60;
    let normal = normalize(vec3<f32>(n_xy.x, n_xy.y, sqrt(max(0.08, 1.0 - dot(n_xy, n_xy)))));

    // Subtle Snell refraction + delicate optical dispersion strictly along curved bevel.
    let refr = refract(vec3<f32>(0.0, 0.0, -1.0), normal, 1.0 / 1.46);
    let refr_px = refr.xy * (u.refraction_strength * 16.0);
    let disp = u.dispersion * 2.0 * rim_strength;
    let cr = sample_live_scene(screen_px + refr_px - g2 * disp, is_light).r;
    let cg = sample_live_scene(screen_px + refr_px, is_light).g;
    let cb = sample_live_scene(screen_px + refr_px + g2 * disp, is_light).b;
    var glass = vec3<f32>(cr, cg, cb);

    // Adaptive Dark/Light glass body tint.
    let body_tint = select(u.tint_color.rgb, vec3<f32>(0.975, 0.982, 0.996), is_light);
    let tint_amt = select(clamp(u.tint_color.a, 0.36, 0.66), 0.64, is_light);
    glass = mix(glass, body_tint, tint_amt);

    // Soft upper-left glare at ~330°.
    let uv_local = in.local_px / max(u.rect_size, vec2<f32>(1.0));
    let glare_p = vec2<f32>((uv_local.x - 0.25) * 0.85, uv_local.y * 1.45);
    let glare = exp(-dot(glare_p, glare_p) * 3.8) * (0.065 + hov * 0.025);
    glass += vec3<f32>(1.0) * glare;

    // Gentle cursor-aware studio specular.
    let sun_dir = normalize(vec3<f32>(-0.36, -0.84, 0.42));
    let rel_mouse = scene.mouse_pos - (u.rect_origin + half_sz);
    let has_mouse = select(0.0, 1.0, scene.mouse_pos.x > -500.0 && scene.mouse_pos.y > -500.0);
    let m_pull = clamp(1.0 - length(rel_mouse) / 520.0, 0.0, 1.0) * has_mouse * 0.16;
    let m_dir = normalize(vec3<f32>(rel_mouse.x / max(half_sz.x, 1.0) * 0.5, rel_mouse.y / max(half_sz.y, 1.0) * 0.5 - 0.3, 0.55));
    let light_dir = normalize(mix(sun_dir, m_dir, m_pull));
    let half_vec = normalize(light_dir + vec3<f32>(0.0, 0.0, 1.0));

    let fresnel = 0.04 + 0.96 * pow(1.0 - clamp(normal.z, 0.0, 1.0), 3.8);
    let spec_rim = pow(max(dot(normal, half_vec), 0.0), 20.0) * 0.18 * u.rim_intensity;
    glass += vec3<f32>(0.97, 0.985, 1.0) * (spec_rim * rim_strength + fresnel * select(0.11, 0.22, is_light) * u.rim_intensity);

    // Crisp hairline edge bevel: bright top specular arc + delicate bottom edge contrast.
    let edge_px = smoothstep(-1.35, -0.35, d) * (1.0 - smoothstep(-0.20, 0.45, d));
    let top_inset = clamp(-g2.y * 0.85 + 0.15, 0.0, 1.0);
    let bot_inset = clamp(g2.y * 0.72 - 0.10, 0.0, 1.0);
    if (is_light) {
        glass += vec3<f32>(1.0) * (edge_px * top_inset * 0.65);
        glass = mix(glass, vec3<f32>(0.55, 0.60, 0.72), edge_px * (bot_inset * 0.26 + 0.10));
    } else {
        let rim_alpha = (top_inset * 0.32 + bot_inset * 0.10 + 0.08) * u.rim_intensity;
        glass += vec3<f32>(0.96, 0.98, 1.0) * (edge_px * rim_alpha);
    }

    let grain = (hash12(in.pos.xy) - 0.5) * 0.006;
    glass = clamp(glass + vec3<f32>(grain), vec3<f32>(0.0), vec3<f32>(1.0));

    let final_a = clamp(mix(u.saturation, 0.95, fresnel * 0.40) + hov * 0.02, 0.76, 0.96);
    return vec4<f32>(glass, alpha_mask * final_a);
}
