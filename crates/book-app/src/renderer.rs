use std::collections::HashMap;
use std::sync::Arc;

use anyhow::{Context, Result, anyhow};
use book_core::{
    HighlightColor, MipLevel, ReadingMood, TextHighlight, TextRect, build_mip_chain_box,
};
use bytemuck::{Pod, Zeroable};
use glam::{Mat4, Vec3};
use image::RgbaImage;
use wgpu::util::DeviceExt;
use winit::window::Window;

use crate::mesh::{
    PageGridVertex, SolidVertex, StackMetrics, build_book_scene_geometry, build_page_grid,
};
use crate::overlay::OverlayVertex;
use crate::settings::{CameraState, ReadingSettings};
use crate::textures::{
    BookplateData, WALNUT_TEX_SIZE, generate_endpaper_texture, generate_walnut_textures,
};

/// Outcome of attempting to render a frame.
pub enum RenderOutcome {
    Rendered,
    Reconfigure,
}

#[repr(C)]
#[derive(Copy, Clone, Debug, Pod, Zeroable)]
struct SceneUniform {
    view_proj: [[f32; 4]; 4],
    light_view_proj: [[f32; 4]; 4],
    camera_pos: [f32; 4],
    light_dir: [f32; 4],
    light_color: [f32; 4],
    ambient_color: [f32; 4],
    lamp_pos: [f32; 4],
}

#[repr(C)]
#[derive(Copy, Clone, Debug, Pod, Zeroable)]
struct PageUniform {
    /// x: page_w, y: page_h, z: y_right, w: y_left
    dims: [f32; 4],
    /// x: curl_t ∈ [0, 1], y: curl_strength, z: drag_bias ∈ [-1, 1], w: spine_arch
    curl: [f32; 4],
    /// rgb: paper tint, w: surface kind (`0.0` = PDF page, `1.0` = botanical endpaper)
    paper_tint: [f32; 4],
}

#[repr(C)]
#[derive(Copy, Clone, Debug, Pod, Zeroable)]
struct PostUniform {
    /// x: exposure, y: vignette_strength, z: needs_manual_srgb, w: unused
    params: [f32; 4],
}

/// Parameters describing the current frame's 3D book state.
#[derive(Clone, Copy, Debug)]
pub struct BookFrame {
    pub page_aspect: f32,
    pub total_pages: usize,
    /// Number of pages sitting on the left stack (controls dynamic thickness).
    pub left_stack_pages: f32,
    /// Static page drawn on the left stack.
    pub left_page: Option<usize>,
    /// Static page drawn on the right stack.
    pub right_page: Option<usize>,
    /// Active turning sheet: `(front_page, back_page, curl_t, drag_bias)`.
    pub turning_page: Option<(Option<usize>, Option<usize>, f32, f32)>,
    pub settings: ReadingSettings,
    pub camera: CameraState,
}

struct PageTexture {
    view: wgpu::TextureView,
    width: u32,
    height: u32,
}

const MAX_SELECTION_RECTS: usize = 256;

#[repr(C)]
#[derive(Copy, Clone, Debug, Pod, Zeroable)]
struct SelectionUniform {
    count: [u32; 4],
    rects: [[f32; 4]; MAX_SELECTION_RECTS],
}

impl Default for SelectionUniform {
    fn default() -> Self {
        Self {
            count: [0; 4],
            rects: [[0.0; 4]; MAX_SELECTION_RECTS],
        }
    }
}

/// GPU storage-buffer entry matching `InkHighlightRect` in `shaders/page_curl.wgsl`.
#[repr(C)]
#[derive(Copy, Clone, Debug, Pod, Zeroable)]
struct InkHighlightRectGpu {
    uv: [f32; 4],
    color: [f32; 4],
}

/// Dynamically growing read-only GPU storage buffer for archival page ink highlights.
struct InkHighlightBuffer {
    buffer: wgpu::Buffer,
    cap_rects: usize,
    label: String,
}

impl InkHighlightBuffer {
    const INITIAL_CAP: usize = 64;

    fn new(device: &wgpu::Device, label: &str) -> Self {
        let byte_size = 16 + Self::INITIAL_CAP * std::mem::size_of::<InkHighlightRectGpu>();
        let zeros = vec![0u8; byte_size];
        let buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some(label),
            contents: &zeros,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        });
        Self {
            buffer,
            cap_rects: Self::INITIAL_CAP,
            label: label.to_string(),
        }
    }

    fn write(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        entries: &[InkHighlightRectGpu],
    ) {
        let count = entries.len();
        if count == 0 {
            let zero = [0u32; 4];
            queue.write_buffer(&self.buffer, 0, bytemuck::bytes_of(&zero));
            return;
        }
        if count > self.cap_rects {
            let new_cap = count.next_power_of_two().max(Self::INITIAL_CAP);
            let byte_size = 16 + new_cap * std::mem::size_of::<InkHighlightRectGpu>();
            let zeros = vec![0u8; byte_size];
            self.buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some(&self.label),
                contents: &zeros,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            });
            self.cap_rects = new_cap;
        }
        let header = [count as u32, 0u32, 0u32, 0u32];
        queue.write_buffer(&self.buffer, 0, bytemuck::bytes_of(&header));
        queue.write_buffer(&self.buffer, 16, bytemuck::cast_slice(entries));
    }
}

struct PageDrawSlot {
    uniform_buffer: wgpu::Buffer,
    selection_buffer: wgpu::Buffer,
}

/// 3D `wgpu` renderer with wooden desk, dynamic page stacks, and WGSL page-curl shader.
pub struct BookRenderer {
    surface: Option<wgpu::Surface<'static>>,
    #[cfg(feature = "demo-capture")]
    offscreen_tex: Option<wgpu::Texture>,
    #[cfg(feature = "demo-capture")]
    offscreen_view: Option<wgpu::TextureView>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    config: wgpu::SurfaceConfiguration,
    depth_view: wgpu::TextureView,
    hdr_msaa_view: wgpu::TextureView,
    hdr_resolve_view: wgpu::TextureView,

    scene_uniform_buffer: wgpu::Buffer,
    scene_bind_group: wgpu::BindGroup,
    shadow_scene_bind_group: wgpu::BindGroup,
    shadow_view: wgpu::TextureView,
    shadow_solid_pipeline: wgpu::RenderPipeline,
    shadow_page_pipeline: wgpu::RenderPipeline,

    solid_pipeline: wgpu::RenderPipeline,
    walnut_bind_group: wgpu::BindGroup,
    solid_vertex_buffer: wgpu::Buffer,
    solid_index_buffer: wgpu::Buffer,
    solid_index_count: u32,
    last_stack_key: (u32, u32, u32, u32, u32),
    last_stack_metrics: StackMetrics,

    page_pipeline: wgpu::RenderPipeline,
    page_bgl: wgpu::BindGroupLayout,
    page_sampler: wgpu::Sampler,
    page_grid_vb: wgpu::Buffer,
    page_grid_ib: wgpu::Buffer,
    page_grid_index_count: u32,
    slot_left: PageDrawSlot,
    slot_right: PageDrawSlot,
    slot_turn: PageDrawSlot,
    ink_left: InkHighlightBuffer,
    ink_right: InkHighlightBuffer,
    ink_turn_front: InkHighlightBuffer,
    ink_turn_back: InkHighlightBuffer,
    ink_empty: InkHighlightBuffer,

    post_pipeline: wgpu::RenderPipeline,
    post_bgl: wgpu::BindGroupLayout,
    post_sampler: wgpu::Sampler,
    post_uniform_buffer: wgpu::Buffer,
    post_bind_group: wgpu::BindGroup,

