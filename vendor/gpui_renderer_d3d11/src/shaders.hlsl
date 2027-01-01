cbuffer GlobalParams: register(b0) {
    float4 gamma_ratios;
    float2 global_viewport_size;
    float grayscale_enhanced_contrast;
    float subpixel_enhanced_contrast;
    uint is_bgr;
    float depth_scale;
    uint2 global_pad;
};

cbuffer BatchParams: register(b1) {
    uint batch_start_index;
    uint3 batch_pad;
};

cbuffer NimbusParams: register(b2) {
    float4 nb_accent_primary;    // rgb + mood_lens_alpha
    float4 nb_accent_secondary;  // rgb + time_warmth_alpha
    float4 nb_cover_tint;        // rgb + cover_tint_alpha
    float4 nb_wave_rect_uv;      // x, y, w, h in 0..1 UV (w <= 0 = off)
    float4 nb_flags;             // x=enabled, y=is_light, z=time, w=backdrop_alpha
    float4 nb_audio;             // x=bass, y=mid, z=like_pulse, w=is_playing
    float4 nb_optics;            // x=mouse_u, y=mouse_v, z=wave_intensity, w=glass_refraction
    float4 nb_blur;              // x=texel_u, y=texel_v, z=offset, w=glass_dispersion
    float4 nb_cover_tint_2;      // secondary cover palette rgb + alpha
    float4 nb_cover_tint_3;      // tertiary/glow cover palette rgb + alpha
    float4 nb_cover_grid[16];    // 4x4 row-major cover RGB grid; nb_cover_grid[0].w = blend weight (0..1)
};

cbuffer LavaParams: register(b3) {
    float4 lv_liquid_top;        // rgb + enabled
    float4 lv_liquid_bot;        // rgb + is_light
    float4 lv_wax_hot;           // rgb + base time_secs
    float4 lv_wax_cool;          // rgb + convection phase
    float4 lv_bulb_glow;         // rgb + play_mix
    float4 lv_audio;             // x=sub, y=kick, z=mid, w=high
    float4 lv_motion;            // x=energy_rms, y=buoyancy, z=mid_phase, w=high_phase
};

cbuffer CoverUvParams: register(b4) {
    float4 cov_transform;        // x=scale (>=1.0), y=offset_u, z=offset_v, w=enabled (0/1)
    float4 cov_rect;             // x=origin_x, y=origin_y, z=width, w=height (scaled device px)
    float4 cov_clip;             // x=origin_x, y=origin_y, z=width, w=height of panel SDF clip
    float4 cov_clip_params;      // x=radius_px, y=clip_enabled (0/1), z=0, w=0
};

cbuffer RecapParams: register(b5) {
    float4 rc_bg_a;              // rgb + enabled (0/1)
    float4 rc_bg_b;              // rgb + slide_idx
    float4 rc_accent;            // rgb + time_secs
    float4 rc_accent2;           // rgb + audio_energy
    float4 rc_motion;            // x=slide_t, y=photo_blend, z=is_playing, w=grain_strength
};

Texture2D<float4> t_sprite: register(t0);
Texture2D<float4> t_glass_blur: register(t4);
Texture2D<float4> t_glass_sharp: register(t5);
SamplerState s_sprite: register(s0);

struct SubpixelSpriteFragmentOutput {
    float4 foreground : SV_Target0;
    float4 alpha : SV_Target1;
};

struct Bounds {
    float2 origin;
    float2 size;
};

struct Corners {
    float top_left;
    float top_right;
    float bottom_right;
    float bottom_left;
};

struct Edges {
    float top;
    float right;
    float bottom;
    float left;
};

struct Hsla {
    float h;
    float s;
    float l;
    float a;
};

struct LinearColorStop {
    Hsla color;
    float percentage;
};

struct Background {
    // 0u is Solid
    // 1u is LinearGradient
    // 2u is PatternSlash
    uint tag;
    // 0u is sRGB color
    // 1u is Oklab color
    uint color_space;
    Hsla solid;
    float gradient_angle_or_pattern_height;
    LinearColorStop colors[2];
    uint pad;
};

struct PreparedBackground {
    nointerpolation float4 color0: COLOR1;
    nointerpolation float4 color1: COLOR2;
    nointerpolation uint tag: TEXCOORD2;
};

struct AtlasTextureId {
    uint index;
    uint kind;
};

struct AtlasBounds {
    int2 origin;
    int2 size;
};

struct AtlasTile {
    AtlasTextureId texture_id;
    uint tile_id;
    uint padding;
    AtlasBounds bounds;
};

struct TransformationMatrix {
    float2x2 rotation_scale;
    float2 translation;
};

static const float M_PI_F = 3.141592653f;
static const float3 GRAYSCALE_FACTORS = float3(0.2126f, 0.7152f, 0.0722f);

static const uint SIMPLE_PRIMITIVE_FLAG = 1u << 31;

float4 to_device_position_impl(float2 position) {
    float2 device_position = position / global_viewport_size * float2(2.0, -2.0) + float2(-1.0, 1.0);
    return float4(device_position, 0., 1.);
}

float4 to_device_position(float2 unit_vertex, Bounds bounds) {
    float2 position = unit_vertex * bounds.size + bounds.origin;
    return to_device_position_impl(position);
}

float quad_depth(uint quad_id) {
    return saturate(float(quad_id + 1u) * depth_scale);
}

static const float4 CULLED_POSITION = float4(0.0, 0.0, 0.0, 1.0);

float4 distance_from_clip_rect_impl(float2 position, Bounds clip_bounds) {
    float2 tl = position - clip_bounds.origin;
    float2 br = clip_bounds.origin + clip_bounds.size - position;
    return float4(tl.x, br.x, tl.y, br.y);
}

float4 distance_from_clip_rect_transformed(float2 unit_vertex, Bounds bounds, Bounds clip_bounds, TransformationMatrix transformation) {
    float2 position = unit_vertex * bounds.size + bounds.origin;
    float2 transformed = mul(position, transformation.rotation_scale) + transformation.translation;
    return distance_from_clip_rect_impl(transformed, clip_bounds);
}

struct ClippedVertex {
    float2 position;
    // The corner as a fraction of the original bounds.
    float2 unit_vertex;
};

ClippedVertex clip_to_mask(float2 unit_vertex, Bounds bounds, Bounds mask) {
    float2 origin = max(bounds.origin, mask.origin);
    float2 corner = min(bounds.origin + bounds.size, mask.origin + mask.size);
    float2 size = max(corner - origin, float2(0.0, 0.0));

    ClippedVertex result;
    result.position = origin + unit_vertex * size;
    result.unit_vertex = (result.position - bounds.origin) / bounds.size;
    return result;
}

// Convert linear RGB to sRGB
float3 linear_to_srgb(float3 color) {
    return pow(color, float3(1.0 / 2.2, 1.0 / 2.2, 1.0 / 2.2));
}

// Convert sRGB to linear RGB
float3 srgb_to_linear(float3 color) {
    return pow(color, float3(2.2, 2.2, 2.2));
}

/// Hsla to sRGB conversion.
float4 hsla_to_rgba(Hsla hsla) {
    float h = hsla.h * 6.0; // Now, it's an angle but scaled in [0, 6) range
    float s = hsla.s;
    float l = hsla.l;
    float a = hsla.a;

    float c = (1.0 - abs(2.0 * l - 1.0)) * s;
    float x = c * (1.0 - abs(fmod(h, 2.0) - 1.0));
    float m = l - c / 2.0;

    float r = 0.0;
    float g = 0.0;
    float b = 0.0;

    if (h >= 0.0 && h < 1.0) {
        r = c;
        g = x;
        b = 0.0;
    } else if (h >= 1.0 && h < 2.0) {
        r = x;
        g = c;
        b = 0.0;
    } else if (h >= 2.0 && h < 3.0) {
        r = 0.0;
        g = c;
        b = x;
    } else if (h >= 3.0 && h < 4.0) {
        r = 0.0;
        g = x;
        b = c;
    } else if (h >= 4.0 && h < 5.0) {
        r = x;
        g = 0.0;
        b = c;
    } else {
        r = c;
        g = 0.0;
        b = x;
    }

    float4 rgba;
    rgba.x = (r + m);
    rgba.y = (g + m);
    rgba.z = (b + m);
    rgba.w = a;
    return rgba;
}

// Converts a sRGB color to the Oklab color space.
// Reference: https://bottosson.github.io/posts/oklab/#converting-from-linear-srgb-to-oklab
float4 srgb_to_oklab(float4 color) {
    // Convert non-linear sRGB to linear sRGB
    color = float4(srgb_to_linear(color.rgb), color.a);

    float l = 0.4122214708 * color.r + 0.5363325363 * color.g + 0.0514459929 * color.b;
    float m = 0.2119034982 * color.r + 0.6806995451 * color.g + 0.1073969566 * color.b;
    float s = 0.0883024619 * color.r + 0.2817188376 * color.g + 0.6299787005 * color.b;

    float l_ = pow(l, 1.0/3.0);
    float m_ = pow(m, 1.0/3.0);
    float s_ = pow(s, 1.0/3.0);

    return float4(
        0.2104542553 * l_ + 0.7936177850 * m_ - 0.0040720468 * s_,
        1.9779984951 * l_ - 2.4285922050 * m_ + 0.4505937099 * s_,
        0.0259040371 * l_ + 0.7827717662 * m_ - 0.8086757660 * s_,
        color.a
    );
}

// Converts an Oklab color to the sRGB color space.
float4 oklab_to_srgb(float4 color) {
    float l_ = color.r + 0.3963377774 * color.g + 0.2158037573 * color.b;
    float m_ = color.r - 0.1055613458 * color.g - 0.0638541728 * color.b;
    float s_ = color.r - 0.0894841775 * color.g - 1.2914855480 * color.b;

    float l = l_ * l_ * l_;
    float m = m_ * m_ * m_;
    float s = s_ * s_ * s_;

    float3 linear_rgb = float3(
        4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s,
        -1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s,
        -0.0041960863 * l - 0.7034186147 * m + 1.7076147010 * s
    );

    // Convert linear sRGB to non-linear sRGB
    return float4(linear_to_srgb(linear_rgb), color.a);
}

float4 over(float4 below, float4 above) {
    float alpha = above.a + below.a * (1.0 - above.a);
    float3 premultiplied = above.rgb * above.a + below.rgb * below.a * (1.0 - above.a);
    return float4(premultiplied / (alpha == 0.0 ? 1.0 : alpha), alpha);
}

float2 to_tile_position(float2 unit_vertex, AtlasTile tile) {
    float2 atlas_size;
    t_sprite.GetDimensions(atlas_size.x, atlas_size.y);
    return (float2(tile.bounds.origin) + unit_vertex * float2(tile.bounds.size)) / atlas_size;
}

// Selects corner radius based on quadrant.
float pick_corner_radius(float2 center_to_point, Corners corner_radii) {
    if (center_to_point.x < 0.) {
        if (center_to_point.y < 0.) {
            return corner_radii.top_left;
        } else {
            return corner_radii.bottom_left;
        }
    } else {
        if (center_to_point.y < 0.) {
            return corner_radii.top_right;
        } else {
            return corner_radii.bottom_right;
        }
    }
}

float4 to_device_position_transformed(float2 unit_vertex, Bounds bounds,
                                      TransformationMatrix transformation) {
    float2 position = unit_vertex * bounds.size + bounds.origin;
    float2 transformed = mul(position, transformation.rotation_scale) + transformation.translation;
    float2 device_position = transformed / global_viewport_size * float2(2.0, -2.0) + float2(-1.0, 1.0);
    return float4(device_position, 0.0, 1.0);
}

// Implementation of quad signed distance field
float quad_sdf_impl(float2 corner_center_to_point, float corner_radius) {
    if (corner_radius == 0.0) {
        // Fast path for unrounded corners
        return max(corner_center_to_point.x, corner_center_to_point.y);
    } else {
        // Signed distance of the point from a quad that is inset by corner_radius
        // It is negative inside this quad, and positive outside
        float signed_distance_to_inset_quad =
            // 0 inside the inset quad, and positive outside
            length(max(float2(0.0, 0.0), corner_center_to_point)) +
            // 0 outside the inset quad, and negative inside
            min(0.0, max(corner_center_to_point.x, corner_center_to_point.y));

        return signed_distance_to_inset_quad - corner_radius;
    }
}

float quad_sdf(float2 pt, Bounds bounds, Corners corner_radii) {
    float2 half_size = bounds.size / 2.;
    float2 center = bounds.origin + half_size;
    float2 center_to_point = pt - center;
    float corner_radius = pick_corner_radius(center_to_point, corner_radii);
    float2 corner_to_point = abs(center_to_point) - half_size;
    float2 corner_center_to_point = corner_to_point + corner_radius;
    return quad_sdf_impl(corner_center_to_point, corner_radius);
}

PreparedBackground prepare_background(Background background) {
    PreparedBackground output;
    output.tag = background.tag;
    output.color1 = float4(0.0, 0.0, 0.0, 0.0);

    if (background.tag == 1) {
        output.color0 = hsla_to_rgba(background.colors[0].color);
        output.color1 = hsla_to_rgba(background.colors[1].color);
        // Interpolating in Oklab means converting the endpoints once rather
        // than at every stop evaluation.
        if (background.color_space == 1) {
            output.color0 = srgb_to_oklab(output.color0);
            output.color1 = srgb_to_oklab(output.color1);
        }
    } else {
        output.color0 = hsla_to_rgba(background.solid);
    }

    return output;
}

// Ordered (Bayer 4x4) dither threshold, remapped to [-1, +1].
float dither_offset(float2 position) {
    uint2 cell = uint2(position) & 3u;
    uint z = cell.x ^ cell.y;
    uint threshold = ((z & 1u) << 3)
        | ((cell.y & 1u) << 2)
        | (z & 2u)
        | ((cell.y & 2u) >> 1);
    return (float(threshold) + 0.5) * (1.0 / 8.0) - 1.0;
}

float4 background_color(PreparedBackground prepared, Background background, Bounds bounds,
                        float2 position) {
    float4 color = prepared.color0;
    if (prepared.tag == 0u) {
        return color;
    }

    switch (prepared.tag) {
        case 1: {
            // -90 degrees to match the CSS gradient angle.
            float radians = (fmod(background.gradient_angle_or_pattern_height, 360.0) - 90.0)
                * (M_PI_F / 180.0);
            float2 direction = float2(cos(radians), sin(radians));

            // Expand the short side to be the same as the long side
            if (bounds.size.x > bounds.size.y) {
                direction.y *= bounds.size.y / bounds.size.x;
            } else {
                direction.x *= bounds.size.x / bounds.size.y;
            }

            float extent = abs(direction.x) > abs(direction.y)
                ? bounds.size.x
                : bounds.size.y;
            float direction_length = length(direction);
            float span = background.colors[1].percentage - background.colors[0].percentage;
            // The half-extent term is exactly half of `extent`, so the
            // position-independent part reduces to this.
            float offset = 0.5 - background.colors[0].percentage;

            // t = dot(position - center, gradient.xy) + gradient.z
            float3 gradient = float3(0.0, 0.0, 0.0);
            if (direction_length != 0.0 && extent != 0.0) {
                if (span == 0.0) {
                    const float STEP = 1e30;
                    gradient = float3(direction / (direction_length * extent) * STEP, offset * STEP);
                } else {
                    gradient = float3(direction / (direction_length * extent * span), offset / span);
                }
            }
            float2 center = bounds.origin + bounds.size * 0.5;
            float t = saturate(dot(position - center, gradient.xy) + gradient.z);
            color = lerp(prepared.color0, prepared.color1, t);
            if (background.color_space == 1) {
                color = oklab_to_srgb(color);
            }

            // Dither to reduce banding in gradients (especially dark/alpha).
            float dither = dither_offset(position);
            color.rgb += dither * 1.0 / 255.0;
            color.a   += dither * 1.5 / 255.0;
            break;
        }
        case 2: {
            float pattern_height_encoded = background.gradient_angle_or_pattern_height;
            float pattern_width = (pattern_height_encoded / 65535.0) / 255.0;
            float pattern_interval = fmod(pattern_height_encoded, 65535.0) / 255.0;
            float pattern_height = pattern_width + pattern_interval;
            // Only the rotated x coordinate is used, and a row-vector multiply
            // by the rotation reduces it to dot(v, float2(cos a, sin a)).
            float stripe_angle = M_PI_F / 4.0;
            float2 stripe_direction = float2(cos(stripe_angle), sin(stripe_angle));
            float pattern_period = pattern_height * sin(stripe_angle);
            float threshold = pattern_period * (pattern_width / pattern_height) / 2.0;
            float pattern = fmod(dot(position - bounds.origin, stripe_direction), pattern_period);
            float distance = min(pattern, pattern_period - pattern) - threshold;
            color.a *= saturate(0.5 - distance);
            break;
        }
        case 3: {
            // checkerboard
            float cell_size = background.gradient_angle_or_pattern_height;
            float2 relative_position = position - bounds.origin;
            float x_index = floor(relative_position.x / cell_size);
            float y_index = floor(relative_position.y / cell_size);
            color.a *= saturate((x_index + y_index) % 2.0);
            break;
        }
    }

    return color;
}

