use book_core::NormalizedRect;
use bytemuck::{Pod, Zeroable};

/// Vertex for the lightweight GPU search-match highlight pass.
#[repr(C)]
#[derive(Copy, Clone, Debug, Pod, Zeroable)]
pub struct OverlayVertex {
    pub uv: [f32; 2],
    pub color: [f32; 4],
}

impl OverlayVertex {
    pub const LAYOUT: wgpu::VertexBufferLayout<'static> = wgpu::VertexBufferLayout {
        array_stride: std::mem::size_of::<OverlayVertex>() as wgpu::BufferAddress,
        step_mode: wgpu::VertexStepMode::Vertex,
        attributes: &[
            wgpu::VertexAttribute {
                offset: 0,
                shader_location: 0,
                format: wgpu::VertexFormat::Float32x2,
            },
            wgpu::VertexAttribute {
                offset: 8,
                shader_location: 1,
                format: wgpu::VertexFormat::Float32x4,
            },
        ],
    };
}

/// Append a filled highlight rectangle into the multiply-blended search highlight buffer.
pub fn push_rect_quad(verts: &mut Vec<OverlayVertex>, rect: NormalizedRect, color: [f32; 4]) {
    let x0 = rect.x0.min(rect.x1).clamp(0.0, 1.0);
    let x1 = rect.x0.max(rect.x1).clamp(0.0, 1.0);
    let y0 = rect.y0.min(rect.y1).clamp(0.0, 1.0);
    let y1 = rect.y0.max(rect.y1).clamp(0.0, 1.0);
    if x1 - x0 <= 1e-5 || y1 - y0 <= 1e-5 {
        return;
    }
    verts.extend_from_slice(&[
        OverlayVertex {
            uv: [x0, y0],
            color,
        },
        OverlayVertex {
            uv: [x1, y0],
            color,
        },
        OverlayVertex {
            uv: [x1, y1],
            color,
        },
        OverlayVertex {
            uv: [x0, y0],
            color,
        },
        OverlayVertex {
            uv: [x1, y1],
            color,
        },
        OverlayVertex {
            uv: [x0, y1],
            color,
        },
    ]);
}