    placeholder_view: wgpu::TextureView,
    blank_paper_view: wgpu::TextureView,
    endpaper_plain_view: wgpu::TextureView,
    endpaper_ex_libris_view: wgpu::TextureView,
    white_overlay_view: wgpu::TextureView,
    overlay_pipeline: wgpu::RenderPipeline,
    page_highlights: HashMap<usize, wgpu::TextureView>,
    page_textures: HashMap<usize, PageTexture>,
    egui_renderer: egui_wgpu::Renderer,
    last_view_proj: Mat4,
    last_page_dims: (f32, f32, f32, f32),
}

const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;
const HDR_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
const OVERLAY_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
const OVERLAY_WIDTH: u32 = 1024;
const OVERLAY_HEIGHT: u32 = 1440;
const MSAA_SAMPLES: u32 = 4;
const SHADOW_MAP_SIZE: u32 = 2048;
const PAGE_HEIGHT: f32 = 1.62;
const COVER_HEIGHT: f32 = 0.036;
const SPINE_ARCH: f32 = 0.056;
const GRID_SUBDIVISIONS: u32 = 48;

impl BookRenderer {
    pub fn new(window: Arc<Window>) -> Result<Self> {
        let size = window.inner_size();
        Self::init_internal(Some(window), size.width.max(1), size.height.max(1))
    }

    #[cfg(feature = "demo-capture")]
    pub fn new_offscreen(width: u32, height: u32) -> Result<Self> {
        Self::init_internal(None, width.max(1), height.max(1))
    }