// Returns the dash velocity of a corner given the dash velocity of the two
// sides, by returning the slower velocity (larger dashes).
//
// Since 0 is used for dash velocity when the border width is 0 (instead of
// +inf), this returns the other dash velocity in that case.
//
// An alternative to this might be to appropriately interpolate the dash
// velocity around the corner, but that seems overcomplicated.
float corner_dash_velocity(float dv1, float dv2) {
    if (dv1 == 0.0) {
        return dv2;
    } else if (dv2 == 0.0) {
        return dv1;
    } else {
        return min(dv1, dv2);
    }
}

// Returns alpha used to render antialiased dashes.
// `t` is within the dash when `fmod(t, period) < length`.
float dash_alpha(
    float t, float period, float length, float dash_velocity,
    float antialias_threshold
) {
    float half_period = period / 2.0;
    float half_length = length / 2.0;
    // Value in [-half_period, half_period]
    // The dash is in [-half_length, half_length]
    float centered = fmod(t + half_period - half_length, period) - half_period;
    // Signed distance for the dash, negative values are inside the dash
    float signed_distance = abs(centered) - half_length;
    // Antialiased alpha based on the signed distance
    return saturate(antialias_threshold - signed_distance / dash_velocity);
}

// This approximates distance to the nearest point to a quarter ellipse in a way
// that is sufficient for anti-aliasing when the ellipse is not very eccentric.
// The components of `point` are expected to be positive.
//
// Negative on the outside and positive on the inside.
float quarter_ellipse_sdf(float2 pt, float2 radii) {
    // Scale the space to treat the ellipse like a unit circle
    float2 circle_vec = pt / radii;
    float unit_circle_sdf = length(circle_vec) - 1.0;
    // Approximate up-scaling of the length by using the average of the radii.
    //
    // TODO: A better solution would be to use the gradient of the implicit
    // function for an ellipse to approximate a scaling factor.
    return unit_circle_sdf * (radii.x + radii.y) * -0.5;
}

/*
**
**              Quads
**
*/

struct Quad {
    uint order;
    uint border_style;
    Bounds bounds;
    Bounds content_mask;
    Background background;
    Hsla border_color;
    Corners corner_radii;
    Edges border_widths;
};

bool has_rounded_corners(Corners corner_radii) {
    return corner_radii.top_left != 0.0
        || corner_radii.top_right != 0.0
        || corner_radii.bottom_right != 0.0
        || corner_radii.bottom_left != 0.0;
}

bool has_border(Edges border_widths) {
    return border_widths.top != 0.0
        || border_widths.right != 0.0
        || border_widths.bottom != 0.0
        || border_widths.left != 0.0;
}

bool is_shaped(Quad quad) {
    return has_rounded_corners(quad.corner_radii) || has_border(quad.border_widths);
}

struct QuadFragmentInput {
    nointerpolation uint quad_id: TEXCOORD0;
    float4 position: SV_Position;
    nointerpolation float4 border_color: COLOR0;
    PreparedBackground background;
};

// Opaque rectangles are drawn by the opaque pass instead of the quad pass.
bool is_opaque_rectangle(Quad quad) {
    return quad.background.tag == 0u
        && quad.background.solid.a >= 1.0
        && !has_rounded_corners(quad.corner_radii)
        && !has_border(quad.border_widths);
}

StructuredBuffer<Quad> quads: register(t1);

QuadFragmentInput quad_vertex(uint vertex_id: SV_VertexID, uint instance_id: SV_InstanceID) {
    uint quad_id = batch_start_index + instance_id;
    Quad quad = quads[quad_id];

    if (is_opaque_rectangle(quad)) {
        QuadFragmentInput culled = (QuadFragmentInput)0;
        culled.position = CULLED_POSITION;
        return culled;
    }

    float2 unit_vertex = float2(float(vertex_id & 1u), 0.5 * float(vertex_id & 2u));
    ClippedVertex vertex = clip_to_mask(unit_vertex, quad.bounds, quad.content_mask);
    float4 device_position = to_device_position_impl(vertex.position);

    float4 border_color = hsla_to_rgba(quad.border_color);

    QuadFragmentInput output;
    output.position = device_position;
    output.position.z = quad_depth(quad_id);
    output.border_color = border_color;
    PreparedBackground prepared_bg = prepare_background(quad.background);
    // GPUI 0.3.0's `Window::insert_quad` splits rounded quads into 1 unrounded interior quad
    // (corner_radii = 0, border_widths = 0) plus 4 outer corner/edge strips. Keep the interior
    // quad off the SIMPLE_PRIMITIVE_FLAG fast-path so `quad_fragment` runs the full lava shader.
    bool is_lava_sentinel =
        lv_liquid_top.a > 0.5 &&
        quad.background.tag == 0u &&
        quad.bounds.size.x >= 180.0 &&
        quad.bounds.size.y >= 120.0 &&
        prepared_bg.color0.a > 0.001 &&
        prepared_bg.color0.a < 0.012 &&
        prepared_bg.color0.r < 0.04 &&
        prepared_bg.color0.g > 0.96 &&
        prepared_bg.color0.b < 0.04;
    bool is_recap_sentinel =
        rc_bg_a.a > 0.5 &&
        quad.background.tag == 0u &&
        quad.bounds.size.x >= 240.0 &&
        quad.bounds.size.y >= 320.0 &&
        prepared_bg.color0.a > 0.001 &&
        prepared_bg.color0.a < 0.012 &&
        prepared_bg.color0.r < 0.04 &&
        prepared_bg.color0.g > 0.94 &&
        prepared_bg.color0.b > 0.94;
    bool simple = !is_shaped(quad) && quad.background.tag == 0u && !is_lava_sentinel && !is_recap_sentinel;
    output.quad_id = quad_id | (simple ? SIMPLE_PRIMITIVE_FLAG : 0u);
    output.background = prepared_bg;
    return output;
}

float lava_hash12(float2 p) {
    float3 p3 = frac(float3(p.xyx) * 0.1031);
    p3 += dot(p3, p3.yzx + 33.33);
    return frac((p3.x + p3.y) * p3.z);
}

// Compact C2 Wyvill metaball contribution with exact analytic gradient for 2.5D/3D normal lighting.
void lava_eval_blob(float2 p, float2 center, float rx, float ry, float wt,
                    inout float f, inout float2 grad) {
    float2 inv_r = float2(1.0 / max(rx, 0.04), 1.0 / max(ry, 0.04));
    float2 nd = (p - center) * inv_r;
    float d2 = dot(nd, nd);
    if (d2 < 4.0) {
        float s = 1.0 - d2 * 0.25;
        float s2 = s * s;
        f += wt * s2 * s;
        grad += (-1.5 * wt * s2) * (nd * inv_r);
    }
}

float3 shade_lava_wax(float f, float2 grad, float2 uv, float t_iso,
                      float bulb_boost, float warm_shift, float core_pulse,
                      float mid_glow, float high_rim, float high_ph, float depth_back) {
    // 2.5D volumetric normal from exact scalar-field gradient (+Y points down toward the bottom lamp).
    float n_scale = lerp(0.18, 0.14, depth_back);
    float3 N = normalize(float3(-grad.x * n_scale, -grad.y * n_scale, 0.80));

    float thick = saturate((f - t_iso) / 0.86);
    float inner = pow(max(thick, 0.0), 0.62);

    float dist_from_bot = max(1.0 - uv.y, 0.0);
    float lamp_x = (uv.x - 0.5) * 1.15;
    float lamp_cone_w = exp(-lamp_x * lamp_x * (0.95 + dist_from_bot * 1.15));
    float lamp_prox = exp(-dist_from_bot * 2.45) * (0.58 + 0.42 * lamp_cone_w);

    float bottom_facing = saturate(dot(N, normalize(float3(0.0, 0.90, 0.30))));
    float heat = saturate(
        lamp_prox * (0.64 + 0.50 * bottom_facing) * bulb_boost
        + warm_shift * 0.22
        + inner * 0.34 * core_pulse
        - saturate(1.0 - uv.y * 1.12) * 0.24
    );

    // Subsurface molten wax ramp: cooler deep upper wax -> luminous inner core & heated lower belly.
    float3 wax = lerp(lv_wax_cool.rgb, lv_wax_hot.rgb, heat);

    // Controlled translucent internal bulb glow + subtle MID inner-core warmth (vocals/snare/synths).
    float sss = (0.28 + 0.72 * inner * core_pulse) * (0.24 + 0.76 * lamp_prox) * bulb_boost;
    wax += lv_bulb_glow.rgb * (sss * 0.24);
    float mid_core = pow(max(inner, 0.0), 1.35) * mid_glow;
    float3 core_col = lerp(lv_wax_hot.rgb, lv_bulb_glow.rgb, 0.62);
    wax += core_col * (mid_core * lerp(0.26, 0.16, depth_back));

    // Heavy glass-like Fresnel rim darkening for crisp tangible wax mass (never flat/paper-like).
    float rim = pow(max(1.0 - saturate(N.z), 0.0), 2.15);
    float3 rim_shadow = lv_wax_cool.rgb * 0.34 + lv_liquid_top.rgb * 0.16;
    wax = lerp(wax, rim_shadow, rim * 0.52);

    // Glowing caustic crescent along the lower edge facing the heating lamp.
    float bottom_rim = rim * pow(max(bottom_facing, 0.0), 1.65) * (0.30 + 0.70 * lamp_prox) * bulb_boost;
    wax += lerp(lv_wax_hot.rgb, lv_bulb_glow.rgb, 0.45) * (bottom_rim * 0.34);

    // HIGH (2500-9000 Hz, hats/claps): gentle shimmering Fresnel rim-light along upper/side edges.
    float top_side_mask = saturate(0.62 - N.y * 0.80);
    float rim_shimmer = 0.78 + 0.22 * sin(uv.x * 16.0 - uv.y * 11.0 + high_ph * 4.5);
    float hi_edge = pow(max(1.0 - saturate(N.z), 0.0), 1.85) * top_side_mask * high_rim * rim_shimmer;
    float3 hi_col = lerp(lerp(lv_wax_hot.rgb, lv_bulb_glow.rgb, 0.45), float3(1.0, 1.0, 1.0), 0.46);
    wax += hi_col * (hi_edge * lerp(0.48, 0.28, depth_back));

    // Subtle neutral glossy specular highlight on the curved upper wax surface (no blue cast on silver).
    float3 L_spec = normalize(float3(-0.34, -0.72, 0.60));
    float3 H_spec = normalize(L_spec + float3(0.0, 0.0, 1.0));
    float spec = pow(max(dot(N, H_spec), 0.0), 28.0) * (1.0 - rim * 0.4);
    wax += float3(0.98, 0.98, 0.98) * (spec * (0.14 + high_rim * 0.10) * (1.0 - depth_back * 0.55));

    // Distant background wax sits deeper in the liquid with soft optical absorption.
    if (depth_back > 0.01) {
        float3 liq_tint = lerp(lv_liquid_top.rgb, lv_liquid_bot.rgb, uv.y);
        wax = lerp(wax, liq_tint * 1.20, depth_back * 0.24);
    }
    return wax;
}

