use bytemuck::{Pod, Zeroable};
use eframe::egui_wgpu::{self, wgpu};
use parking_lot::Mutex;
use std::collections::HashMap;
use std::sync::Arc;

const MAX_LIQUID_SURFACES: usize = 64;
const UNIFORM_STRIDE: u64 = 256;
const MAX_SCENE_TILES: usize = 32;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable, Default)]
pub struct GlassLiveTile {
    pub rect: [f32; 4],
    pub corners: [u32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct GlassSceneUniforms {
    pub mouse_pos: [f32; 2],
    pub tile_count: u32,
    pub _pad: u32,
    pub tiles: [GlassLiveTile; MAX_SCENE_TILES],
}

impl Default for GlassSceneUniforms {
    fn default() -> Self {
        Self {
            mouse_pos: [-1000.0, -1000.0],
            tile_count: 0,
            _pad: 0,
            tiles: [GlassLiveTile::default(); MAX_SCENE_TILES],
        }
    }
}

#[derive(Clone, Default)]
struct PendingSceneTiles {
    tiles: Vec<GlassLiveTile>,
}

/// Clears the per-frame list of artwork tiles behind floating Liquid Glass capsules.
pub fn begin_glass_scene_frame(ctx: &egui::Context) {
    ctx.data_mut(|d| {
        d.insert_temp(egui::Id::unique("rc_glass_scene_tiles"), PendingSceneTiles::default());
    });
}

/// Records a visible artwork tile's screen rect + packed 2x2 quadrant colors if it overlaps
/// the top or bottom Liquid Glass overlay zone, so `liquid_glass.wgsl` refracts real cover colors!
pub fn record_glass_backdrop_tile(ctx: &egui::Context, rect: egui::Rect, corners: [u32; 4]) {
    if rect.width() < 12.0 || rect.height() < 12.0 {
        return;
    }
    let screen = ctx.content_rect();
    let near_top = rect.top() < screen.top() + 112.0 && rect.bottom() > screen.top() - 20.0;
    let near_bottom = rect.bottom() > screen.bottom() - 148.0 && rect.top() < screen.bottom() + 20.0;
    if !near_top && !near_bottom {
        return;
    }
    ctx.data_mut(|d| {
        let state = d
            .get_temp_mut_or_default::<PendingSceneTiles>(egui::Id::unique("rc_glass_scene_tiles"));
        if state.tiles.len() < MAX_SCENE_TILES {
            state.tiles.push(GlassLiveTile {
                rect: [rect.left(), rect.top(), rect.width(), rect.height()],
                corners,
            });
        }
    });
}

fn collect_scene_uniforms(ctx: &egui::Context) -> GlassSceneUniforms {
    let mouse = ctx
        .input(|i| i.pointer.latest_pos())
        .map(|p| [p.x, p.y])
        .unwrap_or([-1000.0, -1000.0]);
    let pending = ctx
        .data(|d| d.get_temp::<PendingSceneTiles>(egui::Id::unique("rc_glass_scene_tiles")))
        .unwrap_or_default();
    let mut out = GlassSceneUniforms {
        mouse_pos: mouse,
        tile_count: pending.tiles.len().min(MAX_SCENE_TILES) as u32,
        _pad: 0,
        tiles: [GlassLiveTile::default(); MAX_SCENE_TILES],
    };
    for (i, t) in pending.tiles.iter().take(MAX_SCENE_TILES).enumerate() {
        out.tiles[i] = *t;
    }
    out
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct GlassUniforms {
    pub resolution: [f32; 2],
    pub time: f32,
    pub blur_strength: f32,
    pub accent_primary: [f32; 4],
    pub accent_secondary: [f32; 4],
    pub bg_tint: [f32; 4],
    pub frost_grain: f32,
    pub glow_intensity: f32,
    pub bass_energy: f32,
    pub has_texture: f32,
    pub like_pulse: f32,
    pub wave_intensity: f32,
    pub _pad0: [f32; 2],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct KawaseUniforms {
    texel_size: [f32; 2],
    offset: f32,
    _pad: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct GlassSurfaceUniforms {
    pub screen_size: [f32; 2],
    pub rect_origin: [f32; 2],
    pub rect_size: [f32; 2],
    pub corner_radius: f32,
    pub blur_amount: f32,
    pub tint_color: [f32; 4],
    pub accent_color: [f32; 4],
    pub refraction_strength: f32,
    pub dispersion: f32,
    pub rim_intensity: f32,
    pub bevel_px: f32,
    pub has_texture: f32,
    pub saturation: f32,
    pub time: f32,
    pub hover_t: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct WaveOrbUniforms {
    pub resolution: [f32; 2],
    pub time: f32,
    pub bass_energy: f32,
    pub mid_energy: f32,
    pub like_pulse: f32,
    pub is_playing: f32,
    pub corner_radius: f32,
    pub accent_primary: [f32; 4],
    pub accent_secondary: [f32; 4],
    pub bg_color: [f32; 4],
}

pub struct PendingBackdropUpload {
    pub id_tag: u64,
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

struct KawaseMipSet {
    sharp_view: wgpu::TextureView,
    mid_view: wgpu::TextureView,
    deep_view: wgpu::TextureView,
}

/// GPU resources for the Dual Kawase mipmap blur pyramid, Yandex-Music-style ambient backdrop,
/// and physical SDF Liquid Glass surface pipeline on DirectX 12 / Vulkan / GL.
pub struct GlassGpuResources {
    backdrop_pipeline: wgpu::RenderPipeline,
    backdrop_bgl: wgpu::BindGroupLayout,
    backdrop_uniform_buf: wgpu::Buffer,
    backdrop_bind_group: wgpu::BindGroup,

    kawase_down_pipeline: wgpu::RenderPipeline,
    kawase_up_pipeline: wgpu::RenderPipeline,
    kawase_bgl: wgpu::BindGroupLayout,

    surface_pipeline: wgpu::RenderPipeline,
    surface_bgl: wgpu::BindGroupLayout,
    surface_uniform_buf: wgpu::Buffer,
    scene_uniform_buf: wgpu::Buffer,
    surface_bind_group: wgpu::BindGroup,
    surface_slots: HashMap<u64, u32>,
    next_surface_slot: u32,
    current_frame_tag: u64,
    last_scene_frame_tag: u64,

    orb_pipeline: wgpu::RenderPipeline,
    orb_uniform_buf: wgpu::Buffer,
    orb_bind_group: wgpu::BindGroup,

    sampler: wgpu::Sampler,
    current_tex_tag: u64,
    pending_upload: Arc<Mutex<Option<PendingBackdropUpload>>>,
}

impl GlassGpuResources {
    pub fn register(
        render_state: &egui_wgpu::RenderState,
        pending_upload: Arc<Mutex<Option<PendingBackdropUpload>>>,
    ) {
        let device = &render_state.device;
        let queue = &render_state.queue;
        let target_format = render_state.target_format;

        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("rc_glass_sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            ..Default::default()
        });

        // 1. Dual Kawase downsample/upsample pyramid pipelines (run only on cover upload!).
        let kawase_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("rc_kawase_blur_shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shaders/kawase_blur.wgsl").into()),
        });
        let kawase_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("rc_kawase_bgl"),
            entries: &[
                uniform_entry(0, wgpu::ShaderStages::FRAGMENT, false),
                tex_entry(1),
                sampler_entry(2),
            ],
        });
        let kawase_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("rc_kawase_pl"),
            bind_group_layouts: &[Some(&kawase_bgl)],
            immediate_size: 0,
        });
        let kawase_down_pipeline = make_fs_pipeline(
            device,
            "rc_kawase_down_pl",
            &kawase_pl,
            &kawase_shader,
            "fs_downsample",
            wgpu::TextureFormat::Rgba8UnormSrgb,
            None,
        );
        let kawase_up_pipeline = make_fs_pipeline(
            device,
            "rc_kawase_up_pl",
            &kawase_pl,
            &kawase_shader,
            "fs_upsample",
            wgpu::TextureFormat::Rgba8UnormSrgb,
            None,
        );