    fn init_internal(window: Option<Arc<Window>>, width: u32, height: u32) -> Result<Self> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: wgpu::Backends::PRIMARY,
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        });

        let surface = match window {
            Some(win) => Some(
                instance
                    .create_surface(win)
                    .context("failed to create wgpu surface")?,
            ),
            None => None,
        };

        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: surface.as_ref(),
            force_fallback_adapter: false,
            apply_limit_buckets: false,
        }))
        .context("failed to find a compatible GPU adapter (Vulkan/Metal/DX12)")?;

        log::info!(
            "using GPU adapter: {} ({:?})",
            adapter.get_info().name,
            adapter.get_info().backend
        );

        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("bifolia device"),
            ..Default::default()
        }))
        .context("failed to request GPU device")?;

        let (config, _is_offscreen) = if let Some(ref surf) = surface {
            let surface_caps = surf.get_capabilities(&adapter);
            let surface_format = surface_caps
                .formats
                .iter()
                .copied()
                .find(wgpu::TextureFormat::is_srgb)
                .or_else(|| surface_caps.formats.first().copied())
                .ok_or_else(|| anyhow!("surface reported no supported texture formats"))?;

            let present_mode = if surface_caps
                .present_modes
                .contains(&wgpu::PresentMode::AutoVsync)
            {
                wgpu::PresentMode::AutoVsync
            } else {
                wgpu::PresentMode::Fifo
            };

            let alpha_mode = surface_caps
                .alpha_modes
                .first()
                .copied()
                .unwrap_or(wgpu::CompositeAlphaMode::Opaque);

            let cfg = wgpu::SurfaceConfiguration {
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                format: surface_format,
                width,
                height,
                present_mode,
                alpha_mode,
                view_formats: vec![],
                desired_maximum_frame_latency: 2,
                color_space: wgpu::SurfaceColorSpace::default(),
            };
            surf.configure(&device, &cfg);
            (cfg, false)
        } else {
            let cfg = wgpu::SurfaceConfiguration {
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                format: wgpu::TextureFormat::Rgba8UnormSrgb,
                width,
                height,
                present_mode: wgpu::PresentMode::Fifo,
                alpha_mode: wgpu::CompositeAlphaMode::Opaque,
                view_formats: vec![],
                desired_maximum_frame_latency: 1,
                color_space: wgpu::SurfaceColorSpace::default(),
            };
            (cfg, true)
        };

        #[cfg(feature = "demo-capture")]
        let (offscreen_tex, offscreen_view) = if _is_offscreen {
            let tex = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("demo_offscreen_target"),
                size: wgpu::Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: config.format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            });
            let view = tex.create_view(&wgpu::TextureViewDescriptor::default());
            (Some(tex), Some(view))
        } else {
            (None, None)
        };

        let depth_view = create_depth_view(&device, config.width, config.height, MSAA_SAMPLES);
        let hdr_msaa_view = create_hdr_view(&device, config.width, config.height, MSAA_SAMPLES);
        let hdr_resolve_view = create_hdr_view(&device, config.width, config.height, 1);

        let shadow_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("shadow_map"),
            size: wgpu::Extent3d {
                width: SHADOW_MAP_SIZE,
                height: SHADOW_MAP_SIZE,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: DEPTH_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let shadow_view = shadow_tex.create_view(&wgpu::TextureViewDescriptor::default());
        let shadow_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("shadow_sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            compare: Some(wgpu::CompareFunction::LessEqual),
            ..Default::default()
        });

        // Shadow-pass @group(0) contains only `SceneUniform` (shadow map is the depth attachment).
        let shadow_scene_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("shadow_scene_bgl"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });

        // Main-pass @group(0) includes `SceneUniform`, `shadow_map`, and `shadow_sampler`.
        let scene_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("scene_bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        multisampled: false,
                        view_dimension: wgpu::TextureViewDimension::D2,
                        sample_type: wgpu::TextureSampleType::Depth,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Comparison),
                    count: None,
                },
            ],
        });

        let initial_scene = SceneUniform {
            view_proj: Mat4::IDENTITY.to_cols_array_2d(),
            light_view_proj: Mat4::IDENTITY.to_cols_array_2d(),
            camera_pos: [0.0, 2.95, 1.75, 1.0],
            light_dir: [0.45, 0.85, 0.35, 0.0],
            light_color: [2.75, 2.28, 1.72, 1.0],
            ambient_color: [0.38, 0.45, 0.58, 1.0],
            lamp_pos: [1.6, 3.0, 1.2, 1.0],
        };
        let scene_uniform_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("scene_uniform_buffer"),
            contents: bytemuck::bytes_of(&initial_scene),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });
        let shadow_scene_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("shadow_scene_bind_group"),
            layout: &shadow_scene_bgl,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: scene_uniform_buffer.as_entire_binding(),
            }],
        });
        let scene_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("scene_bind_group"),
            layout: &scene_bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: scene_uniform_buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&shadow_view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&shadow_sampler),
                },
            ],
        });

        // Solid pipeline (@group(0) scene+shadows, @group(1) CPU-generated 1024x1024 walnut PBR maps).
        let walnut_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("walnut_bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        multisampled: false,
                        view_dimension: wgpu::TextureViewDimension::D2,
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        multisampled: false,
                        view_dimension: wgpu::TextureViewDimension::D2,
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        multisampled: false,
                        view_dimension: wgpu::TextureViewDimension::D2,
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let walnut_maps = generate_walnut_textures(WALNUT_TEX_SIZE);
        let walnut_albedo_view = create_mipmapped_view(
            &device,
            &queue,
            &walnut_maps.albedo,
            wgpu::TextureFormat::Rgba8UnormSrgb,
            "walnut_albedo",
        );
        let walnut_normal_view = create_mipmapped_view(
            &device,
            &queue,
            &walnut_maps.normal,
            wgpu::TextureFormat::Rgba8Unorm,
            "walnut_normal",
        );
        let walnut_rough_view = create_mipmapped_view(
            &device,
            &queue,
            &walnut_maps.roughness,
            wgpu::TextureFormat::Rgba8Unorm,
            "walnut_roughness",
        );
        let walnut_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("walnut_sampler"),
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::Repeat,
            address_mode_w: wgpu::AddressMode::Repeat,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            anisotropy_clamp: 16,
            ..Default::default()
        });
        let walnut_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("walnut_bind_group"),
            layout: &walnut_bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&walnut_albedo_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&walnut_normal_view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(&walnut_rough_view),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::Sampler(&walnut_sampler),
                },
            ],
        });

        let solid_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("book_solid shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shaders/book_solid.wgsl").into()),
        });
        let solid_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("solid pipeline layout"),
            bind_group_layouts: &[Some(&scene_bgl), Some(&walnut_bgl)],
            immediate_size: 0,
        });
        let solid_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("solid pipeline"),
            layout: Some(&solid_layout),
            vertex: wgpu::VertexState {
                module: &solid_shader,
                entry_point: Some("vs_main"),
                buffers: &[Some(SolidVertex::LAYOUT)],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &solid_shader,
                entry_point: Some("fs_main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: HDR_FORMAT,
                    blend: Some(wgpu::BlendState::REPLACE),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                front_face: wgpu::FrontFace::Ccw,
                cull_mode: Some(wgpu::Face::Back),
                polygon_mode: wgpu::PolygonMode::Fill,
                ..Default::default()
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH_FORMAT,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::Less),
                stencil: wgpu::StencilState::default(),
                bias: wgpu::DepthBiasState::default(),
            }),
            multisample: wgpu::MultisampleState {
                count: MSAA_SAMPLES,
                mask: !0,
                alpha_to_coverage_enabled: false,
            },
            multiview_mask: None,
            cache: None,
        });

        let init_metrics = StackMetrics::compute(1.25, PAGE_HEIGHT, 100, 20.0);
        let (init_solid_verts, init_solid_idxs) =
            build_book_scene_geometry(1.25, PAGE_HEIGHT, COVER_HEIGHT, SPINE_ARCH, init_metrics);
        let solid_vertex_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("solid_vertex_buffer"),
            contents: bytemuck::cast_slice(&init_solid_verts),
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
        });
        let solid_index_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("solid_index_buffer"),
            contents: bytemuck::cast_slice(&init_solid_idxs),
            usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
        });
        let solid_index_count = init_solid_idxs.len() as u32;

        // Page-curl pipeline (@group(0) scene, @group(1) page uniform + front/back textures).
        let page_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("page_bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        multisampled: false,
                        view_dimension: wgpu::TextureViewDimension::D2,
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        multisampled: false,
                        view_dimension: wgpu::TextureViewDimension::D2,
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 4,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        multisampled: false,
                        view_dimension: wgpu::TextureViewDimension::D2,
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 5,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        multisampled: false,
                        view_dimension: wgpu::TextureViewDimension::D2,
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 6,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 7,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 8,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });

        let page_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("page_curl shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shaders/page_curl.wgsl").into()),
        });
        let page_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("page pipeline layout"),
            bind_group_layouts: &[Some(&scene_bgl), Some(&page_bgl)],
            immediate_size: 0,
        });
        let page_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("page_curl pipeline"),
            layout: Some(&page_layout),
            vertex: wgpu::VertexState {
                module: &page_shader,
                entry_point: Some("vs_main"),
                buffers: &[Some(PageGridVertex::LAYOUT)],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &page_shader,
                entry_point: Some("fs_main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: HDR_FORMAT,
                    blend: Some(wgpu::BlendState::REPLACE),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                front_face: wgpu::FrontFace::Ccw,
                // Must draw both front and back faces for dual-sided turning pages.
                cull_mode: None,
                polygon_mode: wgpu::PolygonMode::Fill,
                ..Default::default()
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH_FORMAT,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::Less),
                stencil: wgpu::StencilState::default(),
                bias: wgpu::DepthBiasState::default(),
            }),
            multisample: wgpu::MultisampleState {
                count: MSAA_SAMPLES,
                mask: !0,
                alpha_to_coverage_enabled: false,
            },
            multiview_mask: None,
            cache: None,
        });

        let (grid_verts, grid_idxs) = build_page_grid(GRID_SUBDIVISIONS);
        let page_grid_vb = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("page_grid_vb"),
            contents: bytemuck::cast_slice(&grid_verts),
            usage: wgpu::BufferUsages::VERTEX,
        });
        let page_grid_ib = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("page_grid_ib"),
            contents: bytemuck::cast_slice(&grid_idxs),
            usage: wgpu::BufferUsages::INDEX,
        });
        let page_grid_index_count = grid_idxs.len() as u32;

        // Shadow pipelines (depth-only from lamp viewpoint).
        let shadow_solid_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("shadow_solid shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shaders/shadow_solid.wgsl").into()),
        });
        let shadow_solid_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("shadow_solid layout"),
            bind_group_layouts: &[Some(&shadow_scene_bgl)],
            immediate_size: 0,
        });
        let shadow_solid_pipeline =
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("shadow_solid pipeline"),
                layout: Some(&shadow_solid_layout),
                vertex: wgpu::VertexState {
                    module: &shadow_solid_shader,
                    entry_point: Some("vs_main"),
                    buffers: &[Some(SolidVertex::LAYOUT)],
                    compilation_options: Default::default(),
                },
                fragment: None,
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleList,
                    front_face: wgpu::FrontFace::Ccw,
                    cull_mode: Some(wgpu::Face::Back),
                    ..Default::default()
                },
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: DEPTH_FORMAT,
                    depth_write_enabled: Some(true),
                    depth_compare: Some(wgpu::CompareFunction::LessEqual),
                    stencil: wgpu::StencilState::default(),
                    bias: wgpu::DepthBiasState {
                        constant: 2,
                        slope_scale: 1.5,
                        clamp: 0.0,
                    },
                }),
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            });

        let shadow_page_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("shadow_page shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shaders/shadow_page.wgsl").into()),
        });
        let shadow_page_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("shadow_page layout"),
            bind_group_layouts: &[Some(&shadow_scene_bgl), Some(&page_bgl)],
            immediate_size: 0,
        });
        let shadow_page_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("shadow_page pipeline"),
            layout: Some(&shadow_page_layout),
            vertex: wgpu::VertexState {
                module: &shadow_page_shader,
                entry_point: Some("vs_main"),
                buffers: &[Some(PageGridVertex::LAYOUT)],
                compilation_options: Default::default(),
            },
            fragment: None,
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                front_face: wgpu::FrontFace::Ccw,
                cull_mode: None,
                ..Default::default()
            },
            depth_stencil: Some(wgpu::DepthStencilState {
                format: DEPTH_FORMAT,
                depth_write_enabled: Some(true),
                depth_compare: Some(wgpu::CompareFunction::LessEqual),
                stencil: wgpu::StencilState::default(),
                bias: wgpu::DepthBiasState {
                    constant: 2,
                    slope_scale: 1.5,
                    clamp: 0.0,
                },
            }),
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        let page_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("page sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            anisotropy_clamp: 16,
            ..Default::default()
        });

        // Fullscreen ACES Filmic post-processing pipeline (HDR Rgba16Float -> swapchain).
        let post_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("post_bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        multisampled: false,
                        view_dimension: wgpu::TextureViewDimension::D2,
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });
        let post_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("post_process shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shaders/post_process.wgsl").into()),
        });
        let post_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("post pipeline layout"),
            bind_group_layouts: &[Some(&post_bgl)],
            immediate_size: 0,
        });
        let post_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("post_process pipeline"),
            layout: Some(&post_layout),
            vertex: wgpu::VertexState {
                module: &post_shader,
                entry_point: Some("vs_main"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &post_shader,
                entry_point: Some("fs_main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: config.format,
                    blend: Some(wgpu::BlendState::REPLACE),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        let post_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("post sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let post_uniform = PostUniform {
            params: [
                1.06,
                0.24,
                if config.format.is_srgb() { 0.0 } else { 1.0 },
                0.0,
            ],
        };
        let post_uniform_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("post_uniform_buffer"),
            contents: bytemuck::bytes_of(&post_uniform),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });
        let post_bind_group = create_post_bind_group(
            &device,
            &post_bgl,
            &hdr_resolve_view,
            &post_sampler,
            &post_uniform_buffer,
        );

        let slot_left = PageDrawSlot::new(&device, "page_slot_left");
        let slot_right = PageDrawSlot::new(&device, "page_slot_right");
        let slot_turn = PageDrawSlot::new(&device, "page_slot_turn");
        let ink_left = InkHighlightBuffer::new(&device, "ink_left");
        let ink_right = InkHighlightBuffer::new(&device, "ink_right");
        let ink_turn_front = InkHighlightBuffer::new(&device, "ink_turn_front");
        let ink_turn_back = InkHighlightBuffer::new(&device, "ink_turn_back");
        let ink_empty = InkHighlightBuffer::new(&device, "ink_empty");

        let placeholder_img = RgbaImage::from_pixel(1, 1, image::Rgba([244, 239, 228, 255]));
        let placeholder_view = create_page_view(&device, &queue, &placeholder_img, "placeholder");
        let blank_img = RgbaImage::from_pixel(1, 1, image::Rgba([238, 231, 217, 255]));
        let blank_paper_view = create_page_view(&device, &queue, &blank_img, "blank_paper");
        let endpaper_plain_img = generate_endpaper_texture(768, 1024, None);
        let endpaper_plain_view =
            create_page_view(&device, &queue, &endpaper_plain_img, "endpaper_plain");
        let default_plate = BookplateData {
            book_title: Some("Personal Library"),
            ..BookplateData::default()
        };
        let endpaper_ex_img = generate_endpaper_texture(768, 1024, Some(&default_plate));
        let endpaper_ex_libris_view =
            create_page_view(&device, &queue, &endpaper_ex_img, "endpaper_ex_libris");

        let white_overlay_img = RgbaImage::from_pixel(1, 1, image::Rgba([255, 255, 255, 255]));
        let white_overlay_view = create_mipmapped_view(
            &device,
            &queue,
            &white_overlay_img,
            OVERLAY_FORMAT,
            "white_overlay",
        );

        let overlay_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("search highlight shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shaders/overlay.wgsl").into()),
        });
        let overlay_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("overlay layout"),
            bind_group_layouts: &[],
            immediate_size: 0,
        });
        let overlay_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("overlay pipeline"),
            layout: Some(&overlay_layout),
            vertex: wgpu::VertexState {
                module: &overlay_shader,
                entry_point: Some("vs_main"),
                buffers: &[Some(OverlayVertex::LAYOUT)],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &overlay_shader,
                entry_point: Some("fs_main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: OVERLAY_FORMAT,
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                cull_mode: None,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        let egui_renderer = egui_wgpu::Renderer::new(
            &device,
            config.format,
            egui_wgpu::RendererOptions {
                msaa_samples: 1,
                depth_stencil_format: None,
                dithering: true,
                ..Default::default()
            },
        );

        Ok(Self {
            surface,
            #[cfg(feature = "demo-capture")]
            offscreen_tex,
            #[cfg(feature = "demo-capture")]
            offscreen_view,
            device,
            queue,
            config,
            depth_view,
            hdr_msaa_view,
            hdr_resolve_view,
            scene_uniform_buffer,
            scene_bind_group,
            shadow_scene_bind_group,
            shadow_view,
            shadow_solid_pipeline,
            shadow_page_pipeline,
            solid_pipeline,
            walnut_bind_group,
            solid_vertex_buffer,
            solid_index_buffer,
            solid_index_count,
            last_stack_key: (0, 0, 0, 0, 0),
            last_stack_metrics: init_metrics,
            page_pipeline,
            page_bgl,
            page_sampler,
            page_grid_vb,
            page_grid_ib,
            page_grid_index_count,
            slot_left,
            slot_right,
            slot_turn,
            ink_left,
            ink_right,
            ink_turn_front,
            ink_turn_back,
            ink_empty,
            post_pipeline,
            post_bgl,
            post_sampler,
            post_uniform_buffer,
            post_bind_group,
            placeholder_view,
            blank_paper_view,
            endpaper_plain_view,
            endpaper_ex_libris_view,
            white_overlay_view,
            overlay_pipeline,
            page_highlights: HashMap::new(),
            page_textures: HashMap::new(),
            egui_renderer,
            last_view_proj: Mat4::IDENTITY,
            last_page_dims: (1.25, PAGE_HEIGHT, COVER_HEIGHT, COVER_HEIGHT),
        })
    }

    pub fn resize(&mut self, width: u32, height: u32) {
        if width == 0 || height == 0 {
            return;
        }
        self.config.width = width;
        self.config.height = height;
        if let Some(ref surf) = self.surface {
            surf.configure(&self.device, &self.config);
        }
        self.depth_view = create_depth_view(&self.device, width, height, MSAA_SAMPLES);
        self.hdr_msaa_view = create_hdr_view(&self.device, width, height, MSAA_SAMPLES);
        self.hdr_resolve_view = create_hdr_view(&self.device, width, height, 1);
        self.post_bind_group = create_post_bind_group(
            &self.device,
            &self.post_bgl,
            &self.hdr_resolve_view,
            &self.post_sampler,
            &self.post_uniform_buffer,
        );
    }

    pub fn size(&self) -> (u32, u32) {
        (self.config.width, self.config.height)
    }

    /// Clear cached GPU textures when opening a new document.
    pub fn clear_pages(&mut self) {
        self.page_textures.clear();
        self.page_highlights.clear();
        self.set_selection_rects(&[], &[]);
        self.clear_ink_highlights();
    }

    /// Clear all committed and preview archival ink highlight buffers.
    pub fn clear_ink_highlights(&mut self) {
        self.ink_left.write(&self.device, &self.queue, &[]);
        self.ink_right.write(&self.device, &self.queue, &[]);
        self.ink_turn_front.write(&self.device, &self.queue, &[]);
        self.ink_turn_back.write(&self.device, &self.queue, &[]);
    }

    /// Upload committed and live-preview archival ink highlights for resting and curling pages.
    #[allow(clippy::too_many_arguments)]
    pub fn set_ink_highlights(
        &mut self,
        mood: ReadingMood,
        left_committed: &[TextHighlight],
        left_preview: Option<(HighlightColor, &[TextRect])>,
        right_committed: &[TextHighlight],
        right_preview: Option<(HighlightColor, &[TextRect])>,
        turn_front_committed: &[TextHighlight],
        turn_back_committed: &[TextHighlight],
    ) {
        let strength = match mood {
            ReadingMood::EveningLamp => 0.55,
            ReadingMood::WarmStudy | ReadingMood::Daylight => 0.65,
        };
        let left_gpu = pack_ink_entries(left_committed, left_preview, strength);
        let right_gpu = pack_ink_entries(right_committed, right_preview, strength);
        let turn_f_gpu = pack_ink_entries(turn_front_committed, None, strength);
        let turn_b_gpu = pack_ink_entries(turn_back_committed, None, strength);
        self.ink_left.write(&self.device, &self.queue, &left_gpu);
        self.ink_right.write(&self.device, &self.queue, &right_gpu);
        self.ink_turn_front
            .write(&self.device, &self.queue, &turn_f_gpu);
        self.ink_turn_back
            .write(&self.device, &self.queue, &turn_b_gpu);
    }

    /// Update active UV-space text selection rectangles for the resting left and right pages.
    pub fn set_selection_rects(&self, left: &[TextRect], right: &[TextRect]) {
        write_selection_buffer(&self.queue, &self.slot_left.selection_buffer, left);
        write_selection_buffer(&self.queue, &self.slot_right.selection_buffer, right);
    }

    /// Clear all GPU search-match highlights across pages.
    pub fn clear_search_highlights(&mut self) {
        self.page_highlights.clear();
    }

    /// GPU-render warm translucent search-match highlights (multiply layer) for `page_index`.
    pub fn update_page_search_highlights(&mut self, page_index: usize, verts: &[OverlayVertex]) {
        if verts.is_empty() {
            self.page_highlights.remove(&page_index);
            return;
        }
        let view = self
            .page_highlights
            .entry(page_index)
            .or_insert_with(|| create_overlay_target(&self.device, &format!("hl_{page_index}")));

        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("search highlight encoder"),
            });
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("search highlight pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::WHITE),
                        store: wgpu::StoreOp::Store,
                    },
                    depth_slice: None,
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            let vb = self
                .device
                .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("hl_vb"),
                    contents: bytemuck::cast_slice(verts),
                    usage: wgpu::BufferUsages::VERTEX,
                });
            pass.set_pipeline(&self.overlay_pipeline);
            pass.set_vertex_buffer(0, vb.slice(..));
            pass.draw(0..verts.len() as u32, 0..1);
        }
        self.queue.submit(std::iter::once(encoder.finish()));
    }

    fn highlight_view_for(&self, page_index: Option<usize>) -> &wgpu::TextureView {
        if let Some(idx) = page_index
            && let Some(view) = self.page_highlights.get(&idx)
        {
            view
        } else {
            &self.white_overlay_view
        }
    }

    /// Regenerate the inside-front-cover `"Ex libris"` bookplate card with owner, motto, and title.
    pub fn set_bookplate(&mut self, plate: &BookplateData<'_>) {
        let img = generate_endpaper_texture(768, 1024, Some(plate));
        self.endpaper_ex_libris_view =
            create_page_view(&self.device, &self.queue, &img, "endpaper_ex_libris");
    }

    /// Upload a precomputed page mipmap chain directly via `queue.write_texture`
    /// (zero resizing on the main thread). Set `force = true` for annotation updates.
    pub fn upload_page_mips(&mut self, page_index: usize, mips: &[MipLevel], force: bool) {
        let Some(level0) = mips.first() else {
            return;
        };
        let (w, h) = (level0.width, level0.height);
        if !force
            && let Some(existing) = self.page_textures.get(&page_index)
            && existing.width == w
            && existing.height == h
        {
            return;
        }
        let label = format!("page_{page_index}");
        let view = upload_mip_chain(
            &self.device,
            &self.queue,
            mips,
            wgpu::TextureFormat::Rgba8UnormSrgb,
            &label,
        );
        self.page_textures.insert(
            page_index,
            PageTexture {
                view,
                width: w,
                height: h,
            },
        );
    }

    /// Latest camera view-projection matrix and `(page_w, page_h, y_left, y_right, arch_h)`.
    pub fn raycast_params(&self) -> (Mat4, f32, f32, f32, f32, f32) {
        let (pw, ph, yl, yr) = self.last_page_dims;
        (self.last_view_proj, pw, ph, yl, yr, SPINE_ARCH)
    }

    /// Latest dynamic page-stack thickness and fore-edge fan metrics.
    pub fn stack_metrics(&self) -> StackMetrics {
        self.last_stack_metrics
    }

    /// Cover height (`y` coordinate where bottom page sheet rests on the hardcover board).
    pub const fn cover_height() -> f32 {
        COVER_HEIGHT
    }

    /// Compute `(width, height)` for a discrete DPI tier height (`1600`, `2400`, `3400`),
    /// hard-capping BOTH dimensions to `min(3840, device.limits().max_texture_dimension_2d)`.
    pub fn target_page_pixels(&self, page_aspect: f32, tier_height: u32) -> (u32, u32) {
        let max_dim = self.device.limits().max_texture_dimension_2d.min(3840) as f32;
        let target_h = (tier_height as f32).clamp(256.0, max_dim);
        let target_w = target_h * page_aspect.clamp(0.4, 2.0);
        let fit = (max_dim / target_w.max(target_h)).min(1.0);
        (
            (target_w * fit).round().clamp(256.0, max_dim) as u32,
            (target_h * fit).round().clamp(256.0, max_dim) as u32,
        )
    }

    fn texture_for(&self, page_index: Option<usize>) -> &wgpu::TextureView {
        match page_index {
            Some(idx) => self
                .page_textures
                .get(&idx)
                .map(|t| &t.view)
                .unwrap_or(&self.placeholder_view),
            None => &self.blank_paper_view,
        }
    }

    fn ensure_scene_geometry(&mut self, page_w: f32, total_pages: usize, metrics: StackMetrics) {
        let key = (
            (page_w * 1000.0) as u32,
            (PAGE_HEIGHT * 1000.0) as u32,
            total_pages as u32,
            (metrics.left_pages * 100.0) as u32,
            (metrics.max_fan_w * 10000.0) as u32,
        );
        if key == self.last_stack_key {
            return;
        }
        self.last_stack_key = key;

        let (verts, idxs) =
            build_book_scene_geometry(page_w, PAGE_HEIGHT, COVER_HEIGHT, SPINE_ARCH, metrics);
        self.solid_vertex_buffer =
            self.device
                .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("solid_vertex_buffer"),
                    contents: bytemuck::cast_slice(&verts),
                    usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                });
        self.solid_index_buffer =
            self.device
                .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("solid_index_buffer"),
                    contents: bytemuck::cast_slice(&idxs),
                    usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
                });
        self.solid_index_count = idxs.len() as u32;
    }

    #[cfg(feature = "demo-capture")]
    pub fn render_to_rgba(
        &mut self,
        frame: &BookFrame,
        egui_jobs: &[egui::ClippedPrimitive],
        egui_textures: &mut egui::TexturesDelta,
        pixels_per_point: f32,
    ) -> Result<Vec<u8>> {
        let Some(ref offscreen_tex) = self.offscreen_tex else {
            return Err(anyhow!("renderer was not created in offscreen mode"));
        };
        let Some(ref offscreen_view) = self.offscreen_view else {
            return Err(anyhow!("renderer missing offscreen view"));
        };
        let color_view = offscreen_view.clone();
        let offscreen_tex = offscreen_tex.clone();

        for (id, deltas) in egui_textures.set.drain() {
            for image_delta in &deltas {
                self.egui_renderer
                    .update_texture(&self.device, &self.queue, id, image_delta);
            }
        }
        let to_free: Vec<_> = egui_textures.free.drain().collect();

        let (width, height) = (self.config.width, self.config.height);
        let unpadded_bpr = width * 4;
        let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let padded_bpr = unpadded_bpr.div_ceil(align) * align;
        let buffer_size = u64::from(padded_bpr) * u64::from(height);
        let staging = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("demo_readback_buffer"),
            size: buffer_size,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("demo_capture_encoder"),
            });
        self.encode_render_passes(
            &mut encoder,
            &color_view,
            frame,
            egui_jobs,
            pixels_per_point,
        );
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &offscreen_tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &staging,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded_bpr),
                    rows_per_image: Some(height),
                },
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
        for id in &to_free {
            self.egui_renderer.free_texture(id);
        }
        self.queue.submit(std::iter::once(encoder.finish()));

        let slice = staging.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |res| {
            let _ = tx.send(res);
        });
        let _ = self.device.poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: None,
        });
        rx.recv()
            .context("staging buffer map channel closed")?
            .context("failed to map offscreen readback buffer")?;

        let mapped = slice
            .get_mapped_range()
            .context("failed to read mapped offscreen buffer")?;
        let mut out = Vec::with_capacity((unpadded_bpr * height) as usize);
        for row in 0..height as usize {
            let start = row * padded_bpr as usize;
            let end = start + unpadded_bpr as usize;
            out.extend_from_slice(&mapped[start..end]);
        }
        drop(mapped);
        staging.unmap();
        Ok(out)
    }

    pub fn render(
        &mut self,
        frame: &BookFrame,
        egui_jobs: &[egui::ClippedPrimitive],
        egui_textures: &mut egui::TexturesDelta,
        pixels_per_point: f32,
    ) -> RenderOutcome {
        // Always apply/clear texture deltas so `TexturesDelta::drop` never panics
        // even if surface acquisition returns early (e.g. Occluded/Outdated/Timeout).
        for (id, deltas) in egui_textures.set.drain() {
            for image_delta in &deltas {
                self.egui_renderer
                    .update_texture(&self.device, &self.queue, id, image_delta);
            }
        }
        let to_free: Vec<_> = egui_textures.free.drain().collect();

        let Some(ref surf) = self.surface else {
            for id in &to_free {
                self.egui_renderer.free_texture(id);
            }
            return RenderOutcome::Rendered;
        };

        let frame_tex = match surf.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(tex)
            | wgpu::CurrentSurfaceTexture::Suboptimal(tex) => tex,
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                for id in &to_free {
                    self.egui_renderer.free_texture(id);
                }
                return RenderOutcome::Reconfigure;
            }
            wgpu::CurrentSurfaceTexture::Timeout
            | wgpu::CurrentSurfaceTexture::Occluded
            | wgpu::CurrentSurfaceTexture::Validation => {
                for id in &to_free {
                    self.egui_renderer.free_texture(id);
                }
                return RenderOutcome::Rendered;
            }
        };
        let color_view = frame_tex
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());

        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("book3d encoder"),
            });
        self.encode_render_passes(
            &mut encoder,
            &color_view,
            frame,
            egui_jobs,
            pixels_per_point,
        );

        for id in &to_free {
            self.egui_renderer.free_texture(id);
        }

        self.queue.submit(std::iter::once(encoder.finish()));
        self.queue.present(frame_tex);
        RenderOutcome::Rendered
    }

    fn encode_render_passes(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        color_view: &wgpu::TextureView,
        frame: &BookFrame,
        egui_jobs: &[egui::ClippedPrimitive],
        pixels_per_point: f32,
    ) {
        let page_w = (PAGE_HEIGHT * frame.page_aspect.clamp(0.5, 1.4)).clamp(0.85, 1.85);
        // Sub-linear book thickness + horizontal fore-edge fan (Archive.org style).
        // Ensure left == 0 on inside-front-cover spread and right == 0 on back cover when resting.
        let left_stack_pages = if frame.turning_page.is_none() {
            if frame.left_page.is_none() {
                0.0
            } else if frame.right_page.is_none() {
                frame.total_pages as f32
            } else {
                frame.left_stack_pages
            }
        } else {
            frame.left_stack_pages
        };
        let metrics =
            StackMetrics::compute(page_w, PAGE_HEIGHT, frame.total_pages, left_stack_pages);
        let y_left = COVER_HEIGHT + metrics.left_h + 0.003;
        let y_right = COVER_HEIGHT + metrics.right_h + 0.003;
        self.last_stack_metrics = metrics;

        self.ensure_scene_geometry(page_w, frame.total_pages, metrics);

        // Perspective camera positioned comfortably above the desk with smooth zoom & pan.
        let aspect = self.config.width.max(1) as f32 / self.config.height.max(1) as f32;
        let (camera_pos, target) = frame.camera.view_vectors();
        let view = Mat4::look_at_rh(camera_pos, target, Vec3::Y);
        let proj = Mat4::perspective_rh(frame.camera.fov_y_rad(), aspect, 0.1, 40.0);
        let view_proj = proj * view;
        self.last_view_proj = view_proj;
        self.last_page_dims = (page_w, PAGE_HEIGHT, y_left, y_right);

        let light_dir = frame.settings.light_dir();
        let mood = frame.settings.lighting();
        let lamp_pos = light_dir * 4.5;
        let light_view = Mat4::look_at_rh(lamp_pos, Vec3::new(0.0, 0.08, 0.0), Vec3::Y);
        let light_proj = Mat4::orthographic_rh(-2.65, 2.65, -2.05, 2.05, 0.4, 10.5);
        let light_view_proj = light_proj * light_view;
        let scene_uniform = SceneUniform {
            view_proj: view_proj.to_cols_array_2d(),
            light_view_proj: light_view_proj.to_cols_array_2d(),
            camera_pos: [camera_pos.x, camera_pos.y, camera_pos.z, 1.0],
            light_dir: [light_dir.x, light_dir.y, light_dir.z, 0.0],
            light_color: [
                mood.light_color[0],
                mood.light_color[1],
                mood.light_color[2],
                1.0,
            ],
            ambient_color: [
                mood.ambient_color[0],
                mood.ambient_color[1],
                mood.ambient_color[2],
                1.0,
            ],
            lamp_pos: [lamp_pos.x, lamp_pos.y, lamp_pos.z, 1.0],
        };
        self.queue.write_buffer(
            &self.scene_uniform_buffer,
            0,
            bytemuck::bytes_of(&scene_uniform),
        );

        let post_uniform = PostUniform {
            params: [
                mood.exposure,
                0.24,
                if self.config.format.is_srgb() {
                    0.0
                } else {
                    1.0
                },
                0.0,
            ],
        };
        self.queue.write_buffer(
            &self.post_uniform_buffer,
            0,
            bytemuck::bytes_of(&post_uniform),
        );

        let tint = mood.paper_tint;
        let paper_tint = [tint[0], tint[1], tint[2], 0.0];
        // Neutral-balanced tint per mood so the botanical endpaper's sage-pine leaves,
        // warm charcoal ground, and aged ochre flowers match assets/endpaper.jpg faithfully
        // under tungsten lighting and ACES Filmic tone mapping.
        let endpaper_tint = match frame.settings.mood {
            book_core::ReadingMood::WarmStudy => [1.14, 1.26, 1.38, 1.0],
            book_core::ReadingMood::EveningLamp => [1.18, 1.34, 1.50, 1.0],
            book_core::ReadingMood::Daylight => [1.02, 1.04, 1.06, 1.0],
        };

        // Prepare uniform buffers & bind groups for left, right, and optional turning sheet.
        let (left_tex_view, left_tint, left_arch, left_hl) = if frame.left_page.is_some() {
            (
                self.texture_for(frame.left_page),
                paper_tint,
                SPINE_ARCH,
                self.highlight_view_for(frame.left_page),
            )
        } else {
            (
                &self.endpaper_ex_libris_view,
                endpaper_tint,
                0.014,
                &self.white_overlay_view,
            )
        };
        let left_uniform = PageUniform {
            dims: [page_w, PAGE_HEIGHT, y_right, y_left],
            curl: [1.0, 0.0, 0.0, left_arch],
            paper_tint: left_tint,
        };
        self.queue.write_buffer(
            &self.slot_left.uniform_buffer,
            0,
            bytemuck::bytes_of(&left_uniform),
        );
        let left_bg = create_page_bind_group(
            &self.device,
            &self.page_bgl,
            &self.slot_left.uniform_buffer,
            &self.blank_paper_view,
            left_tex_view,
            &self.white_overlay_view,
            left_hl,
            &self.slot_left.selection_buffer,
            &self.ink_empty.buffer,
            &self.ink_left.buffer,
            &self.page_sampler,
            "left_page_bg",
        );

        let (right_tex_view, right_tint, right_arch, right_hl) = if frame.right_page.is_some() {
            (
                self.texture_for(frame.right_page),
                paper_tint,
                SPINE_ARCH,
                self.highlight_view_for(frame.right_page),
            )
        } else {
            (
                &self.endpaper_plain_view,
                endpaper_tint,
                0.014,
                &self.white_overlay_view,
            )
        };
        let right_uniform = PageUniform {
            dims: [page_w, PAGE_HEIGHT, y_right, y_left],
            curl: [0.0, 0.0, 0.0, right_arch],
            paper_tint: right_tint,
        };
        self.queue.write_buffer(
            &self.slot_right.uniform_buffer,
            0,
            bytemuck::bytes_of(&right_uniform),
        );
        let right_bg = create_page_bind_group(
            &self.device,
            &self.page_bgl,
            &self.slot_right.uniform_buffer,
            right_tex_view,
            &self.blank_paper_view,
            right_hl,
            &self.white_overlay_view,
            &self.slot_right.selection_buffer,
            &self.ink_right.buffer,
            &self.ink_empty.buffer,
            &self.page_sampler,
            "right_page_bg",
        );

        let turning_bg = frame.turning_page.map(|(front, back, curl_t, drag_bias)| {
            let turn_uniform = PageUniform {
                dims: [page_w, PAGE_HEIGHT, y_right + 0.002, y_left + 0.002],
                curl: [
                    curl_t.clamp(0.0, 1.0),
                    1.0,
                    drag_bias.clamp(-1.0, 1.0),
                    SPINE_ARCH,
                ],
                paper_tint,
            };
            self.queue.write_buffer(
                &self.slot_turn.uniform_buffer,
                0,
                bytemuck::bytes_of(&turn_uniform),
            );
            let f_hl = self.highlight_view_for(front);
            let b_hl = self.highlight_view_for(back);
            create_page_bind_group(
                &self.device,
                &self.page_bgl,
                &self.slot_turn.uniform_buffer,
                self.texture_for(front),
                self.texture_for(back),
                f_hl,
                b_hl,
                &self.slot_turn.selection_buffer,
                &self.ink_turn_front.buffer,
                &self.ink_turn_back.buffer,
                &self.page_sampler,
                "turning_page_bg",
            )
        });

        let screen_descriptor = egui_wgpu::ScreenDescriptor {
            size_in_pixels: [self.config.width.max(1), self.config.height.max(1)],
            pixels_per_point: pixels_per_point.max(0.5),
        };
        self.egui_renderer.update_buffers(
            &self.device,
            &self.queue,
            encoder,
            egui_jobs,
            &screen_descriptor,
        );

        // 0. Shadow map depth pass from the desk lamp's perspective.
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("lamp_shadow pass"),
                color_attachments: &[],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &self.shadow_view,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.0),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });

            pass.set_pipeline(&self.shadow_solid_pipeline);
            pass.set_bind_group(0, &self.shadow_scene_bind_group, &[]);
            pass.set_vertex_buffer(0, self.solid_vertex_buffer.slice(..));
            pass.set_index_buffer(self.solid_index_buffer.slice(..), wgpu::IndexFormat::Uint32);
            pass.draw_indexed(0..self.solid_index_count, 0, 0..1);

            pass.set_pipeline(&self.shadow_page_pipeline);
            pass.set_bind_group(0, &self.shadow_scene_bind_group, &[]);
            pass.set_vertex_buffer(0, self.page_grid_vb.slice(..));
            pass.set_index_buffer(self.page_grid_ib.slice(..), wgpu::IndexFormat::Uint32);

            // Always render both sides so empty cover spreads display the marbled endpapers & Ex libris.
            pass.set_bind_group(1, &left_bg, &[]);
            pass.draw_indexed(0..self.page_grid_index_count, 0, 0..1);

            pass.set_bind_group(1, &right_bg, &[]);
            pass.draw_indexed(0..self.page_grid_index_count, 0, 0..1);
            if let Some(ref turn_bg) = turning_bg {
                pass.set_bind_group(1, turn_bg, &[]);
                pass.draw_indexed(0..self.page_grid_index_count, 0, 0..1);
            }
        }

        // 1. Render 3D scene into 4x MSAA HDR Rgba16Float buffer and resolve to `hdr_resolve_view`.
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("book3d hdr msaa pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &self.hdr_msaa_view,
                    resolve_target: Some(&self.hdr_resolve_view),
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color {
                            r: 0.018,
                            g: 0.012,
                            b: 0.009,
                            a: 1.0,
                        }),
                        store: wgpu::StoreOp::Discard,
                    },
                    depth_slice: None,
                })],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &self.depth_view,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.0),
                        store: wgpu::StoreOp::Discard,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });

            // Solid desk, hardcover boards + spine, stacked page blocks, and flush headband/tailband.
            pass.set_pipeline(&self.solid_pipeline);
            pass.set_bind_group(0, &self.scene_bind_group, &[]);
            pass.set_bind_group(1, &self.walnut_bind_group, &[]);
            pass.set_vertex_buffer(0, self.solid_vertex_buffer.slice(..));
            pass.set_index_buffer(self.solid_index_buffer.slice(..), wgpu::IndexFormat::Uint32);
            pass.draw_indexed(0..self.solid_index_count, 0, 0..1);

            // Open book pages + turning sheet.
            pass.set_pipeline(&self.page_pipeline);
            pass.set_bind_group(0, &self.scene_bind_group, &[]);
            pass.set_vertex_buffer(0, self.page_grid_vb.slice(..));
            pass.set_index_buffer(self.page_grid_ib.slice(..), wgpu::IndexFormat::Uint32);

            // Always render both sides so empty cover spreads display the marbled endpapers & Ex libris.
            pass.set_bind_group(1, &left_bg, &[]);
            pass.draw_indexed(0..self.page_grid_index_count, 0, 0..1);

            pass.set_bind_group(1, &right_bg, &[]);
            pass.draw_indexed(0..self.page_grid_index_count, 0, 0..1);
            if let Some(ref turn_bg) = turning_bg {
                pass.set_bind_group(1, turn_bg, &[]);
                pass.draw_indexed(0..self.page_grid_index_count, 0, 0..1);
            }
        }

        // 2. Fullscreen ACES Filmic tone mapping + vignette into swapchain color target.
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("post_process pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: color_view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                    depth_slice: None,
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.post_pipeline);
            pass.set_bind_group(0, &self.post_bind_group, &[]);
            pass.draw(0..3, 0..1);
        }

        // 3. Render `egui` HUD overlay on top of the 3D scene.
        if !egui_jobs.is_empty() {
            let pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("egui_hud pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: color_view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    },
                    depth_slice: None,
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            let mut static_pass = pass.forget_lifetime();
            self.egui_renderer
                .render(&mut static_pass, egui_jobs, &screen_descriptor);
        }
    }
}