float4 render_nimbus_lava(float2 the_point, float2 size, float2 frag_pos, float outer_sdf, float aa_thresh) {
    float2 uv = clamp(the_point / max(size, float2(1.0, 1.0)), 0.0, 1.0);
    float aspect = clamp(size.x / max(size.y, 1.0), 1.15, 6.0);
    float2 p = float2((uv.x - 0.5) * aspect, uv.y);

    float t = lv_wax_hot.a;
    float cp = lv_wax_cool.a;
    float sub = saturate(lv_audio.x);
    float kick = saturate(lv_audio.y);
    float mid = saturate(lv_audio.z);
    float high = saturate(lv_audio.w);
    float rms = saturate(lv_motion.x);
    float buoy = lv_motion.y;
    float mid_ph = lv_motion.z;
    float high_ph = lv_motion.w;
    float play_mix = saturate(lv_bulb_glow.a);

    // Calm, heavy molten-wax per-band reaction (~45–50% gentler than before so drops stay separated):
    // - sub:  gentle bottom pool swell & heating lamp height/glow
    // - kick: modest elastic blob swell (~+11–14% max) & upward buoyancy nudge
    // - mid:  soft inner-core glow + gentle edge wobble
    // - high: delicate upper/side Fresnel rim shimmer + calm micro-bubbles
    float r_swell = 1.0 + kick * 0.11 + sub * 0.030 + rms * 0.018;
    float stretch_boost = 1.0 + kick * 0.15;
    float buoy_lift = buoy * 0.085;
    float bulb_boost = 0.88 + sub * 0.32 + kick * 0.10 + rms * 0.09 + mid * 0.05 * play_mix;
    float core_pulse = 1.0 + mid * 0.36 + rms * 0.06;
    float warm_shift = saturate(sub * 0.18 + kick * 0.14 + mid * 0.24 + rms * 0.10 + 0.05);

    // Base molten wobble + restrained organic MID ripple along metaball silhouettes.
    float2 wp = p + float2(
        sin(p.y * 4.2 + cp * 0.30) * (0.012 + sub * 0.003)
            + sin(p.y * 8.4 + mid_ph * 2.15) * (mid * 0.017),
        cos(p.x * 2.6 - t * 0.24) * (0.010 + rms * 0.002)
            + cos(p.x * 6.8 - mid_ph * 1.85) * (mid * 0.013)
    );

    // 1. Translucent tinted-glass liquid cylinder + parabolic bottom heating lamp cone (driven by SUB).
    float3 liq = lerp(lv_liquid_top.rgb, lv_liquid_bot.rgb, smoothstep(0.0, 1.0, uv.y));
    float cyl_shade = 1.0 - 0.06 * pow(abs(uv.x - 0.5) * 2.0, 2.0);
    liq *= cyl_shade;

    float lamp_x = (uv.x - 0.5) * 1.08;
    float lamp_y = max(1.0 - uv.y, 0.0);
    float lamp_y_scale = lerp(2.85, 2.08, saturate(sub * 0.62 + rms * 0.16));
    float lamp_cone = exp(-lamp_y * lamp_y_scale) * exp(-lamp_x * lamp_x * (0.95 + lamp_y * 1.10));
    float lamp_rim = exp(-lamp_y * 16.0) * (0.72 + 0.28 * exp(-lamp_x * lamp_x * 1.35));
    liq += lv_bulb_glow.rgb * (lamp_cone * 0.22 + lamp_rim * 0.24) * bulb_boost;

    // 2. Depth Layer A (BACK): 3 well-spaced, softly absorbed wax drops floating behind the hero layer.
    float f_back = 0.0;
    float2 g_back = float2(0.0, 0.0);
    {
        float ph0 = cp * 0.23 + 0.8;
        float ph1 = cp * 0.19 + 3.0;
        float ph2 = cp * 0.27 + 5.1;

        float2 b0 = float2((-0.32 + 0.07 * sin(t * 0.15 + 0.4)) * aspect, 0.46 + 0.35 * sin(ph0) - buoy_lift * 0.55);
        float2 b1 = float2(( 0.01 + 0.08 * cos(t * 0.13 + 2.1)) * aspect, 0.44 + 0.35 * sin(ph1) - buoy_lift * 0.45);
        float2 b2 = float2(( 0.33 + 0.07 * sin(t * 0.14 + 3.9)) * aspect, 0.47 + 0.34 * sin(ph2) - buoy_lift * 0.65);

        lava_eval_blob(wp, b0, 0.20 * r_swell, 0.23 * r_swell * stretch_boost, 1.14, f_back, g_back);
        lava_eval_blob(wp, b1, 0.22 * r_swell, 0.25 * r_swell * stretch_boost, 1.16, f_back, g_back);
        lava_eval_blob(wp, b2, 0.19 * r_swell, 0.22 * r_swell * stretch_boost, 1.12, f_back, g_back);
    }

    // 3. Depth Layer B (FRONT): 6 distinct, graceful organic wax drops spread cleanly across X & Y
    //    so they read individually and detach cleanly from the sleek heated bottom cushion.
    float f_front = 0.0;
    float2 g_front = float2(0.0, 0.0);
    {
        float p0 = cp * 0.30 + 0.2;
        float p1 = cp * 0.25 + 2.4;
        float p2 = cp * 0.33 + 4.3;
        float p3 = cp * 0.23 + 1.1;
        float p4 = cp * 0.29 + 3.5;
        float p5 = cp * 0.35 + 5.2;

        float s0 = (1.0 + 0.13 * abs(cos(p0))) * stretch_boost;
        float s1 = (1.0 + 0.12 * abs(cos(p1))) * stretch_boost;
        float s2 = (1.0 + 0.14 * abs(cos(p2))) * stretch_boost;
        float s3 = (1.0 + 0.12 * abs(cos(p3))) * stretch_boost;
        float s4 = (1.0 + 0.13 * abs(cos(p4))) * stretch_boost;
        float s5 = (1.0 + 0.14 * abs(cos(p5))) * stretch_boost;

        float2 c0 = float2((-0.41 + 0.05 * sin(t * 0.18 + 0.2)) * aspect, 0.48 + 0.38 * (sin(p0) + 0.08 * sin(2.0 * p0)) / 1.07 - buoy_lift);
        float2 c1 = float2((-0.25 + 0.06 * cos(t * 0.16 + 1.5)) * aspect, 0.46 + 0.38 * (sin(p1) + 0.08 * sin(2.0 * p1)) / 1.07 - buoy_lift * 0.85);
        float2 c2 = float2((-0.08 + 0.07 * sin(t * 0.17 + 3.0)) * aspect, 0.48 + 0.37 * (sin(p2) + 0.08 * sin(2.0 * p2)) / 1.07 - buoy_lift * 0.90);
        float2 c3 = float2(( 0.09 + 0.07 * cos(t * 0.15 + 4.4)) * aspect, 0.47 + 0.38 * (sin(p3) + 0.08 * sin(2.0 * p3)) / 1.07 - buoy_lift * 0.78);
        float2 c4 = float2(( 0.26 + 0.06 * sin(t * 0.17 + 0.9)) * aspect, 0.49 + 0.36 * (sin(p4) + 0.08 * sin(2.0 * p4)) / 1.07 - buoy_lift * 0.95);
        float2 c5 = float2(( 0.41 + 0.05 * cos(t * 0.14 + 2.6)) * aspect, 0.46 + 0.37 * (sin(p5) + 0.08 * sin(2.0 * p5)) / 1.07 - buoy_lift * 0.72);

        float r0 = 0.195 * r_swell;
        float r1 = 0.215 * r_swell;
        float r2 = 0.185 * r_swell;
        float r3 = 0.220 * r_swell;
        float r4 = 0.190 * r_swell;
        float r5 = 0.175 * r_swell;

        lava_eval_blob(wp, c0, r0 / sqrt(s0), r0 * s0, 1.16, f_front, g_front);
        lava_eval_blob(wp, c1, r1 / sqrt(s1), r1 * s1, 1.20, f_front, g_front);
        lava_eval_blob(wp, c2, r2 / sqrt(s2), r2 * s2, 1.15, f_front, g_front);
        lava_eval_blob(wp, c3, r3 / sqrt(s3), r3 * s3, 1.20, f_front, g_front);
        lava_eval_blob(wp, c4, r4 / sqrt(s4), r4 * s4, 1.16, f_front, g_front);
        lava_eval_blob(wp, c5, r5 / sqrt(s5), r5 * s5, 1.14, f_front, g_front);

        // Sleek, thin undulating molten wax cushion hugging the bottom heating lamp (gentle SUB swell).
        float pool_y = 1.030 - sub * 0.028;
        float pool_h = 0.135 * (1.0 + sub * 0.22);
        float2 m0 = float2((-0.34 + 0.05 * sin(t * 0.18 + 0.5)) * aspect, pool_y + 0.014 * cos(cp * 0.30));
        float2 m1 = float2((-0.11 + 0.05 * cos(t * 0.15 + 1.8)) * aspect, pool_y + 0.008 + 0.014 * sin(cp * 0.27));
        float2 m2 = float2(( 0.12 + 0.05 * sin(t * 0.17 + 3.1)) * aspect, pool_y + 0.006 + 0.014 * cos(cp * 0.29));
        float2 m3 = float2(( 0.35 + 0.05 * cos(t * 0.14 + 4.4)) * aspect, pool_y + 0.014 * sin(cp * 0.32));
        lava_eval_blob(wp, m0, 0.34, pool_h, 1.08, f_front, g_front);
        lava_eval_blob(wp, m1, 0.38, pool_h * 0.96, 1.08, f_front, g_front);
        lava_eval_blob(wp, m2, 0.38, pool_h, 1.08, f_front, g_front);
        lava_eval_blob(wp, m3, 0.34, pool_h, 1.08, f_front, g_front);
    }

    // 4. Composite back wax -> liquid subsurface glow -> front wax with translucent liquid alpha.
    //    Airy straight alpha (~0.40–0.56) lets the live Nimbus backdrop flow organically through the card.
    float3 col = liq;
    float lava_alpha = lerp(0.40, 0.56, smoothstep(0.0, 1.0, uv.y));
    lava_alpha = saturate(lava_alpha + lamp_cone * 0.13 + lamp_rim * 0.20);

    // Soft tight outer luminous halo around front wax inside the liquid (optical scatter).
    float front_halo = smoothstep(0.48, 0.96, f_front);
    col += lerp(lv_wax_cool.rgb, lv_wax_hot.rgb, smoothstep(0.15, 1.0, uv.y)) * (front_halo * (0.11 + kick * 0.04 + mid * 0.03));
    lava_alpha = saturate(lava_alpha + front_halo * 0.15);

    // Back layer (higher isosurface threshold prevents premature welding behind hero drops).
    float a_back = smoothstep(0.88, 1.04, f_back);
    if (a_back > 0.002) {
        float3 back_col = shade_lava_wax(f_back, g_back, uv, 0.90, bulb_boost * 0.88, warm_shift * 0.85, core_pulse * 0.92, mid * 0.85, high * 0.82, high_ph, 1.0);
        col = lerp(col, back_col, a_back * 0.90);
        lava_alpha = lerp(lava_alpha, max(lava_alpha, 0.86), a_back);
    }

    // Front hero wax layer (higher threshold & steeper edge keep drops crisp and cleanly separated).
    float a_front = smoothstep(0.92, 1.04, f_front);
    if (a_front > 0.002) {
        float3 front_col = shade_lava_wax(f_front, g_front, uv, 0.94, bulb_boost * 1.02, warm_shift, core_pulse, mid, high, high_ph, 0.0);
        col = lerp(col, front_col, a_front * 0.98);
        lava_alpha = lerp(lava_alpha, max(lava_alpha, 0.95), a_front);
    }

    // 8 delicate translucent micro-bubbles / sparks drifting calmly in the liquid on HIGH.
    if (high > 0.020) {
        float3 spark_col = lerp(lv_bulb_glow.rgb, float3(1.0, 1.0, 1.0), 0.55);
        float spark_sum = 0.0;
        [unroll]
        for (int s_i = 0; s_i < 8; s_i++) {
            float fi = (float)s_i;
            float seed = fi * 1.6180339;
            float bx = (sin(seed * 7.1 + high_ph * (0.24 + 0.025 * fi)) * 0.42
                        + (frac(sin(seed * 41.3) * 43758.5) - 0.5) * 0.36) * aspect;
            float by = frac(0.95 - (high_ph * (0.09 + 0.015 * fi) + frac(seed * 13.7)));
            float2 d = p - float2(bx, by);
            float rad = 0.016 + 0.008 * frac(seed * 23.1) + high * 0.005;
            float b_dist = length(d) / max(rad, 0.008);
            float b_glow = exp(-b_dist * b_dist * 1.9);
            float twinkle = 0.38 + 0.62 * pow(max(0.5 + 0.5 * sin(high_ph * (2.6 + fi * 0.55) + seed * 9.0), 0.0), 2.2);
            spark_sum += b_glow * twinkle;
        }
        float sp = saturate(spark_sum * high * 0.28);
        col += spark_col * sp;
        lava_alpha = saturate(lava_alpha + sp * 0.16);
    }

    // Thin bright filament sheen at the very bottom glass rim where the bulb sits.
    float base_glow = exp(-lamp_y * 26.0) * (0.65 + 0.35 * lamp_cone) * bulb_boost;
    col += lv_bulb_glow.rgb * (base_glow * 0.20);
    lava_alpha = saturate(lava_alpha + base_glow * 0.16);

    // 5. Ultra-wide, completely edgeless center softness so clean white typography stays legible
    //    directly over bright molten wax with zero boxes, borders, or side stripes.
    float2 cv = (uv - float2(0.5, 0.44)) / float2(0.38, 0.48);
    float center_soft = exp(-dot(cv, cv) * 1.15);
    col *= lerp(1.0, 0.86, center_soft);

    // Gentle shoulder roll-off keeps bright wax/bulb peaks richly colored (no white/acid blowout).
    float3 over = max(col - 0.78, 0.0);
    col = min(col, 0.78) + over / (1.0 + over * 1.6);

    // Static sub-LSB dithering prevents 8-bit gradient banding with zero temporal shimmer.
    col += (lava_hash12(frag_pos) - 0.5) * (1.4 / 255.0);
    col = saturate(col);

    // Straight alpha output matches D3D11 `create_blend_state` (SrcAlpha / InvSrcAlpha).
    float out_alpha = saturate(lava_alpha) * saturate(aa_thresh - outer_sdf);
    return float4(col, out_alpha);
}

float recap_noise2(float2 p) {
    float2 i = floor(p);
    float2 f = frac(p);
    float2 u = f * f * (3.0 - 2.0 * f);
    float a = lava_hash12(i);
    float b = lava_hash12(i + float2(1.0, 0.0));
    float c = lava_hash12(i + float2(0.0, 1.0));
    float d = lava_hash12(i + float2(1.0, 1.0));
    return lerp(lerp(a, b, u.x), lerp(c, d, u.x), u.y);
}

float recap_fbm(float2 p) {
    float v = 0.0;
    float amp = 0.5;
    float2x2 rot = float2x2(0.80, -0.60, 0.60, 0.80);
    [unroll]
    for (int i = 0; i < 3; i++) {
        v += amp * recap_noise2(p);
        p = mul(rot, p) * 2.04 + float2(1.7, 9.2);
        amp *= 0.5;
    }
    return v;
}

// Rounded-box SDF helper for sculptural embossed studio-glass forms behind typography.
float recap_sd_round_box(float2 p, float2 b, float r) {
    float2 q = abs(p) - b + r;
    return length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - r;
}

// Soft sculpted bevelled-glass layer (inner tint + subtle shadow rim + crisp specular highlight edge).
void recap_apply_glass_shape(inout float3 col, float d, float3 tint, float tint_amt, float rim_amt, float2 p) {
    float inside = smoothstep(0.015, -0.015, d);
    float drop = smoothstep(0.06, -0.01, d) * (1.0 - inside) * 0.14;
    float edge_hi = exp(-pow(d * 62.0, 2.0)) * rim_amt;
    // Slight directional sheen (brighter on upper-left edge like real frosted glass)
    float dir_sheen = saturate(0.65 - (p.x * 0.45 + p.y * 0.65));
    col = col * (1.0 - drop);
    col = lerp(col, tint, inside * tint_amt);
    col += float3(1.0, 0.99, 0.97) * edge_hi * (0.45 + 0.55 * dir_sheen);
}