        // 2. Backdrop ambient + Yandex Music aura pipeline.
        let backdrop_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("rc_glass_blur_shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shaders/glass_blur.wgsl").into()),
        });
        let backdrop_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("rc_glass_bgl"),
            entries: &[
                uniform_entry(0, wgpu::ShaderStages::VERTEX_FRAGMENT, false),
                tex_entry(1),
                tex_entry(2),
                tex_entry(3),
                sampler_entry(4),
            ],
        });
        let backdrop_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("rc_glass_pl"),
            bind_group_layouts: &[Some(&backdrop_bgl)],
            immediate_size: 0,
        });
        let backdrop_pipeline = make_fs_pipeline(
            device,
            "rc_glass_pipeline",
            &backdrop_pl,
            &backdrop_shader,
            "fs_main",
            target_format,
            Some(wgpu::BlendState::ALPHA_BLENDING),
        );
        let backdrop_uniform_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("rc_glass_uniforms"),
            size: std::mem::size_of::<GlassUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        // 3. Liquid Glass optical surface pipeline (dynamic-offset uniform buffer, up to 64 panels).
        let surface_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("rc_liquid_glass_shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shaders/liquid_glass.wgsl").into()),
        });
        let surface_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("rc_liquid_glass_bgl"),
            entries: &[
                uniform_entry(0, wgpu::ShaderStages::VERTEX_FRAGMENT, true),
                tex_entry(1),
                tex_entry(2),
                tex_entry(3),
                sampler_entry(4),
                uniform_entry(5, wgpu::ShaderStages::FRAGMENT, false),
            ],
        });
        let surface_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("rc_liquid_glass_pl"),
            bind_group_layouts: &[Some(&surface_bgl)],
            immediate_size: 0,
        });
        let surface_pipeline = make_fs_pipeline(
            device,
            "rc_liquid_glass_pipeline",
            &surface_pl,
            &surface_shader,
            "fs_main",
            target_format,
            Some(wgpu::BlendState::ALPHA_BLENDING),
        );
        let surface_uniform_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("rc_liquid_glass_uniforms"),
            size: UNIFORM_STRIDE * MAX_LIQUID_SURFACES as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let scene_uniform_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("rc_liquid_glass_scene_uniforms"),
            size: std::mem::size_of::<GlassSceneUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let fallback_pixels = [[18u8, 22, 34, 255]; 4].concat();
        let fallback_view = create_rgba_texture_view(device, queue, 2, 2, &fallback_pixels);
        let backdrop_bind_group = create_pyramid_bind_group(
            device,
            &backdrop_bgl,
            &backdrop_uniform_buf,
            None,
            &fallback_view,
            &fallback_view,
            &fallback_view,
            &sampler,
        );
        let surface_bind_group = create_surface_bind_group(
            device,
            &surface_bgl,
            &surface_uniform_buf,
            std::num::NonZeroU64::new(UNIFORM_STRIDE),
            &fallback_view,
            &fallback_view,
            &fallback_view,
            &sampler,
            &scene_uniform_buf,
        );

        // 4. Yandex-Music-style smooth fluid orb shader for "Моя волна".
        let orb_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("rc_my_wave_orb_shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shaders/my_wave_orb.wgsl").into()),
        });
        let orb_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("rc_my_wave_orb_bgl"),
            entries: &[uniform_entry(0, wgpu::ShaderStages::VERTEX_FRAGMENT, false)],
        });
        let orb_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("rc_my_wave_orb_pl"),
            bind_group_layouts: &[Some(&orb_bgl)],
            immediate_size: 0,
        });
        let orb_pipeline = make_fs_pipeline(
            device,
            "rc_my_wave_orb_pipeline",
            &orb_pl,
            &orb_shader,
            "fs_main",
            target_format,
            Some(wgpu::BlendState::ALPHA_BLENDING),
        );
        let orb_uniform_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("rc_my_wave_orb_uniforms"),
            size: std::mem::size_of::<WaveOrbUniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let orb_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("rc_my_wave_orb_bg"),
            layout: &orb_bgl,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: orb_uniform_buf.as_entire_binding(),
            }],
        });

        render_state
            .renderer
            .write()
            .callback_resources
            .insert(Self {
                backdrop_pipeline,
                backdrop_bgl,
                backdrop_uniform_buf,
                backdrop_bind_group,
                kawase_down_pipeline,
                kawase_up_pipeline,
                kawase_bgl,
                surface_pipeline,
                surface_bgl,
                surface_uniform_buf,
                scene_uniform_buf,
                surface_bind_group,
                surface_slots: HashMap::new(),
                next_surface_slot: 0,
                current_frame_tag: 0,
                last_scene_frame_tag: 0,
                orb_pipeline,
                orb_uniform_buf,
                orb_bind_group,
                sampler,
                current_tex_tag: 0,
                pending_upload,
            });
    }

    fn process_pending_upload(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
    ) -> Option<wgpu::CommandBuffer> {
        let up = self.pending_upload.lock().take()?;
        if up.id_tag == self.current_tex_tag
            || up.rgba.len() != (up.width as usize).saturating_mul(up.height as usize).saturating_mul(4)
        {
            return None;
        }
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("rc_kawase_pyramid_enc"),
        });
        let mips = build_kawase_pyramid(
            device,
            queue,
            &mut encoder,
            &self.kawase_bgl,
            &self.kawase_down_pipeline,
            &self.kawase_up_pipeline,
            &self.sampler,
            up.width,
            up.height,
            &up.rgba,
        );
        self.backdrop_bind_group = create_pyramid_bind_group(
            device,
            &self.backdrop_bgl,
            &self.backdrop_uniform_buf,
            None,
            &mips.sharp_view,
            &mips.mid_view,
            &mips.deep_view,
            &self.sampler,
        );
        self.surface_bind_group = create_surface_bind_group(
            device,
            &self.surface_bgl,
            &self.surface_uniform_buf,
            std::num::NonZeroU64::new(UNIFORM_STRIDE),
            &mips.sharp_view,
            &mips.mid_view,
            &mips.deep_view,
            &self.sampler,
            &self.scene_uniform_buf,
        );
        self.current_tex_tag = up.id_tag;
        Some(encoder.finish())
    }
}

