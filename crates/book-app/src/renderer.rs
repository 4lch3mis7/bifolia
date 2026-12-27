use std::collections::HashMap;
use std::sync::Arc;

use anyhow::{Context, Result, anyhow};
use bytemuck::{Pod, Zeroable};
use image::RgbaImage;
use wgpu::util::DeviceExt;
use winit::window::Window;

#[repr(C)]
#[derive(Copy, Clone, Debug, Pod, Zeroable)]
struct Vertex {
    position: [f32; 2],
    uv: [f32; 2],
}

impl Vertex {
    const LAYOUT: wgpu::VertexBufferLayout<'static> = wgpu::VertexBufferLayout {
        array_stride: std::mem::size_of::<Vertex>() as wgpu::BufferAddress,
        step_mode: wgpu::VertexStepMode::Vertex,
        attributes: &[
            wgpu::VertexAttribute {
                offset: 0,
                shader_location: 0,
                format: wgpu::VertexFormat::Float32x2,
            },
            wgpu::VertexAttribute {
                offset: std::mem::size_of::<[f32; 2]>() as wgpu::BufferAddress,
                shader_location: 1,
                format: wgpu::VertexFormat::Float32x2,
            },
        ],
    };
}

const QUAD_INDICES: [u16; 6] = [0, 1, 2, 0, 2, 3];

struct PageTexture {
    bind_group: wgpu::BindGroup,
    width: u32,
    height: u32,
}

/// Outcome of attempting to render a frame.
pub enum RenderOutcome {
    Rendered,
    Reconfigure,
}

/// Minimal `wgpu` renderer for Milestone 1's flat 2-page PDF spread viewer.
pub struct FlatRenderer {
    surface: wgpu::Surface<'static>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    config: wgpu::SurfaceConfiguration,
    pipeline: wgpu::RenderPipeline,
    bind_group_layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    index_buffer: wgpu::Buffer,
    left_vertex_buffer: wgpu::Buffer,
    right_vertex_buffer: wgpu::Buffer,
    placeholder_bind_group: wgpu::BindGroup,
    page_textures: HashMap<usize, PageTexture>,
}