/// Sculpted glossy studio-gradient shader for Nimbus Year in Review.
/// Saturated studio color fields + giant soft-lit bevelled glass silhouettes (arches, concentric
/// waves, tilted vinyl sleeve frames, horizons, opposing energy split) + directional wipe transition.
/// Zero noise clutter, zero harsh stripes, native monitor Hz, razor-sharp SDF rounded corners.
float4 render_nimbus_recap(float2 the_point, float2 size, float2 frag_pos, float outer_sdf, float aa_thresh) {
    float2 uv = clamp(the_point / max(size, float2(1.0, 1.0)), 0.0, 1.0);
    float aspect = size.x / max(size.y, 1.0);
    float2 p = float2((uv.x - 0.5) * aspect, uv.y - 0.5);

    float t = rc_accent.a;
    float slide = rc_bg_b.a;
    float slide_t = max(rc_motion.x, 0.0);
    float param_a = rc_motion.y;
    float dir = rc_motion.w < 0.0 ? -1.0 : 1.0;

    float3 bg_a = rc_bg_a.rgb;
    float3 bg_b = rc_bg_b.rgb;
    float3 acc = rc_accent.rgb;
    float3 acc2 = rc_accent2.rgb;

    // 1. Rich, glossy diagonal studio gradient (zero muddy dark fog!)
    float g_t = saturate(uv.y * 0.78 + uv.x * 0.28 - 0.06);
    float3 col = lerp(bg_a, bg_b, smoothstep(0.0, 1.0, g_t));

    // Gentle living studio keylight sweeping slowly across the backdrop
    float2 light_c = float2(
        0.5 + 0.22 * sin(t * 0.24 + slide * 1.1),
        0.24 + 0.10 * cos(t * 0.19 + slide * 0.7)
    );
    float2 ld = (uv - light_c) * float2(aspect, 1.0);
    col += lerp(bg_a, float3(1.0, 0.99, 0.96), 0.28) * exp(-dot(ld, ld) * 2.1) * 0.26;

    // Subtle secondary glow anchored near lower corner for rich depth
    float2 low_c = (uv - float2(0.18, 0.86)) * float2(aspect, 1.0);
    col += lerp(acc, acc2, 0.4) * exp(-dot(low_c, low_c) * 2.8) * 0.14;

    float drift_x = sin(t * 0.30) * 0.022;
    float drift_y = cos(t * 0.24) * 0.018;

    // 2. Sculpted bevelled-glass silhouette unique to each chapter
    if (slide < 0.5) {
        // 0: Intro — Concentric glossy tilted arches
        float d1 = recap_sd_round_box(p - float2(drift_x, 0.06 + drift_y), float2(0.32, 0.42), 0.18);
        float d2 = recap_sd_round_box(p - float2(-drift_x * 0.8, 0.14), float2(0.46, 0.56), 0.26);
        recap_apply_glass_shape(col, d2, lerp(bg_a, acc2, 0.28), 0.16, 0.32, p);
        recap_apply_glass_shape(col, d1, lerp(bg_a, acc, 0.36), 0.22, 0.48, p);
    } else if (slide < 1.5) {
        // 1: First Track — Giant centered concentric time-tunnel arcs + clean reveal shutter flash
        float rewind_active = saturate(1.0 - param_a);
        float r_mod = rewind_active * 0.05 * sin(t * 8.0);
        float d_outer = length(p - float2(0.0, -0.05)) - (0.38 + r_mod);
        float d_mid = length(p - float2(0.0, -0.05)) - (0.26 + drift_y * 0.6);
        float d_in = length(p - float2(0.0, -0.05)) - 0.16;
        recap_apply_glass_shape(col, d_outer, lerp(bg_a, acc2, 0.25), 0.16, 0.28, p);
        recap_apply_glass_shape(col, d_mid, lerp(bg_a, acc, 0.22), 0.14, 0.36, p);
        if (rewind_active > 0.05) {
            recap_apply_glass_shape(col, d_in, acc, 0.10 * rewind_active, 0.52 * rewind_active, p);
        }
        // Clean luminous shutter flash right at reveal (slide_t ≈ 3.2s)
        float fl_dt = abs(slide_t - 3.2);
        if (slide_t >= 3.15 && fl_dt < 0.72) {
            float fl = exp(-fl_dt * 6.5);
            col += float3(1.0, 0.96, 0.88) * (fl * 0.46);
        }
    } else if (slide < 2.5) {
        // 2: Listening Minutes — Clean monumental sculpted rounded arch framing the big number
        float d_big = recap_sd_round_box(p - float2(drift_x * 0.5, 0.03), float2(0.36, 0.40), 0.22);
        float d_top = recap_sd_round_box(p - float2(-0.08, -0.22 + drift_y), float2(0.28, 0.32), 0.18);
        recap_apply_glass_shape(col, d_top, lerp(bg_a, float3(1.0, 1.0, 1.0), 0.12), 0.12, 0.26, p);
        recap_apply_glass_shape(col, d_big, lerp(bg_b, bg_a, 0.35), 0.24, 0.34, p);
    } else if (slide < 3.5) {
        // 3: Streak — Sweeping layered diagonal stadium arcs
        float2 rp = float2(p.x * 0.94 - p.y * 0.34, p.x * 0.34 + p.y * 0.94);
        float d1 = recap_sd_round_box(rp - float2(drift_x, -0.02), float2(0.55, 0.24), 0.22);
        float d2 = recap_sd_round_box(rp - float2(-drift_x, 0.22), float2(0.48, 0.20), 0.18);
        recap_apply_glass_shape(col, d1, lerp(bg_a, acc2, 0.24), 0.18, 0.34, p);
        recap_apply_glass_shape(col, d2, lerp(bg_a, acc, 0.22), 0.16, 0.30, p);
    } else if (slide < 4.5) {
        // 4: Genre — Bold concentric floating discs in bottom-right & top-left
        float d1 = length(p - float2(0.26 + drift_x, -0.28 + drift_y)) - 0.30;
        float d2 = length(p - float2(-0.24 - drift_x * 0.6, 0.26)) - 0.36;
        recap_apply_glass_shape(col, d1, lerp(bg_a, acc2, 0.32), 0.22, 0.38, p);
        recap_apply_glass_shape(col, d2, lerp(bg_a, acc, 0.26), 0.18, 0.32, p);
    } else if (slide < 5.5) {
        // 5: Listening Era — Clean giant stepped hourglass/monolith silhouette (minimal, pure!)
        float d1 = recap_sd_round_box(p - float2(0.0, 0.04 + drift_y * 0.5), float2(0.32, 0.36), 0.06);
        float d2 = recap_sd_round_box(p - float2(0.0, 0.04 + drift_y * 0.5), float2(0.44, 0.22), 0.12);
        recap_apply_glass_shape(col, d1, lerp(bg_a, float3(1.0, 1.0, 1.0), 0.10), 0.14, 0.32, p);
        recap_apply_glass_shape(col, d2, lerp(bg_a, acc2, 0.18), 0.12, 0.26, p);
    } else if (slide < 6.5) {
        // 6: Day / Night Rhythm — Clean sculptural sunset horizon orb + curved sky bands
        float d_sun = length(p - float2(0.18 + drift_x * 0.6, -0.24)) - 0.19;
        float d_arc = length(p - float2(0.0, 0.52)) - 0.68;
        recap_apply_glass_shape(col, d_arc, lerp(bg_b, acc2, 0.24), 0.22, 0.34, p);
        col += lerp(acc, float3(1.0, 0.96, 0.84), 0.45) * exp(-dot(p - float2(0.18 + drift_x * 0.6, -0.24), p - float2(0.18 + drift_x * 0.6, -0.24)) * 11.0) * 0.45;
        recap_apply_glass_shape(col, d_sun, lerp(acc, float3(1.0, 0.94, 0.80), 0.45), 0.72, 0.42, p);
    } else if (slide < 7.5) {
        // 7: Peak Day — Sculpted architectural corner plates framing the big calendar day
        float d1 = recap_sd_round_box(p - float2(0.16, -0.18 + drift_y), float2(0.36, 0.34), 0.10);
        float d2 = recap_sd_round_box(p - float2(-0.22, 0.28), float2(0.34, 0.28), 0.14);
        recap_apply_glass_shape(col, d1, lerp(bg_a, acc2, 0.22), 0.18, 0.34, p);
        recap_apply_glass_shape(col, d2, lerp(bg_a, acc, 0.20), 0.14, 0.30, p);
    } else if (slide < 8.5) {
        // 8: Replays vs Discoveries — Clean glossy split opposing fields at real ratio!
        float split = clamp(param_a, 0.15, 0.85);
        float wave = 0.028 * sin(uv.y * 5.2 + t * 0.55);
        float dist = uv.x - (split + wave);
        float m_right = smoothstep(-0.04, 0.04, dist);
        col = lerp(bg_a, bg_b, m_right);
        col += lerp(bg_a, float3(1.0, 0.98, 0.96), 0.2) * exp(-dot(uv - float2(0.2, 0.25), uv - float2(0.2, 0.25)) * 3.0) * 0.22 * (1.0 - m_right);
        col += lerp(bg_b, float3(1.0, 0.98, 0.96), 0.2) * exp(-dot(uv - float2(0.8, 0.72), uv - float2(0.8, 0.72)) * 3.0) * 0.22 * m_right;
        float rim_seam = exp(-pow(dist * 75.0, 2.0)) * 0.42;
        col += float3(1.0, 0.99, 0.97) * rim_seam;
    } else if (slide < 9.5) {
        // 9: Peak Month — Flowing curved horizon ribbons
        float d1 = length(p - float2(-0.36, 0.24 + drift_y)) - 0.58;
        float d2 = length(p - float2(0.36, -0.32 - drift_y)) - 0.46;
        recap_apply_glass_shape(col, d1, lerp(bg_a, acc, 0.22), 0.18, 0.34, p);
        recap_apply_glass_shape(col, d2, lerp(bg_a, acc2, 0.20), 0.16, 0.30, p);
    } else if (slide < 10.5) {
        // 10: Suspense Hook — Focused dramatic radial bevel halo breathing softly
        float pulse = 0.025 * sin(t * 2.8);
        float d1 = length(p - float2(0.0, -0.02)) - (0.28 + pulse);
        float d2 = length(p - float2(0.0, -0.02)) - (0.44 + pulse * 0.6);
        recap_apply_glass_shape(col, d2, lerp(bg_a, acc2, 0.20), 0.14, 0.26, p);
        recap_apply_glass_shape(col, d1, lerp(bg_a, acc, 0.28), 0.22, 0.48, p);
    } else if (slide < 11.5) {
        // 11: Artist #1 — Oversized concentric vinyl-ring bevels behind portrait
        float d1 = length(p - float2(0.0, -0.03)) - (0.34 + drift_y * 0.5);
        float d2 = length(p - float2(0.0, -0.03)) - 0.52;
        recap_apply_glass_shape(col, d2, lerp(bg_a, float3(1.0, 0.99, 0.96), 0.14), 0.14, 0.28, p);
        recap_apply_glass_shape(col, d1, lerp(bg_a, acc, 0.32), 0.20, 0.44, p);
    } else if (slide < 14.5) {
        // 12–14: Top-5 Artists / Track #1 / Top-5 Tracks — Sweeping curved ribbon contours across full canvas
        float d1 = length(p - float2(0.32 + drift_x, 0.36)) - 0.62;
        float d2 = length(p - float2(0.32 + drift_x, 0.36)) - 0.44;
        float d3 = length(p - float2(-0.32, -0.44)) - 0.46;
        recap_apply_glass_shape(col, d3, lerp(bg_a, acc2, 0.18), 0.14, 0.24, p);
        recap_apply_glass_shape(col, d1, lerp(bg_a, acc, 0.18), 0.14, 0.30, p);
        recap_apply_glass_shape(col, d2, lerp(bg_a, float3(1.0, 1.0, 1.0), 0.10), 0.10, 0.24, p);
    } else {
        // 15: Year Card Finale — Soft ambient iridescent poster glow (no harsh white frame behind chrome!)
        float d1 = length(p - float2(0.28, -0.34)) - 0.46;
        float d2 = length(p - float2(-0.30, 0.36)) - 0.52;
        recap_apply_glass_shape(col, d1, lerp(bg_a, acc, 0.20), 0.18, 0.18, p);
        recap_apply_glass_shape(col, d2, lerp(bg_b, acc2, 0.20), 0.18, 0.16, p);
        float band = uv.x * 0.6 + uv.y * 0.5 + t * 0.12;
        float3 irid = 0.5 + 0.5 * cos(6.28318 * (band + float3(0.00, 0.33, 0.67)));
        col += irid * 0.06;
    }

    // 3. Smooth directional glass-curtain wipe transition (0.42s)
    float tr_u = saturate(slide_t / 0.42);
    if (tr_u < 1.0) {
        float eased = 1.0 - pow(1.0 - tr_u, 3.0);
        float coord = dir > 0.0 ? uv.x : (1.0 - uv.x);
        float front = lerp(-0.18, 1.20, eased);
        float streak = exp(-pow((coord - front) * 7.5, 2.0)) * (1.0 - eased);
        col += float3(1.0, 0.99, 0.97) * (streak * 0.30);
    }

    // Subtle specular glass highlight along top edge
    float top_sheen = exp(-uv.y * 34.0) * (1.0 - abs(uv.x - 0.5) * 1.1);
    col += float3(1.0, 0.99, 0.97) * max(top_sheen, 0.0) * 0.10;

    // Gentle highlight shoulder + static-free fine dither against banding
    float3 over = max(col - 0.88, 0.0);
    col = min(col, 0.88) + over / (1.0 + over * 1.8);
    col += (lava_hash12(frag_pos) - 0.5) * (1.6 / 255.0);
    col = saturate(col);

    // Full opacity, razor-sharp anti-aliased SDF rounded-corner clip
    float out_alpha = saturate(aa_thresh - outer_sdf);
    return float4(col, out_alpha);
}