fn uniform_entry(
    binding: u32,
    visibility: wgpu::ShaderStages,
    has_dynamic_offset: bool,
) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset,
            min_binding_size: None,
        },
        count: None,
    }
}

fn tex_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: true },
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        },
        count: None,
    }
}

fn sampler_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
        count: None,
    }
}

fn make_fs_pipeline(
    device: &wgpu::Device,
    label: &str,
    layout: &wgpu::PipelineLayout,
    shader: &wgpu::ShaderModule,
    fs_entry: &str,
    format: wgpu::TextureFormat,
    blend: Option<wgpu::BlendState>,
) -> wgpu::RenderPipeline {
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(label),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some("vs_main"),
            buffers: &[],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        },
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        fragment: Some(wgpu::FragmentState {
            module: shader,
            entry_point: Some(fs_entry),
            targets: &[Some(wgpu::ColorTargetState {
                format,
                blend,
                write_mask: wgpu::ColorWrites::ALL,
            })],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        }),
        multiview_mask: None,
        cache: None,
    })
}

fn create_rgba_texture_view(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    width: u32,
    height: u32,
    rgba: &[u8],
) -> wgpu::TextureView {
    let size = wgpu::Extent3d {
        width: width.max(1),
        height: height.max(1),
        depth_or_array_layers: 1,
    };
    let tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("rc_glass_src_tex"),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8UnormSrgb,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture: &tex,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        rgba,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(4 * width.max(1)),
            rows_per_image: Some(height.max(1)),
        },
        size,
    );
    tex.create_view(&wgpu::TextureViewDescriptor::default())
}