impl FlatRenderer {
    pub fn new(window: Arc<Window>) -> Result<Self> {
        let size = window.inner_size();
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: wgpu::Backends::PRIMARY,
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        });

        let surface = instance
            .create_surface(window)
            .context("failed to create wgpu surface")?;

        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: Some(&surface),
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
            label: Some("book-app device"),
            ..Default::default()
        }))
        .context("failed to request GPU device")?;

        let surface_caps = surface.get_capabilities(&adapter);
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

        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format: surface_format,
            width: size.width.max(1),
            height: size.height.max(1),
            present_mode,
            alpha_mode,
            view_formats: vec![],
            desired_maximum_frame_latency: 2,
            color_space: wgpu::SurfaceColorSpace::default(),
        };
        surface.configure(&device, &config);

        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("flat_page shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shaders/flat_page.wgsl").into()),
        });

        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("page_texture_bgl"),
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
            ],
        });

        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("flat_page pipeline layout"),
            bind_group_layouts: &[Some(&bind_group_layout)],
            immediate_size: 0,
        });

        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("flat_page pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                buffers: &[Some(Vertex::LAYOUT)],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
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
                strip_index_format: None,
                front_face: wgpu::FrontFace::Ccw,
                cull_mode: None,
                polygon_mode: wgpu::PolygonMode::Fill,
                unclipped_depth: false,
                conservative: false,
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("page sampler"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Nearest,
            ..Default::default()
        });

        let index_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("quad index buffer"),
            contents: bytemuck::cast_slice(&QUAD_INDICES),
            usage: wgpu::BufferUsages::INDEX,
        });

        let empty_quad = quad_vertices(-0.8, -0.8, -0.02, 0.8);
        let left_vertex_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("left page vertex buffer"),
            contents: bytemuck::cast_slice(&empty_quad),
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
        });
        let right_vertex_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("right page vertex buffer"),
            contents: bytemuck::cast_slice(&empty_quad),
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
        });

        // Subtle warm-paper placeholder shown briefly while a page rasterizes on the worker thread.
        let placeholder_img = RgbaImage::from_pixel(1, 1, image::Rgba([244, 239, 228, 255]));
        let placeholder_bind_group =
            create_page_bind_group(&device, &queue, &bind_group_layout, &sampler, &placeholder_img, "placeholder");

        Ok(Self {
            surface,
            device,
            queue,
            config,
            pipeline,
            bind_group_layout,
            sampler,
            index_buffer,
            left_vertex_buffer,
            right_vertex_buffer,
            placeholder_bind_group,
            page_textures: HashMap::new(),
        })
    }

    pub fn resize(&mut self, width: u32, height: u32) {
        if width == 0 || height == 0 {
            return;
        }
        self.config.width = width;
        self.config.height = height;
        self.surface.configure(&self.device, &self.config);
    }

    pub fn size(&self) -> (u32, u32) {
        (self.config.width, self.config.height)
    }

    /// Clear cached GPU textures when opening a new document.
    pub fn clear_pages(&mut self) {
        self.page_textures.clear();
    }

    /// Upload a rasterized page RGBA buffer to the GPU, replacing any lower-res version.
    pub fn upload_page(&mut self, page_index: usize, image: &RgbaImage) {
        let (w, h) = image.dimensions();
        if let Some(existing) = self.page_textures.get(&page_index)
            && existing.width == w
            && existing.height == h
        {
            return;
        }
        let label = format!("page_{page_index}");
        let bind_group = create_page_bind_group(
            &self.device,
            &self.queue,
            &self.bind_group_layout,
            &self.sampler,
            image,
            &label,
        );
        self.page_textures.insert(
            page_index,
            PageTexture {
                bind_group,
                width: w,
                height: h,
            },
        );
    }

    /// Compute the ideal pixel size for one page in the current viewport.
    pub fn target_page_pixels(&self, page_aspect: f32) -> (u32, u32) {
        let vw = self.config.width.max(1) as f32;
        let vh = self.config.height.max(1) as f32;
        let margin_w = vw * 0.92;
        let margin_h = vh * 0.90;
        let gutter = 8.0_f32;
        let max_page_w = ((margin_w - gutter) * 0.5).max(64.0);
        let max_page_h = margin_h.max(64.0);

        let (pw, ph) = if max_page_w / max_page_h > page_aspect {
            (max_page_h * page_aspect, max_page_h)
        } else {
            (max_page_w, max_page_w / page_aspect)
        };
        (
            pw.round().clamp(64.0, 4096.0) as u32,
            ph.round().clamp(64.0, 4096.0) as u32,
        )
    }

    pub fn render(
        &mut self,
        left_page: Option<usize>,
        right_page: Option<usize>,
        page_aspect: f32,
    ) -> RenderOutcome {
        let frame_tex = match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(tex)
            | wgpu::CurrentSurfaceTexture::Suboptimal(tex) => tex,
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                return RenderOutcome::Reconfigure;
            }
            wgpu::CurrentSurfaceTexture::Timeout
            | wgpu::CurrentSurfaceTexture::Occluded
            | wgpu::CurrentSurfaceTexture::Validation => {
                return RenderOutcome::Rendered;
            }
        };
        let view = frame_tex
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());

        // Compute NDC rectangles for a centered two-page spread with a subtle center gutter.
        let vw = self.config.width.max(1) as f32;
        let vh = self.config.height.max(1) as f32;
        let (pw, ph) = self.target_page_pixels(page_aspect);
        let half_gutter_ndc = 6.0 / vw;
        let page_w_ndc = (pw as f32 / vw) * 2.0;
        let page_h_ndc = (ph as f32 / vh) * 2.0;
        let y0 = -page_h_ndc * 0.5;
        let y1 = page_h_ndc * 0.5;

        let left_verts = quad_vertices(-half_gutter_ndc - page_w_ndc, y0, -half_gutter_ndc, y1);
        let right_verts = quad_vertices(half_gutter_ndc, y0, half_gutter_ndc + page_w_ndc, y1);
        self.queue
            .write_buffer(&self.left_vertex_buffer, 0, bytemuck::cast_slice(&left_verts));
        self.queue
            .write_buffer(&self.right_vertex_buffer, 0, bytemuck::cast_slice(&right_verts));

        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("flat_page encoder"),
            });

        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("flat_page pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        // Warm dark walnut desk background.
                        load: wgpu::LoadOp::Clear(wgpu::Color {
                            r: 0.045,
                            g: 0.032,
                            b: 0.024,
                            a: 1.0,
                        }),
                        store: wgpu::StoreOp::Store,
                    },
                    depth_slice: None,
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });

            pass.set_pipeline(&self.pipeline);
            pass.set_index_buffer(self.index_buffer.slice(..), wgpu::IndexFormat::Uint16);

            if let Some(page_idx) = left_page {
                let bg = self
                    .page_textures
                    .get(&page_idx)
                    .map(|t| &t.bind_group)
                    .unwrap_or(&self.placeholder_bind_group);
                pass.set_bind_group(0, bg, &[]);
                pass.set_vertex_buffer(0, self.left_vertex_buffer.slice(..));
                pass.draw_indexed(0..6, 0, 0..1);
            }

            if let Some(page_idx) = right_page {
                let bg = self
                    .page_textures
                    .get(&page_idx)
                    .map(|t| &t.bind_group)
                    .unwrap_or(&self.placeholder_bind_group);
                pass.set_bind_group(0, bg, &[]);
                pass.set_vertex_buffer(0, self.right_vertex_buffer.slice(..));
                pass.draw_indexed(0..6, 0, 0..1);
            }
        }

        self.queue.submit(std::iter::once(encoder.finish()));
        self.queue.present(frame_tex);
        RenderOutcome::Rendered
    }
}

fn quad_vertices(x0: f32, y0: f32, x1: f32, y1: f32) -> [Vertex; 4] {
    [
        Vertex {
            position: [x0, y0],
            uv: [0.0, 1.0],
        },
        Vertex {
            position: [x1, y0],
            uv: [1.0, 1.0],
        },
        Vertex {
            position: [x1, y1],
            uv: [1.0, 0.0],
        },
        Vertex {
            position: [x0, y1],
            uv: [0.0, 0.0],
        },
    ]
}

fn create_page_bind_group(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    layout: &wgpu::BindGroupLayout,
    sampler: &wgpu::Sampler,
    image: &RgbaImage,
    label: &str,
) -> wgpu::BindGroup {
    let (width, height) = image.dimensions();
    let size = wgpu::Extent3d {
        width: width.max(1),
        height: height.max(1),
        depth_or_array_layers: 1,
    };
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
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
            texture: &texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        image.as_raw(),
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(4 * size.width),
            rows_per_image: Some(size.height),
        },
        size,
    );

    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some(label),
        layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&view),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::Sampler(sampler),
            },
        ],
    })
}