float4 quad_fragment(QuadFragmentInput input): SV_Target {
    if ((input.quad_id & SIMPLE_PRIMITIVE_FLAG) != 0u) {
        return input.background.color0;
    }

    Quad quad = quads[input.quad_id];
    float4 background =
        background_color(input.background, quad.background, quad.bounds, input.position.xy);
    bool unrounded = !has_rounded_corners(quad.corner_radii);

    float2 size = quad.bounds.size;
    float2 half_size = size / 2.;
    float2 the_point = input.position.xy - quad.bounds.origin;
    float2 center_to_point = the_point - half_size;

    // Signed distance field threshold for inclusion of pixels. 0.5 is the
    // minimum distance between the center of the pixel and the edge.
    const float antialias_threshold = 0.5;

    // Radius of the nearest corner
    float corner_radius = pick_corner_radius(center_to_point, quad.corner_radii);

    float2 border = float2(
        center_to_point.x < 0.0 ? quad.border_widths.left : quad.border_widths.right,
        center_to_point.y < 0.0 ? quad.border_widths.top : quad.border_widths.bottom
    );

    // 0-width borders are reduced so that `inner_sdf >= antialias_threshold`.
    // The purpose of this is to not draw antialiasing pixels in this case.
    float2 reduced_border = float2(
        border.x == 0.0 ? -antialias_threshold : border.x,
        border.y == 0.0 ? -antialias_threshold : border.y
    );

    // Vector from the corner of the quad bounds to the point, after mirroring
    // the point into the bottom right quadrant. Both components are <= 0.
    float2 corner_to_point = abs(center_to_point) - half_size;

    // Vector from the point to the center of the rounded corner's circle, also
    // mirrored into bottom right quadrant.
    float2 corner_center_to_point = corner_to_point + corner_radius;

    // Whether the nearest point on the border is rounded
    bool is_near_rounded_corner =
        corner_center_to_point.x >= 0.0 &&
        corner_center_to_point.y >= 0.0;

    // Vector from straight border inner corner to point.
    //
    // 0-width borders are turned into width -1 so that inner_sdf is > 1.0 near
    // the border. Without this, antialiasing pixels would be drawn.
    float2 straight_border_inner_corner_to_point = corner_to_point + reduced_border;

    // Whether the point is beyond the inner edge of the straight border
    bool is_beyond_inner_straight_border =
        straight_border_inner_corner_to_point.x > 0.0 ||
        straight_border_inner_corner_to_point.y > 0.0;

    // Whether the point is far enough inside the quad, such that the pixels are
    // not affected by the straight border.
    bool is_within_inner_straight_border =
        straight_border_inner_corner_to_point.x < -antialias_threshold &&
        straight_border_inner_corner_to_point.y < -antialias_threshold;

    // Nimbus Liquid Glass helper: physical squircle slab profile + Snell refraction + Dual-Kawase blur.
    // Unified across BOTH inner straight interior and corner/border regions (zero interior seam!).
    bool is_glass_surface =
        nb_flags.x > 0.5 &&
        !unrounded &&
        corner_radius >= 10.0 &&
        size.y >= 26.0 &&
        background.a > 0.04 &&
        background.a < 0.945 &&
        border.x >= 0.8;

    // Sentinel branch for the "My Wave" hero card volumetric HLSL metaball lava lamp.
    // Reuses GPUI's exact quad bounds, corner_radii SDF clip, content_mask, scroll, and WARP fallback.
    // NOTE: do NOT require `!unrounded` / `corner_radius >= 16.0`, because GPUI 0.3.0's
    // `Window::insert_quad` splits rounded quads into 1 unrounded interior quad (corner_radii = 0)
    // plus 4 outer strips (keeping corner_radii = 29). All 5 pieces preserve the full `quad.bounds`.
    bool is_lava_surface =
        lv_liquid_top.a > 0.5 &&
        size.x >= 180.0 &&
        size.y >= 120.0 &&
        background.a > 0.001 &&
        background.a < 0.012 &&
        background.r < 0.04 &&
        background.g > 0.96 &&
        background.b < 0.04;

    bool is_recap_surface =
        rc_bg_a.a > 0.5 &&
        size.x >= 240.0 &&
        size.y >= 320.0 &&
        background.a > 0.001 &&
        background.a < 0.012 &&
        background.r < 0.04 &&
        background.g > 0.94 &&
        background.b > 0.94;

    // Fast path for non-glass, non-lava, non-recap points that must be part of the background
    if (is_within_inner_straight_border && !is_near_rounded_corner && !is_glass_surface && !is_lava_surface && !is_recap_surface) {
        return background;
    }

    // Signed distance of the point to the outside edge of the quad's border
    float outer_sdf = quad_sdf_impl(corner_center_to_point, corner_radius);

    [branch]
    if (is_lava_surface) {
        return render_nimbus_lava(the_point, size, input.position.xy, outer_sdf, antialias_threshold);
    }

    [branch]
    if (is_recap_surface) {
        return render_nimbus_recap(the_point, size, input.position.xy, outer_sdf, antialias_threshold);
    }

    // Approximate signed distance of the point to the inside edge of the quad's
    // border. It is negative outside this edge (within the border), and
    // positive inside.
    //
    // This is not always an accurate signed distance:
    // * The rounded portions with varying border width use an approximation of
    //   nearest-point-on-ellipse.
    // * When it is quickly known to be outside the edge, -1.0 is used.
    float inner_sdf = 0.0;
    if (corner_center_to_point.x <= 0.0 || corner_center_to_point.y <= 0.0) {
        // Fast paths for straight borders
        inner_sdf = -max(straight_border_inner_corner_to_point.x,
                        straight_border_inner_corner_to_point.y);
    } else if (is_beyond_inner_straight_border) {
        // Fast path for points that must be outside the inner edge
        inner_sdf = -1.0;
    } else if (reduced_border.x == reduced_border.y) {
        // Fast path for circular inner edge.
        inner_sdf = -(outer_sdf + reduced_border.x);
    } else {
        float2 ellipse_radii = max(float2(0.0, 0.0), float2(corner_radius, corner_radius) - reduced_border);
        inner_sdf = quarter_ellipse_sdf(corner_center_to_point, ellipse_radii);
    }

    // Negative when inside the border
    float border_sdf = max(inner_sdf, outer_sdf);

    float4 glass_bg = background;
    if (is_glass_surface) {
        float2 uv = clamp(the_point / max(size, float2(1.0, 1.0)), 0.0, 1.0);
        float2 screen_uv = input.position.xy / max(global_viewport_size, float2(1.0, 1.0));
        float lum_est = dot(background.rgb, float3(0.299, 0.587, 0.114));
        bool is_light_glass = (nb_flags.y > 0.5) || (lum_est > 0.52);

        float bezel = 18.0;
        float dist_inside = max(0.0, -outer_sdf);
        float t_depth = saturate(dist_inside / bezel);
        float bend_mag = 0.0;
        float2 n_out = float2(0.0, -1.0);
        float3 scene_col;

        // Fast-path for interior pixels (dist_inside >= bezel, ~80% of glass area):
        // bend_mag == 0, refr_uv == 0, disp_uv == 0 -> single texture fetch & zero trig/pow!
        if (dist_inside < bezel) {
            // 1. Outward edge normal for Snell's law optical refraction along the curved bezel
            n_out = center_to_point;
            if (corner_center_to_point.x > 0.0 && corner_center_to_point.y > 0.0) {
                n_out = sign(center_to_point) * corner_center_to_point;
            } else {
                float2 edge_dist = half_size - abs(center_to_point);
                if (edge_dist.x < edge_dist.y) {
                    n_out = float2(sign(center_to_point.x), 0.0);
                } else {
                    n_out = float2(0.0, sign(center_to_point.y));
                }
            }
            float n_len = length(n_out);
            n_out = n_len > 1e-4 ? (n_out / n_len) : float2(0.0, -1.0);

            float inv_t = saturate(1.0 - t_depth);
            float h = pow(max(1.0 - inv_t * inv_t * inv_t * inv_t, 0.0), 0.25);
            float eps = 0.02;
            float inv_p = saturate(1.0 - min(t_depth + eps, 1.0));
            float inv_m = saturate(1.0 - max(t_depth - eps, 0.0));
            float h_p = pow(max(1.0 - inv_p * inv_p * inv_p * inv_p, 0.0), 0.25);
            float h_m = pow(max(1.0 - inv_m * inv_m * inv_m * inv_m, 0.0), 0.25);
            float slope = ((h_p - h_m) / (2.0 * eps)) * 0.6;
            float theta_i = atan(abs(slope));
            float delta = theta_i - asin(clamp(sin(theta_i) / 1.5, -0.99, 0.99));
            bend_mag = saturate(h * 0.6 * tan(delta) * 2.4);

            float2 px_to_uv = 1.0 / max(global_viewport_size, float2(1.0, 1.0));
            float2 refr_uv = -n_out * (bend_mag * nb_optics.w * 26.0) * px_to_uv;
            float2 disp_uv = n_out * (nb_blur.w * 4.5 * bend_mag) * px_to_uv;

            float3 blur_r = t_glass_blur.SampleLevel(s_sprite, clamp(screen_uv + refr_uv - disp_uv, 0.002, 0.998), 0.0).rgb;
            float3 blur_g = t_glass_blur.SampleLevel(s_sprite, clamp(screen_uv + refr_uv, 0.002, 0.998), 0.0).rgb;
            float3 blur_b = t_glass_blur.SampleLevel(s_sprite, clamp(screen_uv + refr_uv + disp_uv, 0.002, 0.998), 0.0).rgb;
            float3 sharp_c = t_glass_sharp.SampleLevel(s_sprite, clamp(screen_uv + refr_uv * 1.15, 0.002, 0.998), 0.0).rgb;
            scene_col = lerp(float3(blur_r.r, blur_g.g, blur_b.b), sharp_c, (1.0 - t_depth) * 0.34);
        } else {
            scene_col = t_glass_blur.SampleLevel(s_sprite, clamp(screen_uv, 0.002, 0.998), 0.0).rgb;
        }

        // 2. Cubic material tone compression (`liqui-design`) + theme crystal tint
        float3 v = saturate(scene_col);
        float3 inv_v = 1.0 - v;
        float lift = is_light_glass ? 0.14 : 0.06;
        float roll = is_light_glass ? 0.06 : 0.16;
        float3 lifted = v + lift * (inv_v * inv_v * inv_v);
        float3 toned = saturate(lifted - roll * (lifted * lifted * lifted));

        float center_calm = smoothstep(0.0, 1.0, t_depth);
        if (is_light_glass) {
            // Keep frosted refraction vibrant & sculptural on Light theme (never flat white washout!)
            float tint_w = lerp(0.18, 0.42, center_calm) * saturate(background.a + 0.12);
            toned = lerp(toned, background.rgb, tint_w);
            // Subtle cool upper crown sheen + delicate bottom bounce
            float crown = pow(saturate(1.0 - uv.y * 2.3), 2.4);
            float bounce = pow(saturate((uv.y - 0.60) / 0.40), 2.4);
            toned += float3(1.0, 1.0, 1.0) * (crown * 0.10 + bounce * 0.045);
        } else {
            float tint_w = lerp(0.24, 0.56, center_calm) * saturate(background.a + 0.18);
            toned = lerp(toned, background.rgb, tint_w);
            float crown = pow(saturate(1.0 - uv.y * 2.2), 2.2);
            float bounce = pow(saturate((uv.y - 0.58) / 0.42), 2.4);
            toned += float3(0.95, 0.97, 1.0) * (crown * 0.075 + bounce * 0.032);
        }

        if (dist_inside < bezel) {
            // Caustic prism bend right along the beveled rim
            float inner_band = exp(-dist_inside * 0.45);
            float diag = saturate(uv.x * 0.5 + uv.y * 0.5);
            float3 prism_col = lerp(float3(0.68, 0.88, 1.0), float3(1.0, 0.78, 0.92), diag);
            toned += float3(1.0, 1.0, 1.0) * (bend_mag * (1.0 - center_calm) * (is_light_glass ? 0.15 : 0.10));
            toned += prism_col * (inner_band * (is_light_glass ? 0.065 : 0.085));

            // 3. Dual-arc directional rim lighting + crisp 1px specular & flank contrast!
            float angle = acos(clamp(abs(n_out.y), 0.0, 1.0));
            float arc_hi = saturate(1.0 - angle / 1.08);
            float arc_glow = saturate(1.0 - angle / 0.70);
            float flank_shade = saturate((angle - 0.85) / 0.72);
            float line_1px = 1.0 - smoothstep(0.35, 1.35, dist_inside);
            float glow_4px = (1.0 - smoothstep(0.5, 4.4, dist_inside)) * 0.56;
            float top_bias = (n_out.y <= 0.0) ? 1.0 : 0.52;
            float hi_str = arc_hi * top_bias;
            float glow_str = arc_glow * top_bias;

            if (is_light_glass) {
                toned += float3(1.0, 1.0, 1.0) * (line_1px * hi_str * 0.65 + glow_4px * glow_str * 0.24);
                toned = lerp(toned, float3(0.20, 0.25, 0.36), line_1px * (flank_shade * 0.22 + 0.10));
            } else {
                toned += float3(0.96, 0.98, 1.0) * (line_1px * hi_str * 0.62 + glow_4px * glow_str * 0.24);
                toned += float3(0.88, 0.92, 1.0) * (line_1px * 0.10);
                toned = lerp(toned, float3(0.02, 0.025, 0.04), line_1px * flank_shade * 0.24);
            }
        }

        // Solidify glass alpha enough so refracted backdrop replaces the unblurred scene behind it cleanly
        glass_bg = float4(saturate(toned), is_light_glass ? 0.94 : 0.93);
    }

    float4 color = background;
    if (border_sdf < antialias_threshold) {
        float4 border_color = input.border_color;
        // Dashed border logic when border_style == 1
        if (quad.border_style == 1) {
            // Position along the perimeter in "dash space", where each dash
            // period has length 1
            float t = 0.0;

            // Total number of dash periods, so that the dash spacing can be
            // adjusted to evenly divide it
            float max_t = 0.0;

            // Border width is proportional to dash size. This is the behavior
            // used by browsers, but also avoids dashes from different segments
            // overlapping when dash size is smaller than the border width.
            //
            // Dash pattern: (2 * border width) dash, (1 * border width) gap
            const float dash_length_per_width = 2.0;
            const float dash_gap_per_width = 1.0;
            const float dash_period_per_width = dash_length_per_width + dash_gap_per_width;

            // Since the dash size is determined by border width, the density of
            // dashes varies. Multiplying a pixel distance by this returns a
            // position in dash space - it has units (dash period / pixels). So
            // a dash velocity of (1 / 10) is 1 dash every 10 pixels.
            float dash_velocity = 0.0;

            // Dividing this by the border width gives the dash velocity
            const float dv_numerator = 1.0 / dash_period_per_width;

            if (unrounded) {
                // When corners aren't rounded, the dashes are separately laid
                // out on each straight line, rather than around the whole
                // perimeter. This way each line starts and ends with a dash.
                bool is_horizontal = corner_center_to_point.x < corner_center_to_point.y;
                // Choosing the right border width for dashed borders.
                // TODO: A better solution exists taking a look at the whole file.
                // this does not fix single dashed borders at the corners
                float2 dashed_border = float2(
                    max(quad.border_widths.bottom, quad.border_widths.top),
                    max(quad.border_widths.right, quad.border_widths.left)
                );
                float border_width = is_horizontal ? dashed_border.x : dashed_border.y;
                dash_velocity = dv_numerator / border_width;
                t = is_horizontal ? the_point.x : the_point.y;
                t *= dash_velocity;
                max_t = is_horizontal ? size.x : size.y;
                max_t *= dash_velocity;
            } else {
                // When corners are rounded, the dashes are laid out clockwise
                // around the whole perimeter.

                float r_tr = quad.corner_radii.top_right;
                float r_br = quad.corner_radii.bottom_right;
                float r_bl = quad.corner_radii.bottom_left;
                float r_tl = quad.corner_radii.top_left;

                float w_t = quad.border_widths.top;
                float w_r = quad.border_widths.right;
                float w_b = quad.border_widths.bottom;
                float w_l = quad.border_widths.left;

                // Straight side dash velocities
                float dv_t = w_t <= 0.0 ? 0.0 : dv_numerator / w_t;
                float dv_r = w_r <= 0.0 ? 0.0 : dv_numerator / w_r;
                float dv_b = w_b <= 0.0 ? 0.0 : dv_numerator / w_b;
                float dv_l = w_l <= 0.0 ? 0.0 : dv_numerator / w_l;

                // Straight side lengths in dash space
                float s_t = (size.x - r_tl - r_tr) * dv_t;
                float s_r = (size.y - r_tr - r_br) * dv_r;
                float s_b = (size.x - r_br - r_bl) * dv_b;
                float s_l = (size.y - r_bl - r_tl) * dv_l;

                float corner_dash_velocity_tr = corner_dash_velocity(dv_t, dv_r);
                float corner_dash_velocity_br = corner_dash_velocity(dv_b, dv_r);
                float corner_dash_velocity_bl = corner_dash_velocity(dv_b, dv_l);
                float corner_dash_velocity_tl = corner_dash_velocity(dv_t, dv_l);

                // Corner lengths in dash space
                float c_tr = r_tr * (M_PI_F / 2.0) * corner_dash_velocity_tr;
                float c_br = r_br * (M_PI_F / 2.0) * corner_dash_velocity_br;
                float c_bl = r_bl * (M_PI_F / 2.0) * corner_dash_velocity_bl;
                float c_tl = r_tl * (M_PI_F / 2.0) * corner_dash_velocity_tl;

                // Cumulative dash space upto each segment
                float upto_tr = s_t;
                float upto_r = upto_tr + c_tr;
                float upto_br = upto_r + s_r;
                float upto_b = upto_br + c_br;
                float upto_bl = upto_b + s_b;
                float upto_l = upto_bl + c_bl;
                float upto_tl = upto_l + s_l;
                max_t = upto_tl + c_tl;

                if (is_near_rounded_corner) {
                    float radians = atan2(corner_center_to_point.y, corner_center_to_point.x);
                    float corner_t = radians * corner_radius;

                    if (center_to_point.x >= 0.0) {
                        if (center_to_point.y < 0.0) {
                            dash_velocity = corner_dash_velocity_tr;
                            // Subtracted because radians is pi/2 to 0 when
                            // going clockwise around the top right corner,
                            // since the y axis has been flipped
                            t = upto_r - corner_t * dash_velocity;
                        } else {
                            dash_velocity = corner_dash_velocity_br;
                            // Added because radians is 0 to pi/2 when going
                            // clockwise around the bottom-right corner
                            t = upto_br + corner_t * dash_velocity;
                        }
                    } else {
                        if (center_to_point.y >= 0.0) {
                            dash_velocity = corner_dash_velocity_bl;
                            // Subtracted because radians is pi/1 to 0 when
                            // going clockwise around the bottom-left corner,
                            // since the x axis has been flipped
                            t = upto_l - corner_t * dash_velocity;
                        } else {
                            dash_velocity = corner_dash_velocity_tl;
                            // Added because radians is 0 to pi/2 when going
                            // clockwise around the top-left corner, since both
                            // axis were flipped
                            t = upto_tl + corner_t * dash_velocity;
                        }
                    }
                } else {
                    // Straight borders
                    bool is_horizontal = corner_center_to_point.x < corner_center_to_point.y;
                    if (is_horizontal) {
                        if (center_to_point.y < 0.0) {
                            dash_velocity = dv_t;
                            t = (the_point.x - r_tl) * dash_velocity;
                        } else {
                            dash_velocity = dv_b;
                            t = upto_bl - (the_point.x - r_bl) * dash_velocity;
                        }
                    } else {
                        if (center_to_point.x < 0.0) {
                            dash_velocity = dv_l;
                            t = upto_tl - (the_point.y - r_tl) * dash_velocity;
                        } else {
                            dash_velocity = dv_r;
                            t = upto_r + (the_point.y - r_tr) * dash_velocity;
                        }
                    }
                }
            }
            float dash_length = dash_length_per_width / dash_period_per_width;
            float desired_dash_gap = dash_gap_per_width / dash_period_per_width;

            // Straight borders should start and end with a dash, so max_t is
            // reduced to cause this.
            max_t -= unrounded ? dash_length : 0.0;
            if (max_t >= 1.0) {
                // Adjust dash gap to evenly divide max_t
                float dash_count = floor(max_t);
                float dash_period = max_t / dash_count;
                border_color.a *= dash_alpha(t, dash_period, dash_length, dash_velocity, antialias_threshold);
            } else if (unrounded) {
                // When there isn't enough space for the full gap between the
                // two start / end dashes of a straight border, reduce gap to
                // make them fit.
                float dash_gap = max_t - dash_length;
                if (dash_gap > 0.0) {
                    float dash_period = dash_length + dash_gap;
                    border_color.a *= dash_alpha(t, dash_period, dash_length, dash_velocity, antialias_threshold);
                }
            }
        }

        if (is_glass_surface) {
            float2 n_dir = normalize(center_to_point + float2(1e-4, 1e-4));
            float top_left = pow(saturate(dot(n_dir, float2(-0.68, -0.73))), 1.7);
            float bot_right = pow(saturate(dot(n_dir, float2(0.68, 0.73))), 2.2);
            float rim_glow = top_left * 0.56 + bot_right * 0.28;
            float2 uv_rim = clamp(the_point / max(size, float2(1.0, 1.0)), 0.0, 1.0);
            float3 prism_rim = lerp(float3(0.84, 0.94, 1.0), float3(1.0, 0.88, 0.95), uv_rim.x);
            bool is_light_rim = (nb_flags.y > 0.5) || (dot(glass_bg.rgb, float3(0.299, 0.587, 0.114)) > 0.52);
            if (is_light_rim) {
                // On Light theme preserve crisp subtle dark hairline along flanks so borders don't vanish into white!
                float3 spec_border = lerp(float3(0.14, 0.18, 0.26), float3(1.0, 1.0, 1.0), saturate(top_left * 1.15));
                border_color.rgb = lerp(border_color.rgb, spec_border, 0.72);
                border_color.a = clamp(border_color.a * 0.65 + rim_glow * 0.34, 0.14, 0.78);
            } else {
                border_color.rgb = lerp(border_color.rgb, prism_rim, saturate(rim_glow * 0.85));
                border_color.a = clamp(border_color.a + rim_glow * 0.38, 0.0, 0.56);
            }
        }

        border_color.a *= saturate(antialias_threshold - inner_sdf);
        color = over(glass_bg, border_color);
    } else if (is_glass_surface) {
        color = glass_bg;
    }

    return color * float4(1.0, 1.0, 1.0, saturate(antialias_threshold - outer_sdf));
}