impl PageDrawSlot {
    fn new(device: &wgpu::Device, label: &str) -> Self {
        let init = PageUniform {
            dims: [1.25, PAGE_HEIGHT, COVER_HEIGHT, COVER_HEIGHT],
            curl: [0.0, 0.0, 0.0, 0.03],
            paper_tint: [1.0, 0.985, 0.955, 0.0],
        };
        let uniform_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some(label),
            contents: bytemuck::bytes_of(&init),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });
        let init_sel = SelectionUniform::default();
        let selection_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some(&format!("{label}_selection")),
            contents: bytemuck::bytes_of(&init_sel),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });
        Self {
            uniform_buffer,
            selection_buffer,
        }
    }
}

fn pack_ink_entries(
    committed: &[TextHighlight],
    preview: Option<(HighlightColor, &[TextRect])>,
    strength: f32,
) -> Vec<InkHighlightRectGpu> {
    let preview_len = preview.map_or(0, |(_, r)| r.len());
    let total = committed
        .iter()
        .map(|h| h.rects.len())
        .sum::<usize>()
        .saturating_add(preview_len);
    let mut out = Vec::with_capacity(total);
    for hl in committed {
        let lin = hl.color.linear_rgb();
        let color = [lin[0], lin[1], lin[2], strength];
        for r in &hl.rects {
            out.push(InkHighlightRectGpu {
                uv: [r.u0, r.v0, r.u1, r.v1],
                color,
            });
        }
    }
    if let Some((color_enum, rects)) = preview {
        let lin = color_enum.linear_rgb();
        let color = [lin[0], lin[1], lin[2], strength];
        for r in rects {
            out.push(InkHighlightRectGpu {
                uv: [r.u0, r.v0, r.u1, r.v1],
                color,
            });
        }
    }
    out
}