fn create_rt_view(device: &wgpu::Device, label: &str, width: u32, height: u32) -> wgpu::TextureView {
    let tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width: width.max(1),
            height: height.max(1),
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8UnormSrgb,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    tex.create_view(&wgpu::TextureViewDescriptor::default())
}

#[allow(clippy::too_many_arguments)]
fn run_kawase_pass(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    encoder: &mut wgpu::CommandEncoder,
    layout: &wgpu::BindGroupLayout,
    pipeline: &wgpu::RenderPipeline,
    sampler: &wgpu::Sampler,
    src_view: &wgpu::TextureView,
    dst_view: &wgpu::TextureView,
    src_w: u32,
    src_h: u32,
    offset: f32,
) {
    let ubuf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("rc_kawase_ubuf"),
        size: std::mem::size_of::<KawaseUniforms>() as u64,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let ku = KawaseUniforms {
        texel_size: [1.0 / src_w.max(1) as f32, 1.0 / src_h.max(1) as f32],
        offset,
        _pad: 0.0,
    };
    queue.write_buffer(&ubuf, 0, bytemuck::bytes_of(&ku));
    let bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("rc_kawase_pass_bg"),
        layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: ubuf.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::TextureView(src_view),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::Sampler(sampler),
            },
        ],
    });
    let mut rpass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("rc_kawase_pass"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: dst_view,
            resolve_target: None,
            depth_slice: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                store: wgpu::StoreOp::Store,
            },
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    rpass.set_pipeline(pipeline);
    rpass.set_bind_group(0, &bg, &[]);
    rpass.draw(0..3, 0..1);
}

