// Direct WGSL port of `leefanv/liqui-design` (`packages/glass/src/LiquiGlass.tsx` + `filterRegistry.ts`):
// - Exact superellipse squircle SDF (|x|^4 + |y|^4 = r^4) for cards/modals, exact circular SDF for capsules
// - Physical slab height function h(t) = (1 - (1 - t)^4)^0.25 (T = 0.6, n = 1.5)
// - Snell's law optical refraction + subtle prism dispersion at high-slope rim
// - Cubic material tone compression (`toneLift` / `toneRoll`) keeping white/dark text ultra-legible
// - Exact dual-arc directional rim lighting (1px crisp highlight + 4px tight inner glow + flank edge-shade!)
// - Adaptive Dark & Light tokens matching `liqui-design/packages/glass/src/tokens.ts`

struct GlassSurfaceUniforms {
    screen_size: vec2<f32>,
    rect_origin: vec2<f32>,
    rect_size: vec2<f32>,
    corner_radius: f32,
    blur_amount: f32,
    tint_color: vec4<f32>,
    accent_color: vec4<f32>, // .a = is_light
    refraction_strength: f32,
    dispersion: f32,
    rim_intensity: f32,
    bevel_px: f32,
    has_texture: f32,
    saturation: f32,         // interior alpha floor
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

struct SurfaceField {
    sd: f32,
    n: vec2<f32>,
};

// Exact `surfaceField` from `leefanv/liqui-design`:
// Circular exact SDF for capsules/pills; superellipse |x|^4 + |y|^4 = r^4 for squircle panels.
fn surface_field(p: vec2<f32>, half_sz: vec2<f32>, r: f32) -> SurfaceField {
    let rad = min(r, min(half_sz.x, half_sz.y));
    let b = half_sz - vec2<f32>(rad);
    let q = abs(p) - b;
    let is_pill = rad >= min(half_sz.x, half_sz.y) * 0.90;
    var out: SurfaceField;
    let s = sign(p);

    if (q.x > 0.0 && q.y > 0.0) {
        if (is_pill) {
            let len = max(length(q), 1e-4);
            out.sd = len - rad;
            out.n = (s * q) / len;
        } else {
            let x3 = q.x * q.x * q.x;
            let y3 = q.y * q.y * q.y;
            let q4 = pow(max(q.x * x3 + q.y * y3, 1e-8), 0.25);
            let len = max(length(vec2<f32>(x3, y3)), 1e-4);
            out.sd = ((q4 - rad) * q4 * q4 * q4) / len;
            out.n = (s * vec2<f32>(x3, y3)) / len;
        }
    } else {
        let o = max(q, vec2<f32>(0.0));
        out.sd = length(o) + min(max(q.x, q.y), 0.0) - rad;
        if (q.x > q.y) {
            out.n = vec2<f32>(s.x, 0.0);
        } else {
            out.n = vec2<f32>(0.0, s.y);
        }
    }
    return out;
}

// Physical squircle slab profile h(t) = (1 - (1 - t)^4)^0.25 from `leefanv/liqui-design`
fn slab_height(t: f32) -> f32 {
    let inv = clamp(1.0 - t, 0.0, 1.0);
    return pow(max(1.0 - inv * inv * inv * inv, 0.0), 0.25);
}

// `filterRegistry.ts` cubic tone compression: lifts darkest shadows, rolls off bright whites,
// keeping midtones crisp so foreground labels ALWAYS survive over bright/dark art!
fn tone_compress(c: vec3<f32>, lift: f32, roll: f32) -> vec3<f32> {
    let v = clamp(c, vec3<f32>(0.0), vec3<f32>(1.0));
    let inv = vec3<f32>(1.0) - v;
    let lifted = v + lift * (inv * inv * inv);
    return clamp(lifted - roll * (lifted * lifted * lifted), vec3<f32>(0.0), vec3<f32>(1.0));
}

fn sample_backdrop_tex(uv: vec2<f32>, is_light: bool) -> vec3<f32> {
    let cuv = clamp(uv, vec2<f32>(0.005), vec2<f32>(0.995));
    if (u.has_texture < 0.5) {
        if (is_light) {
            return mix(vec3<f32>(0.88, 0.91, 0.96), vec3<f32>(0.96, 0.97, 0.99), 1.0 - cuv.y);
        }
        return mix(vec3<f32>(0.045, 0.060, 0.098), vec3<f32>(0.088, 0.115, 0.185), 1.0 - cuv.y);
    }
    let m = textureSample(bg_blur_mid, bg_samp, cuv).rgb;
    let d = textureSample(bg_blur_deep, bg_samp, cuv).rgb;
    let art = mix(m, d, clamp(u.blur_amount, 0.35, 0.95));
    let luma = dot(art, vec3<f32>(0.299, 0.587, 0.114));
    let calm = mix(vec3<f32>(luma), art, 0.48);
    if (is_light) {
        return mix(vec3<f32>(0.90, 0.93, 0.97), clamp(calm, vec3<f32>(0.35), vec3<f32>(0.98)), 0.22);
    }
    let base_dark = mix(vec3<f32>(0.048, 0.062, 0.102), vec3<f32>(0.090, 0.118, 0.188), 1.0 - cuv.y);
    return mix(base_dark, clamp(calm * 0.46, vec3<f32>(0.0), vec3<f32>(0.28)), 0.34);
}

fn sample_scene(screen_px: vec2<f32>, is_light: bool) -> vec3<f32> {
    let uv = screen_px / max(u.screen_size, vec2<f32>(1.0));
    var base = sample_backdrop_tex(uv, is_light);

    let count = min(scene.tile_count, 32u);
    if (count > 0u) {
        var acc_col = vec3<f32>(0.0);
        var acc_w = 0.0;
        let feather = 34.0;
        for (var i = 0u; i < count; i = i + 1u) {
            let tile = scene.tiles[i];
            let half_t = tile.rect.zw * 0.5;
            let p_t = screen_px - (tile.rect.xy + half_t);
            let q = abs(p_t) - half_t + vec2<f32>(12.0);
            let d_t = min(max(q.x, q.y), 0.0) + length(max(q, vec2<f32>(0.0))) - 12.0;
            let w = 1.0 - smoothstep(-feather * 0.55, feather * 1.15, d_t);
            if (w > 0.004) {
                let tuv = clamp((screen_px - tile.rect.xy) / max(tile.rect.zw, vec2<f32>(1.0)), vec2<f32>(0.0), vec2<f32>(1.0));
                let c_top = mix(unpack_rgb(tile.corners.x), unpack_rgb(tile.corners.y), tuv.x);
                let c_bot = mix(unpack_rgb(tile.corners.z), unpack_rgb(tile.corners.w), tuv.x);
                let c_tile = mix(c_top, c_bot, tuv.y);
                let luma = dot(c_tile, vec3<f32>(0.299, 0.587, 0.114));
                let calm = mix(vec3<f32>(luma), c_tile, 0.88);
                let toned = select(calm * 0.68, mix(vec3<f32>(0.92), calm, 0.50), is_light);
                acc_col += toned * w;
                acc_w += w;
            }
        }
        if (acc_w > 0.001) {
            base = mix(base, acc_col / max(acc_w, 1.0), clamp(acc_w * select(0.76, 0.48, is_light), 0.0, 0.78));
        }
    }
    return base;
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4<f32> {
    let half_sz = u.rect_size * 0.5;
    let p = in.local_px - half_sz;
    let f = surface_field(p, half_sz, u.corner_radius);
    let d = f.sd;

    let alpha_mask = 1.0 - smoothstep(-0.7, 0.7, d);
    if (alpha_mask <= 0.001) {
        discard;
    }

    let is_light = u.accent_color.a >= 0.5;
    let hov = clamp(u.hover_t, 0.0, 1.0);
    let screen_px = u.rect_origin + in.local_px;

    // 1. Exact `liqui-design` slab optics along the bezel (`n = 1.5`, `T = 0.6`).
    let bezel = max(u.bevel_px, 16.0);
    let t_depth = clamp(-d / bezel, 0.0, 1.0); // 0 = outer edge, 1 = inner flat plate
    let eps = 0.015;
    let h = slab_height(t_depth);
    let dh = (slab_height(min(t_depth + eps, 1.0)) - slab_height(max(t_depth - eps, 0.0))) / (2.0 * eps);
    let slope = dh * 0.6;
    let theta_i = atan(abs(slope));
    let delta = theta_i - asin(sin(theta_i) / 1.5);
    let bend_mag = clamp(h * 0.6 * tan(delta) * 2.4, 0.0, 1.0);

    let refr_px = -f.n * (bend_mag * u.refraction_strength * (32.0 + hov * 6.0));
    let disp = u.dispersion * 5.2 * bend_mag;

    let cr = sample_scene(screen_px + refr_px - f.n * disp, is_light).r;
    let cg = sample_scene(screen_px + refr_px, is_light).g;
    let cb = sample_scene(screen_px + refr_px + f.n * disp, is_light).b;
    var glass = vec3<f32>(cr, cg, cb);

    // 2. Luminous `liqui-design` crystal tone compression — vivid refracted bevel, calm crisp center!
    let center_calm = smoothstep(0.0, 1.0, t_depth);
    if (is_light) {
        glass = tone_compress(glass, 0.16, 0.05);
        glass = mix(glass, vec3<f32>(0.99, 0.995, 1.0), mix(0.28, 0.54, center_calm));
    } else {
        glass = tone_compress(glass, 0.07, 0.16);
        // Edge bends vivid cover colors; interior stays cool smoked-crystal for sharp white text
        glass = mix(glass, vec3<f32>(0.155, 0.175, 0.235), mix(0.18, 0.46, center_calm));
    }
    // Subtle caustic edge glint amplifying light right where the slab curves over artwork
    glass += vec3<f32>(1.0) * (bend_mag * (1.0 - center_calm) * select(0.12, 0.20, is_light));

    // 3. Exact `liqui-design` dual-arc directional rim lighting + crisp 1px highlight + 4px inner glow!
    let angle = acos(clamp(abs(f.n.y), 0.0, 1.0));
    let light_spread = 1.08;
    let diffuse_spread = light_spread * 0.65;
    let arc_hi = clamp(1.0 - angle / light_spread, 0.0, 1.0);
    let arc_glow = clamp(1.0 - angle / diffuse_spread, 0.0, 1.0);
    let flank_shade = clamp((angle - 0.85) / 0.72, 0.0, 1.0);

    let dist_edge = -d;
    let line_1px = 1.0 - smoothstep(0.35, 1.25, dist_edge);
    let glow_4px = (1.0 - smoothstep(0.5, 4.4, dist_edge)) * 0.62;

    let top_bias = select(0.52, 1.0, f.n.y <= 0.0);
    let hi_strength = arc_hi * top_bias * u.rim_intensity;
    let glow_strength = arc_glow * top_bias * u.rim_intensity;

    if (is_light) {
        glass += vec3<f32>(1.0) * (line_1px * hi_strength * 0.92 + glow_4px * glow_strength * 0.36);
        glass = mix(glass, vec3<f32>(0.22, 0.26, 0.36), line_1px * (flank_shade * 0.20 + 0.08));
    } else {
        // Bright crisp crystal edge highlight + subtle glowing inner rim (true liquid glass pop!)
        glass += vec3<f32>(0.96, 0.98, 1.0) * (line_1px * hi_strength * 0.72 + glow_4px * glow_strength * 0.28);
        // Subtle 0.6px hairline all around so capsule never sinks into obsidian
        glass += vec3<f32>(0.88, 0.92, 1.0) * (line_1px * 0.14);
        glass = mix(glass, vec3<f32>(0.02, 0.025, 0.04), line_1px * flank_shade * 0.26);
    }

    // Crisp upper sheen across the top curve
    let uv_l = in.local_px / max(u.rect_size, vec2<f32>(1.0));
    let sheen = pow(max(0.0, 1.0 - uv_l.y * 2.1), 2.3) * (select(0.095, 0.16, is_light) + hov * 0.04);
    glass += vec3<f32>(1.0) * sheen;

    let base_a = clamp(u.saturation + hov * 0.02, 0.78, 0.92);
    return vec4<f32>(clamp(glass, vec3<f32>(0.0), vec3<f32>(1.0)), alpha_mask * base_a);
}