fn write_selection_buffer(queue: &wgpu::Queue, buffer: &wgpu::Buffer, rects: &[TextRect]) {
    let count = rects.len().min(MAX_SELECTION_RECTS);
    if count == 0 {
        let zero = [0u32; 4];
        queue.write_buffer(buffer, 0, bytemuck::bytes_of(&zero));
        return;
    }
    let mut uniform = SelectionUniform {
        count: [count as u32, 0, 0, 0],
        rects: [[0.0; 4]; MAX_SELECTION_RECTS],
    };
    for (i, r) in rects.iter().take(count).enumerate() {
        uniform.rects[i] = [r.u0, r.v0, r.u1, r.v1];
    }
    let byte_len = 16 + count * 16;
    queue.write_buffer(buffer, 0, &bytemuck::bytes_of(&uniform)[..byte_len]);
}

fn create_depth_view(
    device: &wgpu::Device,
    width: u32,
    height: u32,
    sample_count: u32,
) -> wgpu::TextureView {
    let tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("depth_texture"),
        size: wgpu::Extent3d {
            width: width.max(1),
            height: height.max(1),
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count,
        dimension: wgpu::TextureDimension::D2,
        format: DEPTH_FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    tex.create_view(&wgpu::TextureViewDescriptor::default())
}

fn create_hdr_view(
    device: &wgpu::Device,
    width: u32,
    height: u32,
    sample_count: u32,
) -> wgpu::TextureView {
    let usage = if sample_count > 1 {
        wgpu::TextureUsages::RENDER_ATTACHMENT
    } else {
        wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING
    };
    let tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some(if sample_count > 1 {
            "hdr_msaa_texture"
        } else {
            "hdr_resolve_texture"
        }),
        size: wgpu::Extent3d {
            width: width.max(1),
            height: height.max(1),
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count,
        dimension: wgpu::TextureDimension::D2,
        format: HDR_FORMAT,
        usage,
        view_formats: &[],
    });
    tex.create_view(&wgpu::TextureViewDescriptor::default())
}