#[allow(clippy::too_many_arguments)]
fn build_kawase_pyramid(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    encoder: &mut wgpu::CommandEncoder,
    layout: &wgpu::BindGroupLayout,
    down_pl: &wgpu::RenderPipeline,
    up_pl: &wgpu::RenderPipeline,
    sampler: &wgpu::Sampler,
    src_w: u32,
    src_h: u32,
    rgba: &[u8],
) -> KawaseMipSet {
    let w0 = src_w.max(8);
    let h0 = src_h.max(8);
    let w1 = (w0 / 2).max(4);
    let h1 = (h0 / 2).max(4);
    let w2 = (w1 / 2).max(4);
    let h2 = (h1 / 2).max(4);
    let w3 = (w2 / 2).max(2);
    let h3 = (h2 / 2).max(2);

    let src_view = create_rgba_texture_view(device, queue, src_w, src_h, rgba);
    let d1 = create_rt_view(device, "rc_kawase_d1", w1, h1);
    let d2 = create_rt_view(device, "rc_kawase_d2", w2, h2);
    let d3 = create_rt_view(device, "rc_kawase_d3", w3, h3);
    let mid_view = create_rt_view(device, "rc_kawase_mid", w1, h1);
    let deep_view = create_rt_view(device, "rc_kawase_deep", w2, h2);

    // Downsample chain: src -> 1/2 -> 1/4 -> 1/8
    run_kawase_pass(device, queue, encoder, layout, down_pl, sampler, &src_view, &d1, w0, h0, 1.5);
    run_kawase_pass(device, queue, encoder, layout, down_pl, sampler, &d1, &d2, w1, h1, 2.0);
    run_kawase_pass(device, queue, encoder, layout, down_pl, sampler, &d2, &d3, w2, h2, 2.5);

    // Upsample chain: 1/8 -> 1/4 (deep velvety blur) -> 1/2 (medium frosted blur)
    run_kawase_pass(device, queue, encoder, layout, up_pl, sampler, &d3, &deep_view, w3, h3, 2.2);
    run_kawase_pass(device, queue, encoder, layout, up_pl, sampler, &deep_view, &mid_view, w2, h2, 1.4);

    KawaseMipSet {
        sharp_view: src_view,
        mid_view,
        deep_view,
    }
}

#[allow(clippy::too_many_arguments)]
fn create_pyramid_bind_group(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    uniform_buf: &wgpu::Buffer,
    binding_size: Option<std::num::NonZeroU64>,
    sharp_view: &wgpu::TextureView,
    mid_view: &wgpu::TextureView,
    deep_view: &wgpu::TextureView,
    sampler: &wgpu::Sampler,
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("rc_glass_pyramid_bg"),
        layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: uniform_buf,
                    offset: 0,
                    size: binding_size,
                }),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::TextureView(sharp_view),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::TextureView(mid_view),
            },
            wgpu::BindGroupEntry {
                binding: 3,
                resource: wgpu::BindingResource::TextureView(deep_view),
            },
            wgpu::BindGroupEntry {
                binding: 4,
                resource: wgpu::BindingResource::Sampler(sampler),
            },
        ],
    })
}

pub struct GlassBackdropCallback {
    pub uniforms: GlassUniforms,
}