/*
**
**              Opaque quads
**
*/

struct OpaqueQuadFragmentInput {
    float4 position: SV_Position;
    nointerpolation float4 color: COLOR0;
};

OpaqueQuadFragmentInput opaque_quad_vertex(uint vertex_id: SV_VertexID, uint instance_id: SV_InstanceID) {
    uint quad_id = batch_start_index - instance_id;
    Quad quad = quads[quad_id];

    OpaqueQuadFragmentInput output;
    if (!is_opaque_rectangle(quad)) {
        output.position = CULLED_POSITION;
        output.color = float4(0.0, 0.0, 0.0, 0.0);
        return output;
    }

    float2 unit_vertex = float2(float(vertex_id & 1u), 0.5 * float(vertex_id & 2u));
    ClippedVertex vertex = clip_to_mask(unit_vertex, quad.bounds, quad.content_mask);

    output.position = to_device_position_impl(vertex.position);
    output.position.z = quad_depth(quad_id);
    output.color = hsla_to_rgba(quad.background.solid);
    return output;
}

float4 opaque_quad_fragment(OpaqueQuadFragmentInput input): SV_Target {
    return input.color;
}

/*
**
**              Shadows
**
*/

struct Shadow {
    uint order;
    float blur_radius;
    Bounds bounds;
    Corners corner_radii;
    Bounds content_mask;
    Hsla color;
    Bounds shape_bounds;
    Corners shape_corner_radii;
    uint inset;
    uint pad; // align to 8 bytes
};

struct PreparedBlurredRoundedRect {
    nointerpolation float4 shape: TEXCOORD1;
    nointerpolation float4 r1: TEXCOORD2;
    nointerpolation float4 exponent: TEXCOORD3;
    nointerpolation float4 scale: TEXCOORD4;
};

struct ShadowFragmentInput {
    nointerpolation uint shadow_id: TEXCOORD0;
    float4 position: SV_Position;
    nointerpolation float4 color: COLOR;
    PreparedBlurredRoundedRect blur;
};

StructuredBuffer<Shadow> shadows: register(t1);

float erf7(float x) {
    x = clamp(x, -10., 10.) * (2. / sqrt(M_PI_F));
    float xx = x * x;
    x = x + (0.24295 + (0.03395 + 0.0104 * xx) * xx) * (x * xx);
    return x / sqrt(1. + x * x);
}

// Raph Levien's blurred rounded rectangle approximation, whose blur s is sigma * sqrt(2):
// https://raphlinus.github.io/graphics/2020/04/21/blurred-rounded-rects.html
PreparedBlurredRoundedRect prepare_blurred_rounded_rect(float2 size, Corners corner_radii, float sigma) {
    float s = max(sigma * sqrt(2.), 1e-6);
    float s_inv = 1. / s;
    float min_edge = min(size.x, size.y);
    float r_max = 0.5 * min_edge;
    float4 radii = float4(corner_radii.top_left, corner_radii.top_right,
                          corner_radii.bottom_right, corner_radii.bottom_left);
    float4 r0 = min(sqrt(radii * radii + 1.15 * 1.15 * s * s), r_max);
    float4 r1 = min(sqrt(radii * radii + 4. * s * s), r_max);

    float2 half_extent = 0.5 * s_inv * size;
    float delta = 1.25 * s * (exp(-half_extent.x * half_extent.x) - exp(-half_extent.y * half_extent.y));
    float2 adjusted_size = float2(size.x + min(delta, 0.), size.y - max(delta, 0.));
    float4 peak = s_inv * 0.5 * (max(adjusted_size.x, adjusted_size.y) - 0.5 * radii);

    PreparedBlurredRoundedRect output;
    output.shape = float4(0.5 * adjusted_size, s_inv, min_edge);
    output.r1 = r1;
    output.exponent = 2. * r1 / r0;
    output.scale = 0.5 * float4(erf7(peak.x), erf7(peak.y), erf7(peak.z), erf7(peak.w));
    return output;
}

float pick_corner(float2 center_to_point, float4 values) {
    Corners corners = { values.x, values.y, values.z, values.w };
    return pick_corner_radius(center_to_point, corners);
}

float blurred_rounded_rect(float2 center_to_point, PreparedBlurredRoundedRect prepared) {
    float r1 = pick_corner(center_to_point, prepared.r1);
    float exponent = pick_corner(center_to_point, prepared.exponent);
    float scale = pick_corner(center_to_point, prepared.scale);
    float s_inv = prepared.shape.z;
    float min_edge = prepared.shape.w;

    float2 p0 = abs(center_to_point) - (prepared.shape.xy - r1);
    float2 p1 = max(p0, 0.);
    float d_pos;
    [branch] if (p1.x > 0. && p1.y > 0.) {
        d_pos = pow(pow(p1.x, exponent) + pow(p1.y, exponent), 1. / exponent);
    } else {
        d_pos = p1.x + p1.y;
    }

    float d_neg = min(max(p0.x, p0.y), 0.);
    float d = d_pos + d_neg - r1;
    return scale * (erf7(s_inv * (min_edge + d)) - erf7(s_inv * d));
}

ShadowFragmentInput shadow_vertex(uint vertex_id: SV_VertexID, uint instance_id: SV_InstanceID) {
    float2 unit_vertex = float2(float(vertex_id & 1u), 0.5 * float(vertex_id & 2u));
    uint shadow_id = batch_start_index + instance_id;
    Shadow shadow = shadows[shadow_id];

    ClippedVertex vertex = clip_to_mask(unit_vertex, shadow.bounds, shadow.content_mask);
    float4 device_position = to_device_position_impl(vertex.position);
    float4 color = hsla_to_rgba(shadow.color);

    ShadowFragmentInput output;
    output.position = device_position;
    output.color = color;
    output.shadow_id = shadow_id;
    // Standard CSS Gaussian sigma = blur_radius * 0.5 so shadows decay smoothly to ~0
    // inside shadow.bounds instead of clipping into a visible rectangular box around pills.
    output.blur = prepare_blurred_rounded_rect(shadow.shape_bounds.size, shadow.shape_corner_radii, shadow.blur_radius * 0.5);

    return output;
}

float4 shadow_fragment(ShadowFragmentInput input): SV_TARGET {
    Shadow shadow = shadows[input.shadow_id];

    float alpha;
    if (shadow.blur_radius == 0.) {
        float distance = quad_sdf(input.position.xy, shadow.shape_bounds, shadow.shape_corner_radii);
        alpha = saturate(0.5 - distance);
    } else {
        float2 center = shadow.shape_bounds.origin + shadow.shape_bounds.size / 2.;
        alpha = blurred_rounded_rect(input.position.xy - center, input.blur);
    }

    if (shadow.inset != 0u) {
        // The inset shadow is the complement of the (blurred) hole rect, clipped to the element.
        // `saturate(0.5 - d)` gives a 1-pixel antialiased edge: d <= -0.5 -> 1, d >= 0.5 -> 0.
        alpha = 1.0 - alpha;
        float element_distance = quad_sdf(input.position.xy, shadow.bounds, shadow.corner_radii);
        alpha *= saturate(0.5 - element_distance);
    }

    return input.color * float4(1., 1., 1., alpha);
}

/*
**
**              Path Tiles
**
*/

struct PathCurve {
    float2 p0;
    float2 p1;
    float2 a;
    float2 b;
    float sign;
    uint pad;
};

struct PathTile {
    uint paint;
    uint curve_start;
    uint curve_count;
    int backdrop;
    float2 top_left;
    float2 bottom_right;
    float2 reference;
    float2 curves_top_left;
    float2 curves_bottom_right;
};

struct PathPaint {
    Bounds bounds;
    Bounds content_mask;
    Background color;
    uint even_odd;
    uint pad;
};

StructuredBuffer<PathTile> path_tiles: register(t1);
StructuredBuffer<PathCurve> path_curves: register(t2);
StructuredBuffer<PathPaint> path_paints: register(t3);

struct PathTileFragmentInput {
    float4 position: SV_Position;
    nointerpolation uint tile_id: TEXCOORD0;
    nointerpolation float4 curve_box: TEXCOORD1;
    PreparedBackground background;
};

PathTileFragmentInput path_tile_vertex(uint vertex_id: SV_VertexID, uint tile_id: SV_InstanceID) {
    uint tile_index = batch_start_index + tile_id;
    PathTile tile = path_tiles[tile_index];
    PathPaint paint = path_paints[tile.paint];

    // Neighboring tiles store their shared edge as the same number, so clipping each corner on its
    // own gives them bit-identical edges, which the rasterizer neither overlaps nor leaves gaps
    // between. Interpolating from an origin and a size would not.
    float2 mask_top_left = paint.content_mask.origin;
    float2 mask_bottom_right = paint.content_mask.origin + paint.content_mask.size;
    float2 top_left = clamp(tile.top_left, mask_top_left, mask_bottom_right);
    float2 bottom_right = clamp(tile.bottom_right, top_left, mask_bottom_right);
    float2 position = float2(
        (vertex_id & 1u) != 0u ? bottom_right.x : top_left.x,
        (vertex_id & 2u) != 0u ? bottom_right.y : top_left.y);

    PathTileFragmentInput output;
    output.position = to_device_position_impl(position);
    output.tile_id = tile_index;
    output.curve_box = float4(tile.curves_top_left, tile.curves_bottom_right);
    output.background = prepare_background(paint.color);
    return output;
}

// Solves a*t^2 + b*t + c = 0 for the root in [0, 1] on a monotone piece.
float monotone_quadratic_root(float a, float b, float c, float direction) {
    float discriminant = max(b * b - 4.0 * a * c, 0.0);
    float denominator = b + direction * sqrt(discriminant);
    if (denominator == 0.0) {
        return 0.0;
    }
    return saturate(-2.0 * c / denominator);
}

// Coverage estimate adapted from https://github.com/EricLengyel/Slug/blob/be3c13eb7d63f9e8aa5c583e42d92c374cb91d98/SlugPixelShader.hlsl
// Copyright (c) 2017 Eric Lengyel.
// Licensed under the MIT license.

// Accumulates the curve's winding along the pixel's leftward and upward rays. Like Slug, a crossing
// within half a pixel of the center counts fractionally.
void add_curve_winding(PathCurve curve, float2 center, inout float2 winding, inout float2 weight) {
    float min_x = min(curve.p0.x, curve.p1.x);
    float max_x = max(curve.p0.x, curve.p1.x);

    [branch]
    if (curve.p0.y <= center.y && center.y < curve.p1.y) {
        [branch]
        if (max_x <= center.x - 0.5) {
            winding.x += curve.sign;
        } else {
            float t = monotone_quadratic_root(curve.a.y, curve.b.y, curve.p0.y - center.y, 1.0);
            float x = (curve.a.x * t + curve.b.x) * t + curve.p0.x;
            float distance = center.x - x;
            winding.x += curve.sign * saturate(distance + 0.5);
            weight.x = max(weight.x, saturate(1.0 - 2.0 * abs(distance)));
        }
    }

    [branch]
    if (min_x <= center.x && center.x < max_x) {
        float direction = curve.p1.x > curve.p0.x ? 1.0 : -1.0;
        [branch]
        if (curve.p1.y <= center.y - 0.5) {
            winding.y -= curve.sign * direction;
        } else if (curve.p0.y < center.y + 0.5) {
            float t = monotone_quadratic_root(curve.a.x, curve.b.x, curve.p0.x - center.x, direction);
            float y = (curve.a.y * t + curve.b.y) * t + curve.p0.y;
            float distance = center.y - y;
            winding.y -= curve.sign * direction * saturate(distance + 0.5);
            weight.y = max(weight.y, saturate(1.0 - 2.0 * abs(distance)));
        }
    }
}

// The backdrop gives the unlisted curves' winding along a leftward ray from the tile's reference
// corner. We need it at the current pixel, along both leftward and upward rays. Because paths are
// closed, chains of unlisted curves can only begin or end where a listed curve does. So, we can
// compute the winding at the current pixel by correcting the backdrop for each listed endpoint
// between its ray and the pixel.
void correct_for_endpoint(float2 endpoint, float step, float2 reference, float2 center,
                          inout float2 winding) {
    if (endpoint.x <= reference.x) {
        winding.x -= step * (float(endpoint.y <= center.y) - float(endpoint.y <= reference.y));
    }
    if (endpoint.y <= reference.y && endpoint.x <= center.x) {
        winding.y += step;
    }
}

float4 path_tile_fragment(PathTileFragmentInput input): SV_Target {
    float2 center = floor(input.position.xy) + 0.5;
    if (input.background.tag == 0u
        && (any(center < input.curve_box.xy) || any(center > input.curve_box.zw))) {
        return input.background.color0;
    }
    PathTile tile = path_tiles[input.tile_id];
    PathPaint paint = path_paints[tile.paint];

    float2 winding = float(tile.backdrop);
    float2 weight = float2(0.0, 0.0);
    [loop]
    for (uint i = 0u; i < tile.curve_count; i++) {
        PathCurve curve = path_curves[tile.curve_start + i];
        if (min(curve.p0.x, curve.p1.x) >= center.x + 0.5) {
            break;
        }
        if (curve.p0.y < center.y + 0.5) {
            add_curve_winding(curve, center, winding, weight);
            correct_for_endpoint(curve.p0, curve.sign, tile.reference, center, winding);
            correct_for_endpoint(curve.p1, -curve.sign, tile.reference, center, winding);
        }
    }

    // Weight the winding computed by each ray by its nearest crossing's distance from the pixel center,
    // using Slug's technique.
    float coverage = max(
        abs(dot(winding, weight)) / max(weight.x + weight.y, 1.0 / 65536.0),
        min(abs(winding.x), abs(winding.y)));
    coverage = paint.even_odd != 0u
        ? 1.0 - abs(1.0 - frac(coverage * 0.5) * 2.0)
        : saturate(coverage);

    if (coverage == 0.0) {
        return float4(0.0, 0.0, 0.0, 0.0);
    }

    float4 color =
        background_color(input.background, paint.color, paint.bounds, input.position.xy);
    return float4(color.rgb, color.a * coverage);
}