fn create_post_bind_group(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    hdr_view: &wgpu::TextureView,
    sampler: &wgpu::Sampler,
    uniform_buffer: &wgpu::Buffer,
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("post_bind_group"),
        layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(hdr_view),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::Sampler(sampler),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: uniform_buffer.as_entire_binding(),
            },
        ],
    })
}

fn create_page_view(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    image: &RgbaImage,
    label: &str,
) -> wgpu::TextureView {
    create_mipmapped_view(
        device,
        queue,
        image,
        wgpu::TextureFormat::Rgba8UnormSrgb,
        label,
    )
}

fn create_mipmapped_view(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    image: &RgbaImage,
    format: wgpu::TextureFormat,
    label: &str,
) -> wgpu::TextureView {
    let mips = build_mip_chain_box(image);
    upload_mip_chain(device, queue, &mips, format, label)
}

fn upload_mip_chain(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    mips: &[MipLevel],
    format: wgpu::TextureFormat,
    label: &str,
) -> wgpu::TextureView {
    let level0 = match mips.first() {
        Some(l) => l,
        None => {
            let fallback = vec![MipLevel {
                width: 1,
                height: 1,
                pixels: vec![244, 239, 228, 255],
            }];
            return upload_mip_chain(device, queue, &fallback, format, label);
        }
    };
    let size = wgpu::Extent3d {
        width: level0.width.max(1),
        height: level0.height.max(1),
        depth_or_array_layers: 1,
    };
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size,
        mip_level_count: mips.len() as u32,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });

    for (level, mip) in mips.iter().enumerate() {
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &texture,
                mip_level: level as u32,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &mip.pixels,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(4 * mip.width),
                rows_per_image: Some(mip.height),
            },
            wgpu::Extent3d {
                width: mip.width,
                height: mip.height,
                depth_or_array_layers: 1,
            },
        );
    }

    texture.create_view(&wgpu::TextureViewDescriptor::default())
}