impl egui_wgpu::CallbackTrait for GlassBackdropCallback {
    fn prepare(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        _screen_descriptor: &egui_wgpu::ScreenDescriptor,
        _egui_encoder: &mut wgpu::CommandEncoder,
        resources: &mut egui_wgpu::CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        let Some(res) = resources.get_mut::<GlassGpuResources>() else {
            return Vec::new();
        };

        let cmd = res.process_pending_upload(device, queue);
        let mut u = self.uniforms;
        if res.current_tex_tag != 0 {
            u.has_texture = 1.0;
        }
        queue.write_buffer(&res.backdrop_uniform_buf, 0, bytemuck::bytes_of(&u));
        cmd.into_iter().collect()
    }

    fn paint(
        &self,
        _info: egui::PaintCallbackInfo,
        render_pass: &mut wgpu::RenderPass<'static>,
        resources: &egui_wgpu::CallbackResources,
    ) {
        let Some(res) = resources.get::<GlassGpuResources>() else {
            return;
        };
        render_pass.set_pipeline(&res.backdrop_pipeline);
        render_pass.set_bind_group(0, &res.backdrop_bind_group, &[]);
        render_pass.draw(0..3, 0..1);
    }
}

#[allow(clippy::too_many_arguments)]
fn create_surface_bind_group(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    uniform_buf: &wgpu::Buffer,
    binding_size: Option<std::num::NonZeroU64>,
    sharp_view: &wgpu::TextureView,
    mid_view: &wgpu::TextureView,
    deep_view: &wgpu::TextureView,
    sampler: &wgpu::Sampler,
    scene_buf: &wgpu::Buffer,
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("rc_liquid_glass_surface_bg"),
        layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                    buffer: uniform_buf,
                    offset: 0,
                    size: binding_size,
                }),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::TextureView(sharp_view),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::TextureView(mid_view),
            },
            wgpu::BindGroupEntry {
                binding: 3,
                resource: wgpu::BindingResource::TextureView(deep_view),
            },
            wgpu::BindGroupEntry {
                binding: 4,
                resource: wgpu::BindingResource::Sampler(sampler),
            },
            wgpu::BindGroupEntry {
                binding: 5,
                resource: scene_buf.as_entire_binding(),
            },
        ],
    })
}

pub struct LiquidGlassSurfaceCallback {
    pub surface_key: u64,
    pub frame_tag: u64,
    pub uniforms: GlassSurfaceUniforms,
    pub scene: GlassSceneUniforms,
}

impl egui_wgpu::CallbackTrait for LiquidGlassSurfaceCallback {
    fn prepare(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        _screen_descriptor: &egui_wgpu::ScreenDescriptor,
        _egui_encoder: &mut wgpu::CommandEncoder,
        resources: &mut egui_wgpu::CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        let Some(res) = resources.get_mut::<GlassGpuResources>() else {
            return Vec::new();
        };

        let cmd = res.process_pending_upload(device, queue);
        if res.current_frame_tag != self.frame_tag {
            res.current_frame_tag = self.frame_tag;
            res.surface_slots.clear();
            res.next_surface_slot = 0;
        }
        if res.last_scene_frame_tag != self.frame_tag {
            res.last_scene_frame_tag = self.frame_tag;
            queue.write_buffer(&res.scene_uniform_buf, 0, bytemuck::bytes_of(&self.scene));
        }
        let slot = if let Some(&existing) = res.surface_slots.get(&self.surface_key) {
            existing
        } else if (res.next_surface_slot as usize) < MAX_LIQUID_SURFACES {
            let s = res.next_surface_slot;
            res.next_surface_slot += 1;
            res.surface_slots.insert(self.surface_key, s);
            s
        } else {
            return cmd.into_iter().collect();
        };

        let mut u = self.uniforms;
        if res.current_tex_tag != 0 {
            u.has_texture = 1.0;
        }
        queue.write_buffer(
            &res.surface_uniform_buf,
            slot as u64 * UNIFORM_STRIDE,
            bytemuck::bytes_of(&u),
        );
        cmd.into_iter().collect()
    }