/*
**
**              Underlines
**
*/

struct Underline {
    uint order;
    uint pad;
    Bounds bounds;
    Bounds content_mask;
    Hsla color;
    float thickness;
    uint wavy;
};

struct UnderlineFragmentInput {
  nointerpolation uint underline_id: TEXCOORD0;
  float4 position: SV_Position;
  nointerpolation float4 color: COLOR;
};

StructuredBuffer<Underline> underlines: register(t1);

UnderlineFragmentInput underline_vertex(uint vertex_id: SV_VertexID, uint instance_id: SV_InstanceID) {
    float2 unit_vertex = float2(float(vertex_id & 1u), 0.5 * float(vertex_id & 2u));
    uint underline_id = batch_start_index + instance_id;
    Underline underline = underlines[underline_id];
    ClippedVertex vertex = clip_to_mask(unit_vertex, underline.bounds, underline.content_mask);
    float4 device_position = to_device_position_impl(vertex.position);
    float4 color = hsla_to_rgba(underline.color);

    UnderlineFragmentInput output;
    output.position = device_position;
    output.color = color;
    output.underline_id = underline_id | (underline.wavy == 0u ? SIMPLE_PRIMITIVE_FLAG : 0u);
    return output;
}

float4 underline_fragment(UnderlineFragmentInput input): SV_Target {
    const float WAVE_FREQUENCY = 2.0;
    const float WAVE_HEIGHT_RATIO = 0.8;

    if ((input.underline_id & SIMPLE_PRIMITIVE_FLAG) != 0u) {
        return input.color;
    }

    Underline underline = underlines[input.underline_id];
    float half_thickness = underline.thickness * 0.5;
    float2 origin = underline.bounds.origin;

    float2 st = ((input.position.xy - origin) / underline.bounds.size.y) - float2(0., 0.5);
    float frequency = (M_PI_F * WAVE_FREQUENCY * underline.thickness) / underline.bounds.size.y;
    float amplitude = (underline.thickness * WAVE_HEIGHT_RATIO) / underline.bounds.size.y;

    float sine = sin(st.x * frequency) * amplitude;
    float dSine = cos(st.x * frequency) * amplitude * frequency;
    float distance = (st.y - sine) / sqrt(1. + dSine * dSine);
    float distance_in_pixels = distance * underline.bounds.size.y;
    float distance_from_top_border = distance_in_pixels - half_thickness;
    float distance_from_bottom_border = distance_in_pixels + half_thickness;
    float alpha = saturate(
        0.5 - max(-distance_from_bottom_border, distance_from_top_border));
    return input.color * float4(1., 1., 1., alpha);
}

/*
**
**              Monochrome sprites
**
*/

struct MonochromeSprite {
    uint order;
    uint pad;
    AtlasTile tile;
    Bounds bounds;
    Bounds content_mask;
    Hsla color;
    TransformationMatrix transformation;
};

struct MonochromeSpriteFragmentInput {
    float4 position: SV_Position;
    float2 tile_position: POSITION;
    nointerpolation float4 color: COLOR;
    float4 clip_distance: SV_ClipDistance;
};

StructuredBuffer<MonochromeSprite> mono_sprites: register(t1);

MonochromeSpriteFragmentInput monochrome_sprite_vertex(uint vertex_id: SV_VertexID, uint instance_id: SV_InstanceID) {
    float2 unit_vertex = float2(float(vertex_id & 1u), 0.5 * float(vertex_id & 2u));
    uint sprite_id = batch_start_index + instance_id;
    MonochromeSprite sprite = mono_sprites[sprite_id];
    float4 device_position =
        to_device_position_transformed(unit_vertex, sprite.bounds, sprite.transformation);
    float4 clip_distance = distance_from_clip_rect_transformed(unit_vertex, sprite.bounds, sprite.content_mask, sprite.transformation);
    float2 tile_position = to_tile_position(unit_vertex, sprite.tile);
    float4 color = hsla_to_rgba(sprite.color);

    MonochromeSpriteFragmentInput output;
    output.position = device_position;
    output.tile_position = tile_position;
    output.color = color;
    output.clip_distance = clip_distance;
    return output;
}

// Adapted from https://github.com/microsoft/terminal/blob/1283c0f5b99a2961673249fa77c6b986efb5086c/src/renderer/atlas/dwrite.hlsl
// Copyright (c) Microsoft Corporation.
// Licensed under the MIT license.

float color_brightness(float3 color) {
    // REC. 601 luminance coefficients for perceived brightness
    return dot(color, float3(0.30f, 0.59f, 0.11f));
}

float light_on_dark_contrast(float enhancedContrast, float3 color) {
    float brightness = color_brightness(color);
    float multiplier = saturate(4.0f * (0.75f - brightness));
    return enhancedContrast * multiplier;
}

float enhance_contrast(float alpha, float k) {
    return alpha * (k + 1.0f) / (alpha * k + 1.0f);
}

float3 enhance_contrast3(float3 alpha, float k) {
    return alpha * (k + 1.0f) / (alpha * k + 1.0f);
}

float apply_alpha_correction(float a, float b, float4 g) {
    float brightness_adjustment = g.x * b + g.y;
    float correction = brightness_adjustment * a + (g.z * b + g.w);
    return a + a * (1.0f - a) * correction;
}

float3 apply_alpha_correction3(float3 a, float3 b, float4 g) {
    float3 brightness_adjustment = g.x * b + g.y;
    float3 correction = brightness_adjustment * a + (g.z * b + g.w);
    return a + a * (1.0f - a) * correction;
}

float apply_contrast_and_gamma_correction(float sample, float3 color, float enhanced_contrast_factor, float4 gamma_ratios) {
    float enhanced_contrast = light_on_dark_contrast(enhanced_contrast_factor, color);
    float brightness = color_brightness(color);

    float contrasted = enhance_contrast(sample, enhanced_contrast);
    return apply_alpha_correction(contrasted, brightness, gamma_ratios);
}

float3 apply_contrast_and_gamma_correction3(float3 sample, float3 color, float enhanced_contrast_factor, float4 gamma_ratios) {
    float enhanced_contrast = light_on_dark_contrast(enhanced_contrast_factor, color);

    float3 contrasted = enhance_contrast3(sample, enhanced_contrast);
    return apply_alpha_correction3(contrasted, color, gamma_ratios);
}

float4 monochrome_sprite_fragment(MonochromeSpriteFragmentInput input): SV_Target {
    float sample = t_sprite.Sample(s_sprite, input.tile_position).r;
    float alpha_corrected = apply_contrast_and_gamma_correction(sample, input.color.rgb, grayscale_enhanced_contrast, gamma_ratios);
    return float4(input.color.rgb, input.color.a * alpha_corrected);
}

MonochromeSpriteFragmentInput subpixel_sprite_vertex(uint vertex_id: SV_VertexID, uint instance_id: SV_InstanceID) {
    return monochrome_sprite_vertex(vertex_id, instance_id);
}

SubpixelSpriteFragmentOutput subpixel_sprite_fragment(MonochromeSpriteFragmentInput input) {
    float3 sample = t_sprite.Sample(s_sprite, input.tile_position).rgb;
    if (is_bgr) {
        sample = sample.bgr;
    }
    float3 alpha_corrected = apply_contrast_and_gamma_correction3(sample, input.color.rgb, subpixel_enhanced_contrast, gamma_ratios);

    SubpixelSpriteFragmentOutput output;
    output.foreground = float4(input.color.rgb, 1.0f);
    output.alpha = float4(input.color.a * alpha_corrected, 1.0f);
    return output;
}

/*
**
**              Polychrome sprites
**
*/

struct PolychromeSprite {
    uint order;
    uint pad;
    AtlasTile tile;
    uint grayscale;
    float opacity;
    Bounds bounds;
    Bounds content_mask;
    Corners corner_radii;
};

struct PolychromeSpriteFragmentInput {
    nointerpolation uint sprite_id: TEXCOORD0;
    float4 position: SV_Position;
    float2 tile_position: POSITION;
    nointerpolation float opacity: TEXCOORD1;
};

StructuredBuffer<PolychromeSprite> poly_sprites: register(t1);

PolychromeSpriteFragmentInput polychrome_sprite_vertex(uint vertex_id: SV_VertexID, uint instance_id: SV_InstanceID) {
    float2 unit_vertex = float2(float(vertex_id & 1u), 0.5 * float(vertex_id & 2u));
    uint sprite_id = batch_start_index + instance_id;
    PolychromeSprite sprite = poly_sprites[sprite_id];
    ClippedVertex vertex = clip_to_mask(unit_vertex, sprite.bounds, sprite.content_mask);
    float4 device_position = to_device_position_impl(vertex.position);

    float2 sample_uv = vertex.unit_vertex;
    bool is_ambient_cover = sprite.bounds.size.x >= 120.0
        && sprite.bounds.size.y >= 120.0
        && abs(sprite.bounds.origin.x - cov_rect.x) <= 2.5
        && abs(sprite.bounds.origin.y - cov_rect.y) <= 2.5
        && abs(sprite.bounds.size.x - cov_rect.z) <= 2.5
        && abs(sprite.bounds.size.y - cov_rect.w) <= 2.5;
    if (cov_transform.w > 0.5 && is_ambient_cover) {
        // Pure float subpixel zoom + fractional offset on the GPU (zero integer texel snapping).
        float scale = max(cov_transform.x, 1.0);
        float2 tile_size = max(float2(sprite.tile.bounds.size), float2(1.0, 1.0));
        float2 half_texel = 0.5 / tile_size;
        float max_shift_x = max(0.5 - 0.5 / scale - half_texel.x, 0.0);
        float max_shift_y = max(0.5 - 0.5 / scale - half_texel.y, 0.0);
        float2 offset = clamp(cov_transform.yz, -float2(max_shift_x, max_shift_y), float2(max_shift_x, max_shift_y));
        float2 local_uv = (vertex.unit_vertex - 0.5) / scale + 0.5 + offset;
        sample_uv = clamp(local_uv, half_texel, 1.0 - half_texel);
    }
    float2 tile_position = to_tile_position(sample_uv, sprite.tile);

    PolychromeSpriteFragmentInput output;
    output.position = device_position;
    output.tile_position = tile_position;
    bool has_panel_clip = cov_clip_params.y > 0.5 && is_ambient_cover;
    bool simple = !has_rounded_corners(sprite.corner_radii) && sprite.grayscale == 0u && !has_panel_clip;
    output.sprite_id = sprite_id | (simple ? SIMPLE_PRIMITIVE_FLAG : 0u);
    output.opacity = sprite.opacity;
    return output;
}

float4 polychrome_sprite_fragment(PolychromeSpriteFragmentInput input): SV_Target {
    float4 color = t_sprite.Sample(s_sprite, input.tile_position);
    if ((input.sprite_id & SIMPLE_PRIMITIVE_FLAG) != 0u) {
        return float4(color.rgb, color.a * input.opacity);
    }

    PolychromeSprite sprite = poly_sprites[input.sprite_id];
    if (sprite.grayscale != 0u) {
        color.rgb = dot(color.rgb, GRAYSCALE_FACTORS);
    }
    float distance = quad_sdf(input.position.xy, sprite.bounds, sprite.corner_radii);
    float alpha = input.opacity * saturate(0.5 - distance);
    if (cov_clip_params.y > 0.5
        && sprite.bounds.size.x >= 120.0
        && sprite.bounds.size.y >= 120.0
        && abs(sprite.bounds.origin.x - cov_rect.x) <= 2.5
        && abs(sprite.bounds.origin.y - cov_rect.y) <= 2.5
        && abs(sprite.bounds.size.x - cov_rect.z) <= 2.5
        && abs(sprite.bounds.size.y - cov_rect.w) <= 2.5) {
        Bounds clip_b;
        clip_b.origin = cov_clip.xy;
        clip_b.size = cov_clip.zw;
        float r = max(cov_clip_params.x, 0.0);
        Corners clip_r;
        clip_r.top_left = r;
        clip_r.top_right = r;
        clip_r.bottom_right = r;
        clip_r.bottom_left = r;
        float clip_dist = quad_sdf(input.position.xy, clip_b, clip_r);
        alpha *= saturate(0.5 - clip_dist);
    }
    color.a *= alpha;
    return color;
}

/*
**
**              Nimbus Living Backdrop & Kawase Blur
**
*/

struct NimbusFullscreenInput {
    float4 position : SV_Position;
    float2 uv : TEXCOORD0;
};

NimbusFullscreenInput nimbus_backdrop_vertex(uint vertex_id : SV_VertexID) {
    float2 pos = float2(
        (vertex_id == 2u) ? 3.0 : -1.0,
        (vertex_id == 0u) ? -3.0 : 1.0
    );
    NimbusFullscreenInput o;
    o.position = float4(pos, 0.0, 1.0);
    o.uv = float2((pos.x + 1.0) * 0.5, (1.0 - pos.y) * 0.5);
    return o;
}

float nb_hash12(float2 p) {
    float3 p3 = frac(float3(p.xyx) * 0.1031);
    p3 += dot(p3, p3.yzx + 33.33);
    return frac((p3.x + p3.y) * p3.z);
}

float3 nb_sample_cover_grid(float2 uv) {
    float2 g = clamp(uv, 0.0, 1.0) * 3.0;
    int x0 = clamp((int)floor(g.x), 0, 2);
    int y0 = clamp((int)floor(g.y), 0, 2);
    float2 f = g - float2((float)x0, (float)y0);
    // Smoothstep interpolation eliminates cell seams & yields a silky melted-artwork gradient.
    f = f * f * (3.0 - 2.0 * f);
    float3 c00 = nb_cover_grid[y0 * 4 + x0].rgb;
    float3 c10 = nb_cover_grid[y0 * 4 + x0 + 1].rgb;
    float3 c01 = nb_cover_grid[(y0 + 1) * 4 + x0].rgb;
    float3 c11 = nb_cover_grid[(y0 + 1) * 4 + x0 + 1].rgb;
    return lerp(lerp(c00, c10, f.x), lerp(c01, c11, f.x), f.y);
}