fn create_overlay_target(device: &wgpu::Device, label: &str) -> wgpu::TextureView {
    let tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width: OVERLAY_WIDTH,
            height: OVERLAY_HEIGHT,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: OVERLAY_FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    });
    tex.create_view(&wgpu::TextureViewDescriptor::default())
}

#[allow(clippy::too_many_arguments)]
fn create_page_bind_group(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    uniform_buffer: &wgpu::Buffer,
    front_view: &wgpu::TextureView,
    back_view: &wgpu::TextureView,
    front_hl_view: &wgpu::TextureView,
    back_hl_view: &wgpu::TextureView,
    selection_buffer: &wgpu::Buffer,
    front_ink_buffer: &wgpu::Buffer,
    back_ink_buffer: &wgpu::Buffer,
    sampler: &wgpu::Sampler,
    label: &str,
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some(label),
        layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: uniform_buffer.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::TextureView(front_view),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::TextureView(back_view),
            },
            wgpu::BindGroupEntry {
                binding: 3,
                resource: wgpu::BindingResource::Sampler(sampler),
            },
            wgpu::BindGroupEntry {
                binding: 4,
                resource: wgpu::BindingResource::TextureView(front_hl_view),
            },
            wgpu::BindGroupEntry {
                binding: 5,
                resource: wgpu::BindingResource::TextureView(back_hl_view),
            },
            wgpu::BindGroupEntry {
                binding: 6,
                resource: selection_buffer.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 7,
                resource: front_ink_buffer.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 8,
                resource: back_ink_buffer.as_entire_binding(),
            },
        ],
    })
}