    fn paint(
        &self,
        _info: egui::PaintCallbackInfo,
        render_pass: &mut wgpu::RenderPass<'static>,
        resources: &egui_wgpu::CallbackResources,
    ) {
        let Some(res) = resources.get::<GlassGpuResources>() else {
            return;
        };
        let Some(&slot) = res.surface_slots.get(&self.surface_key) else {
            return;
        };
        render_pass.set_pipeline(&res.surface_pipeline);
        render_pass.set_bind_group(
            0,
            &res.surface_bind_group,
            &[slot * UNIFORM_STRIDE as u32],
        );
        render_pass.draw(0..3, 0..1);
    }
}

/// Visual parameters for a GPU-accelerated Liquid Glass UI surface.
#[derive(Clone, Copy)]
pub struct LiquidGlassParams {
    pub key: u64,
    pub corner_radius: f32,
    pub blur_amount: f32,
    pub tint: [f32; 4],
    pub accent: egui::Color32,
    pub refraction: f32,
    pub dispersion: f32,
    pub rim_intensity: f32,
    pub bevel_px: f32,
    pub saturation: f32,
    pub hover_t: f32,
}

impl LiquidGlassParams {
    pub fn obsidian_panel(key: u64, corner_radius: f32, accent: egui::Color32, tint_alpha: f32) -> Self {
        Self {
            key,
            corner_radius,
            blur_amount: 0.78,
            // Cool smoked graphite crystal matching Apple HIG / liquidglassdesign.com
            tint: [0.09, 0.10, 0.135, tint_alpha.clamp(0.38, 0.68)],
            accent,
            refraction: 0.95,
            dispersion: 0.35,
            rim_intensity: 0.95,
            bevel_px: 18.0,
            // Repurposed in refined shader as crisp frosted center opacity floor (prevents text bleed-through!).
            saturation: 0.86,
            hover_t: 0.0,
        }
    }
}

/// Paints a true Liquid Glass optical surface underneath widgets inside `rect` when GPU glass
/// is enabled; falls back cleanly to a tinted frosted rect otherwise.
pub fn paint_liquid_glass_rect(
    ctx: &egui::Context,
    painter: &egui::Painter,
    rect: egui::Rect,
    params: LiquidGlassParams,
) {
    if rect.width() < 8.0 || rect.height() < 8.0 {
        return;
    }
    let is_light = ctx
        .data(|d| d.get_temp::<bool>(egui::Id::unique("rc_is_light_theme")))
        .unwrap_or(false);
    let gpu_on = ctx
        .data(|d| d.get_temp::<bool>(egui::Id::unique("rc_glass_gpu_active")))
        .unwrap_or(false);
    if !gpu_on {
        let fill = if is_light {
            egui::Color32::from_rgba_unmultiplied(248, 250, 254, 224)
        } else {
            egui::Color32::from_rgba_unmultiplied(
                (params.tint[0] * 255.0) as u8,
                (params.tint[1] * 255.0) as u8,
                (params.tint[2] * 255.0) as u8,
                (params.tint[3] * 255.0).clamp(0.0, 245.0) as u8,
            )
        };
        let cr = egui::CornerRadius::same(params.corner_radius.clamp(0.0, 64.0) as u8);
        painter.rect_filled(rect, cr, fill);
        painter.rect_stroke(
            rect,
            cr,
            egui::Stroke::new(
                1.0,
                if is_light {
                    egui::Color32::from_rgba_unmultiplied(20, 28, 48, 26)
                } else {
                    egui::Color32::from_rgba_unmultiplied(255, 255, 255, (params.rim_intensity * 32.0) as u8)
                },
            ),
            egui::StrokeKind::Inside,
        );
        return;
    }

    let screen = ctx.content_rect();
    let time = ctx.input(|i| i.time as f32);
    let frame_tag = ctx.cumulative_pass_nr();
    let uniforms = GlassSurfaceUniforms {
        screen_size: [screen.width().max(1.0), screen.height().max(1.0)],
        rect_origin: [rect.left(), rect.top()],
        rect_size: [rect.width(), rect.height()],
        corner_radius: params.corner_radius,
        blur_amount: params.blur_amount,
        tint_color: params.tint,
        accent_color: [
            params.accent.r() as f32 / 255.0,
            params.accent.g() as f32 / 255.0,
            params.accent.b() as f32 / 255.0,
            if is_light { 1.0 } else { 0.0 },
        ],
        refraction_strength: params.refraction,
        dispersion: params.dispersion,
        rim_intensity: params.rim_intensity,
        bevel_px: params.bevel_px,
        has_texture: 0.0,
        saturation: params.saturation,
        time,
        hover_t: params.hover_t,
    };
    let scene = collect_scene_uniforms(ctx);
    painter.add(egui_wgpu::Callback::new_paint_callback(
        rect,
        LiquidGlassSurfaceCallback {
            surface_key: params.key,
            frame_tag,
            uniforms,
            scene,
        },
    ));
}