float4 nimbus_backdrop_fragment(NimbusFullscreenInput input) : SV_Target {
    float2 uv = input.uv;
    bool is_light = nb_flags.y >= 0.5;
    float t = nb_flags.z;
    float aspect = global_viewport_size.x / max(global_viewport_size.y, 1.0);
    float2 p = float2((uv.x - 0.5) * aspect, uv.y - 0.5);

    // Domain-warped flowing silk coordinates (smooth, calm VSync drift; gently livelier while playing)
    float play = saturate(nb_audio.w);
    float drift_mul = lerp(1.0, 1.38, play);
    float2 w = float2(
        sin(p.y * 2.1 + t * 0.22) * (0.28 * drift_mul) + cos(p.x * 1.4 - t * 0.16) * (0.22 * drift_mul),
        cos(p.x * 1.8 - t * 0.19) * (0.24 * drift_mul) + sin(p.y * 1.5 + t * 0.15) * (0.18 * drift_mul)
    );
    float2 wp = p + w * 0.92;

    float2 c1 = float2(-0.44 * aspect + sin(t * 0.15) * (0.26 * drift_mul), -0.30 + cos(t * 0.12) * (0.16 * drift_mul));
    float2 c2 = float2( 0.46 * aspect + cos(t * 0.14) * (0.28 * drift_mul), -0.16 + sin(t * 0.13) * (0.18 * drift_mul));
    float2 c3 = float2( 0.02 * aspect + sin(t * 0.10) * (0.34 * drift_mul),  0.32 + cos(t * 0.09) * (0.14 * drift_mul));

    float lobe1 = exp(-dot(wp - c1, wp - c1) * 1.05);
    float lobe2 = exp(-dot(wp - c2, wp - c2) * 1.15);
    float lobe3 = exp(-dot(wp - c3, wp - c3) * 1.20);

    float ribbon_d = abs(wp.y + sin(wp.x * 1.9 + t * 0.24) * (0.26 * drift_mul) + 0.06);
    float silk_boost = lerp(1.0, 1.42, play) + nb_audio.y * 0.22;
    float silk = exp(-ribbon_d * ribbon_d * 8.5) * (0.52 + 0.48 * cos(wp.x * 1.2 - t * 0.16)) * silk_boost;

    float mx = nb_optics.x;
    float my = nb_optics.y;
    bool has_ptr = mx >= 0.0 && my >= 0.0 && mx <= 1.0 && my <= 1.0;
    float2 m_pt = float2((mx - 0.5) * aspect, my - 0.5);
    float ptr_glow = has_ptr ? exp(-dot(p - m_pt, p - m_pt) * 8.0) : 0.0;

    float3 color;
    if (is_light) {
        // Airy pearlescent sky-linen base + calm iridescent silk ribbons for Light Liquid Glass refraction
        color = lerp(float3(0.895, 0.918, 0.962), float3(0.972, 0.978, 0.992), saturate(1.0 - uv.y * 0.85));
        color = lerp(color, float3(0.68, 0.79, 0.96), lobe1 * lerp(0.48, 0.58, play));
        color = lerp(color, float3(0.83, 0.75, 0.96), lobe2 * lerp(0.44, 0.54, play));
        color = lerp(color, float3(0.70, 0.87, 0.94), lobe3 * lerp(0.36, 0.46, play));
        color += float3(1.0, 1.0, 1.0) * (silk * 0.20);
        color = lerp(color, float3(0.46, 0.62, 0.92), ptr_glow * 0.36);
    } else {
        // Deep charcoal-obsidian studio palette + sculptural luminous ribbons
        color = lerp(float3(0.032, 0.036, 0.048), float3(0.058, 0.064, 0.088), saturate(1.0 - uv.y * 0.85));
        color += float3(0.066, 0.080, 0.132) * (lobe1 * lerp(0.80, 0.98, play));
        color += float3(0.086, 0.062, 0.122) * (lobe2 * lerp(0.70, 0.88, play));
        color += float3(0.048, 0.078, 0.110) * (lobe3 * lerp(0.56, 0.72, play));
        color += float3(0.24, 0.29, 0.42) * (silk * 0.17);
        color += float3(0.26, 0.31, 0.48) * (ptr_glow * 0.22);
    }

    // Current playing track: REAL 4x4 melted-cover gradient (Apple Music style) when available,
    // preserving exact top/bottom/left/right light beams, shadows, and color composition!
    // Falls back seamlessly to the 3-color silk lobes when no cover grid is active.
    float grid_w = saturate(nb_cover_grid[0].w);
    float c1_chroma = max(nb_cover_tint.r, max(nb_cover_tint.g, nb_cover_tint.b))
                    - min(nb_cover_tint.r, min(nb_cover_tint.g, nb_cover_tint.b));
    float c2_chroma = nb_cover_tint_2.a > 0.005
        ? max(nb_cover_tint_2.r, max(nb_cover_tint_2.g, nb_cover_tint_2.b))
          - min(nb_cover_tint_2.r, min(nb_cover_tint_2.g, nb_cover_tint_2.b))
        : 0.0;
    float c3_chroma = nb_cover_tint_3.a > 0.005
        ? max(nb_cover_tint_3.r, max(nb_cover_tint_3.g, nb_cover_tint_3.b))
          - min(nb_cover_tint_3.r, min(nb_cover_tint_3.g, nb_cover_tint_3.b))
        : 0.0;
    float cover_chroma = max(c1_chroma, max(c2_chroma, c3_chroma));
    float tint_w = smoothstep(0.05, 0.35, nb_cover_tint.a);
    float mono_k = tint_w * (1.0 - smoothstep(0.015, 0.06, cover_chroma));
    if (nb_cover_tint.a > 0.005) {
        float ca = saturate(nb_cover_tint.a);
        if (grid_w > 0.005) {
            // Very gentle organic breathing warp so the melted cover feels alive without shifting
            // its recognizable layout away from the real artwork.
            float2 g_drift = float2(
                sin(t * 0.16 + uv.y * 2.4) * 0.032 + cos(t * 0.11 - uv.x * 1.8) * 0.020,
                cos(t * 0.14 + uv.x * 2.1) * 0.028 + sin(t * 0.10 + uv.y * 1.9) * 0.018
            ) * lerp(0.75, 1.15, play);
            float2 guv_a = clamp(uv * 0.90 + 0.05 + g_drift, 0.0, 1.0);
            float2 guv_b = clamp(uv * 0.90 + 0.05 - g_drift * 0.65, 0.0, 1.0);
            // Wide soft spatial blend of the 4x4 grid mimics a deep Gaussian blur at zero texture cost.
            float3 g_col = nb_sample_cover_grid(guv_a) * 0.56
                         + nb_sample_cover_grid(guv_b) * 0.24
                         + nb_sample_cover_grid(clamp(guv_a + float2( 0.08, -0.05), 0.0, 1.0)) * 0.05
                         + nb_sample_cover_grid(clamp(guv_a + float2(-0.08,  0.05), 0.0, 1.0)) * 0.05
                         + nb_sample_cover_grid(clamp(guv_a + float2(-0.06, -0.08), 0.0, 1.0)) * 0.05
                         + nb_sample_cover_grid(clamp(guv_a + float2( 0.06,  0.08), 0.0, 1.0)) * 0.05;
            float g_lum = dot(g_col, GRAYSCALE_FACTORS);
            float3 g_chroma = lerp(float3(g_lum, g_lum, g_lum), g_col, (1.0 - mono_k) * 1.24);
            g_chroma = saturate(g_chroma);

            float3 cover_bg;
            if (is_light) {
                float3 pastel = lerp(float3(0.945, 0.948, 0.956), g_chroma, lerp(0.42, 0.20, mono_k));
                cover_bg = pastel + float3(1.0, 1.0, 1.0) * (silk * 0.08);
            } else {
                // Rich Apple-Music dark glass tone curve: keep dark cover shadows velvety dark
                // while colored highlights (pink beam, warm sand, teal mist) glow crisply!
                float target_lum = pow(max(g_lum, 0.0001), 1.32) * 0.34 + 0.036;
                float scale = target_lum / max(g_lum, 0.035);
                float3 dark_mapped = g_chroma * min(scale, 1.65);
                // Soft upper edge luminance & gentle vignette so edges frame the glass UI.
                float vig = saturate(1.0 - dot(p * float2(0.58, 0.72), p * float2(0.58, 0.72)) * 0.34);
                cover_bg = saturate(dark_mapped * lerp(0.76, 1.12, vig) + dark_mapped * (silk * 0.20));
            }
            color = lerp(color, cover_bg, saturate(grid_w * ca * 1.15));
        } else {
            float base_lum = dot(color, GRAYSCALE_FACTORS);
            color = lerp(color, float3(base_lum, base_lum, base_lum), tint_w * (is_light ? 0.85 : 0.96));
            float3 use_2 = nb_cover_tint_2.a > 0.005 ? nb_cover_tint_2.rgb : nb_cover_tint.rgb;
            float3 use_3 = nb_cover_tint_3.a > 0.005 ? nb_cover_tint_3.rgb : nb_cover_tint.rgb;
            float luma_1 = dot(nb_cover_tint.rgb, float3(0.299, 0.587, 0.114));
            float luma_2 = dot(use_2, float3(0.299, 0.587, 0.114));
            float luma_3 = dot(use_3, float3(0.299, 0.587, 0.114));
            float3 rich_1 = lerp(float3(luma_1, luma_1, luma_1), nb_cover_tint.rgb, 1.0 - mono_k);
            float3 rich_2 = lerp(float3(luma_2, luma_2, luma_2), use_2, 1.0 - mono_k);
            float3 rich_3 = lerp(float3(luma_3, luma_3, luma_3), use_3, 1.0 - mono_k);
            float w_sum = max(lobe1 + lobe2 + lobe3, 0.001);
            float3 grad_col = (rich_1 * lobe1 + rich_2 * lobe2 + rich_3 * lobe3) / w_sum;
            float3 silk_col = lerp(rich_1, rich_3, 0.5 + 0.5 * sin(wp.x * 1.4 - t * 0.18));
            float cover_bloom = lobe1 * 0.62 + lobe2 * 0.52 + lobe3 * 0.44 + silk * 0.28 + 0.14;
            if (is_light) {
                float3 pastel = lerp(float3(0.90, 0.90, 0.92), grad_col, lerp(0.90, 0.30, mono_k));
                float3 pastel_silk = lerp(float3(0.94, 0.94, 0.96), silk_col, lerp(0.84, 0.28, mono_k));
                color = lerp(color, pastel, saturate(ca * cover_bloom * 0.78));
                color = lerp(color, pastel_silk, saturate(ca * silk * 0.34));
            } else {
                float3 deep_base = base_lum * lerp(float3(1.0, 1.0, 1.0), rich_1 / max(luma_1, 0.12), 0.34 * (1.0 - mono_k));
                color = lerp(color, saturate(deep_base), tint_w * 0.80);
                color += rich_1 * (ca * (lobe1 * 0.28 + 0.03) * lerp(1.0, 0.72, mono_k));
                color += rich_2 * (ca * (lobe2 * 0.24) * lerp(1.0, 0.72, mono_k));
                color += rich_3 * (ca * (lobe3 * 0.20) * lerp(1.0, 0.72, mono_k));
                color += silk_col * (ca * silk * 0.13 * lerp(1.0, 0.75, mono_k));
            }
        }
    }
    // Neutralize any residual tint when the active cover is white/grey/B&W (R == G == B).
    if (mono_k > 0.001) {
        float bg_lum = dot(color, GRAYSCALE_FACTORS);
        color = lerp(color, float3(bg_lum, bg_lum, bg_lum), mono_k);
    }

    // Optional calm "My Wave" stage wash (audio-peak free)
    if (nb_wave_rect_uv.z > 0.001 && nb_wave_rect_uv.w > 0.001) {
        float2 wuv = (uv - nb_wave_rect_uv.xy) / nb_wave_rect_uv.zw;
        if (wuv.x >= 0.0 && wuv.x <= 1.0 && wuv.y >= 0.0 && wuv.y <= 1.0) {
            float w_aspect = (nb_wave_rect_uv.z * global_viewport_size.x) / max(nb_wave_rect_uv.w * global_viewport_size.y, 1.0);
            float wt = t * lerp(0.24, 0.46, nb_audio.w);
            float v_fade = smoothstep(0.0, 0.24, wuv.y) * (1.0 - smoothstep(0.48, 1.0, wuv.y));
            float h_fade = smoothstep(0.0, 0.16, wuv.x) * (1.0 - smoothstep(0.84, 1.0, wuv.x));
            float2 op = float2((wuv.x - 0.5) * w_aspect, wuv.y - 0.42);
            float2 oq = float2(
                sin(op.y * 1.9 + wt * 0.36) * 0.32 + cos(op.x * 1.2 - wt * 0.24) * 0.24,
                cos(op.x * 1.6 - wt * 0.28) * 0.22 + sin(op.y * 1.4 + wt * 0.22) * 0.16
            );
            float2 ow = op + oq * 0.72;
            float core = exp(-dot(ow * float2(0.55, 1.12), ow * float2(0.55, 1.12)) * 1.10);
            float ol_l = exp(-dot(op - float2(-0.55 + sin(wt * 0.22) * 0.22, 0.06), op - float2(-0.55 + sin(wt * 0.22) * 0.22, 0.06)) * 1.35);
            float ol_r = exp(-dot(op - float2( 0.55 + cos(wt * 0.19) * 0.22, 0.02), op - float2( 0.55 + cos(wt * 0.19) * 0.22, 0.02)) * 1.45);
            float osilk = pow(max(0.0, 0.5 + 0.5 * sin(ow.x * 2.2 - ow.y * 1.8 + wt * 0.52)), 2.8);
            float3 wcol;
            float wa;
            if (is_light) {
                wcol = float3(0.54, 0.68, 0.96) * (core * 0.58)
                    + float3(0.74, 0.62, 0.94) * (ol_l * 0.46)
                    + float3(0.52, 0.80, 0.94) * (ol_r * 0.42)
                    + float3(1.0, 1.0, 1.0) * (osilk * core * 0.24);
                wa = saturate((core * 0.40 + ol_l * 0.24 + ol_r * 0.22) * v_fade * h_fade);
            } else {
                wcol = float3(0.36, 0.48, 0.84) * (core * 0.48)
                    + float3(0.46, 0.34, 0.74) * (ol_l * 0.32 + ol_r * 0.28)
                    + float3(0.82, 0.88, 1.0) * (osilk * core * 0.16);
                wa = saturate((core * 0.66 + ol_l * 0.40 + ol_r * 0.34) * v_fade * h_fade);
            }
            color = lerp(color, saturate(color * 0.45 + wcol), wa);
        }
    }

    // Expanding liquid ripple on Like
    if (nb_audio.z > 0.001) {
        float lp = saturate(nb_audio.z);
        float ring_r = 0.08 + (1.0 - lp) * 1.25;
        float dist = length(p);
        float ring = exp(-pow((dist - ring_r) * 7.5, 2.0)) * lp * lp;
        float3 ring_col = is_light ? float3(0.35, 0.52, 0.88) : float3(0.88, 0.94, 1.0);
        color += ring_col * (ring * 0.26);
    }

    // Time-of-day ambient temperature shift
    if (nb_accent_secondary.a > 0.001) {
        color = saturate(color + nb_accent_secondary.rgb * nb_accent_secondary.a);
    }

    // Glass Mood Lens hover cover bloom
    if (nb_accent_primary.a > 0.002) {
        float ml_str = saturate(nb_accent_primary.a);
        float ml_bloom = exp(-dot(p, p) * 1.35) * 0.72 + 0.28;
        float3 ml_col = is_light ? lerp(float3(0.94, 0.94, 0.97), nb_accent_primary.rgb, 0.72) : (nb_accent_primary.rgb * 0.32);
        color = lerp(color, saturate(is_light ? ml_col : (color + ml_col)), ml_str * ml_bloom * (is_light ? 0.52 : 0.58));
    }

    // Static per-pixel dither (never time-varying) prevents gradient banding without screen shimmer.
    float grain = (nb_hash12(input.position.xy) - 0.5) * (is_light ? 0.005 : 0.007);
    color = saturate(color + grain);
    float a = saturate(nb_flags.w);
    return float4(color * a, a);
}

NimbusFullscreenInput nimbus_blur_vertex(uint vertex_id : SV_VertexID) {
    return nimbus_backdrop_vertex(vertex_id);
}

float4 nimbus_blur_fragment(NimbusFullscreenInput input) : SV_Target {
    float2 uv = input.uv;
    float2 d = nb_blur.xy * nb_blur.z;
    float3 sum = t_sprite.SampleLevel(s_sprite, clamp(uv, 0.002, 0.998), 0.0).rgb * 0.20;
    sum += t_sprite.SampleLevel(s_sprite, clamp(uv + float2(-d.x, -d.y), 0.002, 0.998), 0.0).rgb * 0.20;
    sum += t_sprite.SampleLevel(s_sprite, clamp(uv + float2( d.x, -d.y), 0.002, 0.998), 0.0).rgb * 0.20;
    sum += t_sprite.SampleLevel(s_sprite, clamp(uv + float2(-d.x,  d.y), 0.002, 0.998), 0.0).rgb * 0.20;
    sum += t_sprite.SampleLevel(s_sprite, clamp(uv + float2( d.x,  d.y), 0.002, 0.998), 0.0).rgb * 0.20;
    return float4(sum, 1.0);
}
