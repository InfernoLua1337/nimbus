struct KawaseUniforms {
    texel_size: vec2<f32>,
    offset: f32,
    _pad: f32,
};

@group(0) @binding(0) var<uniform> u: KawaseUniforms;
@group(0) @binding(1) var src_tex: texture_2d<f32>;
@group(0) @binding(2) var src_samp: sampler;

struct VsOut {
    @builtin(position) pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) idx: u32) -> VsOut {
    var positions = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -3.0),
        vec2<f32>(-1.0,  1.0),
        vec2<f32>( 3.0,  1.0),
    );
    let p = positions[idx];
    var out: VsOut;
    out.pos = vec4<f32>(p, 0.0, 1.0);
    out.uv = vec2<f32>((p.x + 1.0) * 0.5, (1.0 - p.y) * 0.5);
    return out;
}

// Dual Kawase 5-tap downsample (wide, silky, zero ringing, hardware bilinear).
@fragment
fn fs_downsample(in: VsOut) -> @location(0) vec4<f32> {
    let uv = in.uv;
    let d = u.texel_size * u.offset;
    var sum = textureSample(src_tex, src_samp, uv) * 4.0;
    sum += textureSample(src_tex, src_samp, uv + vec2<f32>(-d.x, -d.y));
    sum += textureSample(src_tex, src_samp, uv + vec2<f32>( d.x, -d.y));
    sum += textureSample(src_tex, src_samp, uv + vec2<f32>(-d.x,  d.y));
    sum += textureSample(src_tex, src_samp, uv + vec2<f32>( d.x,  d.y));
    return sum * (1.0 / 8.0);
}

// Dual Kawase 8-tap tent upsample for smooth wide bokeh without banding.
@fragment
fn fs_upsample(in: VsOut) -> @location(0) vec4<f32> {
    let uv = in.uv;
    let d = u.texel_size * u.offset;
    var sum = vec4<f32>(0.0);
    sum += textureSample(src_tex, src_samp, uv + vec2<f32>(-d.x * 2.0, 0.0));
    sum += textureSample(src_tex, src_samp, uv + vec2<f32>(-d.x,  d.y)) * 2.0;
    sum += textureSample(src_tex, src_samp, uv + vec2<f32>(0.0,  d.y * 2.0));
    sum += textureSample(src_tex, src_samp, uv + vec2<f32>( d.x,  d.y)) * 2.0;
    sum += textureSample(src_tex, src_samp, uv + vec2<f32>( d.x * 2.0, 0.0));
    sum += textureSample(src_tex, src_samp, uv + vec2<f32>( d.x, -d.y)) * 2.0;
    sum += textureSample(src_tex, src_samp, uv + vec2<f32>(0.0, -d.y * 2.0));
    sum += textureSample(src_tex, src_samp, uv + vec2<f32>(-d.x, -d.y)) * 2.0;
    return sum * (1.0 / 12.0);
}