pub struct MyWaveOrbCallback {
    pub uniforms: WaveOrbUniforms,
}

impl egui_wgpu::CallbackTrait for MyWaveOrbCallback {
    fn prepare(
        &self,
        _device: &wgpu::Device,
        queue: &wgpu::Queue,
        _screen_descriptor: &egui_wgpu::ScreenDescriptor,
        _egui_encoder: &mut wgpu::CommandEncoder,
        resources: &mut egui_wgpu::CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        let Some(res) = resources.get::<GlassGpuResources>() else {
            return Vec::new();
        };
        queue.write_buffer(&res.orb_uniform_buf, 0, bytemuck::bytes_of(&self.uniforms));
        Vec::new()
    }

    fn paint(
        &self,
        _info: egui::PaintCallbackInfo,
        render_pass: &mut wgpu::RenderPass<'static>,
        resources: &egui_wgpu::CallbackResources,
    ) {
        let Some(res) = resources.get::<GlassGpuResources>() else {
            return;
        };
        render_pass.set_pipeline(&res.orb_pipeline);
        render_pass.set_bind_group(0, &res.orb_bind_group, &[]);
        render_pass.draw(0..3, 0..1);
    }
}

/// Paints the smooth continuous Yandex-Music-style liquid aura shader inside `rect`.
#[allow(clippy::too_many_arguments)]
pub fn paint_my_wave_orb(
    ctx: &egui::Context,
    painter: &egui::Painter,
    rect: egui::Rect,
    corner_radius: f32,
    accent_primary: egui::Color32,
    accent_secondary: egui::Color32,
    bg_color: egui::Color32,
    bass_energy: f32,
    mid_energy: f32,
    like_pulse: f32,
    is_playing: bool,
) {
    if rect.width() < 16.0 || rect.height() < 16.0 {
        return;
    }
    let gpu_on = ctx
        .data(|d| d.get_temp::<bool>(egui::Id::unique("rc_glass_gpu_active")))
        .unwrap_or(false);
    if !gpu_on {
        let cr = egui::CornerRadius::same(corner_radius.clamp(0.0, 48.0) as u8);
        painter.rect_filled(rect, cr, bg_color);
        painter.rect_filled(rect, cr, accent_primary.gamma_multiply(0.14));
        return;
    }
    let is_light = ctx
        .data(|d| d.get_temp::<bool>(egui::Id::unique("rc_is_light_theme")))
        .unwrap_or(false);
    let time = ctx.input(|i| i.time as f32);
    let uniforms = WaveOrbUniforms {
        resolution: [rect.width(), rect.height()],
        time,
        bass_energy: bass_energy.clamp(0.0, 1.0),
        mid_energy: mid_energy.clamp(0.0, 1.0),
        like_pulse: like_pulse.clamp(0.0, 1.0),
        is_playing: if is_playing { 1.0 } else { 0.0 },
        corner_radius,
        accent_primary: [
            accent_primary.r() as f32 / 255.0,
            accent_primary.g() as f32 / 255.0,
            accent_primary.b() as f32 / 255.0,
            1.0,
        ],
        accent_secondary: [
            accent_secondary.r() as f32 / 255.0,
            accent_secondary.g() as f32 / 255.0,
            accent_secondary.b() as f32 / 255.0,
            1.0,
        ],
        bg_color: [
            bg_color.r() as f32 / 255.0,
            bg_color.g() as f32 / 255.0,
            bg_color.b() as f32 / 255.0,
            if is_light { 1.0 } else { 0.0 },
        ],
    };
    painter.add(egui_wgpu::Callback::new_paint_callback(
        rect,
        MyWaveOrbCallback { uniforms },
    ));
}
