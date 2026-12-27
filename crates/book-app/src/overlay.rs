use book_core::{AnnotationKind, AnnotationRecord, NormalizedRect};
use bytemuck::{Pod, Zeroable};

/// Vertex for the GPU 2D vector annotation overlay pass.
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

/// Filter noisy raw cursor points using a minimum aspect-corrected UV distance threshold (`~0.0015`).
pub fn should_append_stroke_point(last: [f32; 2], next: [f32; 2], page_aspect: f32) -> bool {
    let aspect = page_aspect.max(0.2);
    let dx = (next[0] - last[0]) * aspect;
    let dy = next[1] - last[1];
    dx * dx + dy * dy >= 0.0015 * 0.0015
}

/// Smooth a freehand polyline using Chaikin corner-cutting subdivision while keeping endpoints fixed.
pub fn smooth_chaikin(points: &[[f32; 2]], iterations: usize) -> Vec<[f32; 2]> {
    if points.len() < 3 || iterations == 0 {
        return points.to_vec();
    }
    let mut curr = points.to_vec();
    for _ in 0..iterations {
        let mut next = Vec::with_capacity(curr.len() * 2);
        next.push(curr[0]);
        for pair in curr.windows(2) {
            let a = pair[0];
            let b = pair[1];
            next.push([0.75 * a[0] + 0.25 * b[0], 0.75 * a[1] + 0.25 * b[1]]);
            next.push([0.25 * a[0] + 0.75 * b[0], 0.25 * a[1] + 0.75 * b[1]]);
        }
        if let Some(&last) = curr.last() {
            next.push(last);
        }
        curr = next;
    }
    curr
}

/// Append a filled highlight rectangle (in linear RGB multiplier space or alpha-blended).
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

/// Append a soft outline border around a rectangle (used for hover previews and eraser target).
pub fn push_rect_outline(
    verts: &mut Vec<OverlayVertex>,
    rect: NormalizedRect,
    thickness: f32,
    page_aspect: f32,
    color: [f32; 4],
) {
    let tx = thickness / page_aspect.max(0.2);
    let ty = thickness;
    push_rect_quad(
        verts,
        NormalizedRect {
            x0: rect.x0,
            y0: rect.y0 - ty,
            x1: rect.x1,
            y1: rect.y0,
        },
        color,
    );
    push_rect_quad(
        verts,
        NormalizedRect {
            x0: rect.x0,
            y0: rect.y1,
            x1: rect.x1,
            y1: rect.y1 + ty,
        },
        color,
    );
    push_rect_quad(
        verts,
        NormalizedRect {
            x0: rect.x0 - tx,
            y0: rect.y0 - ty,
            x1: rect.x0,
            y1: rect.y1 + ty,
        },
        color,
    );
    push_rect_quad(
        verts,
        NormalizedRect {
            x0: rect.x1,
            y0: rect.y0 - ty,
            x1: rect.x1 + tx,
            y1: rect.y1 + ty,
        },
        color,
    );
}

/// Tessellate a smoothed, aspect-corrected pen stroke ribbon with round caps and round joins.
pub fn push_stroke_ribbon(
    verts: &mut Vec<OverlayVertex>,
    raw_points: &[[f32; 2]],
    color: [f32; 4],
    width: f32,
    page_aspect: f32,
) {
    if raw_points.is_empty() {
        return;
    }
    let aspect = page_aspect.max(0.2);
    let half_w = (width * 0.5).max(0.0008);
    let smoothed = smooth_chaikin(raw_points, 2);

    if smoothed.len() == 1 {
        push_disc(verts, smoothed[0], half_w, aspect, 12, color);
        return;
    }

    // Draw quads per segment + round discs at joins/caps for silky-smooth curves.
    for pair in smoothed.windows(2) {
        let a = [pair[0][0] * aspect, pair[0][1]];
        let b = [pair[1][0] * aspect, pair[1][1]];
        let dx = b[0] - a[0];
        let dy = b[1] - a[1];
        let len = (dx * dx + dy * dy).sqrt();
        if len < 1e-6 {
            continue;
        }
        let nx = (-dy / len) * half_w;
        let ny = (dx / len) * half_w;

        let p0 = [(a[0] + nx) / aspect, a[1] + ny];
        let p1 = [(a[0] - nx) / aspect, a[1] - ny];
        let p2 = [(b[0] + nx) / aspect, b[1] + ny];
        let p3 = [(b[0] - nx) / aspect, b[1] - ny];

        verts.extend_from_slice(&[
            OverlayVertex { uv: p0, color },
            OverlayVertex { uv: p1, color },
            OverlayVertex { uv: p2, color },
            OverlayVertex { uv: p2, color },
            OverlayVertex { uv: p1, color },
            OverlayVertex { uv: p3, color },
        ]);
    }

    for &pt in &smoothed {
        push_disc(verts, pt, half_w, aspect, 8, color);
    }
}

/// Append a crisp ring outline in aspect-corrected UV space (used as the Eraser cursor).
pub fn push_cursor_ring(
    verts: &mut Vec<OverlayVertex>,
    center: [f32; 2],
    radius: f32,
    thickness: f32,
    page_aspect: f32,
    color: [f32; 4],
) {
    let aspect = page_aspect.max(0.2);
    let segs = 24usize;
    let r_in = (radius - thickness * 0.5).max(0.001);
    let r_out = radius + thickness * 0.5;
    for i in 0..segs {
        let a0 = (i as f32 / segs as f32) * std::f32::consts::TAU;
        let a1 = ((i + 1) as f32 / segs as f32) * std::f32::consts::TAU;
        let (s0, c0) = a0.sin_cos();
        let (s1, c1) = a1.sin_cos();
        let i0 = [center[0] + c0 * r_in / aspect, center[1] + s0 * r_in];
        let o0 = [center[0] + c0 * r_out / aspect, center[1] + s0 * r_out];
        let i1 = [center[0] + c1 * r_in / aspect, center[1] + s1 * r_in];
        let o1 = [center[0] + c1 * r_out / aspect, center[1] + s1 * r_out];
        verts.extend_from_slice(&[
            OverlayVertex { uv: i0, color },
            OverlayVertex { uv: o0, color },
            OverlayVertex { uv: i1, color },
            OverlayVertex { uv: i1, color },
            OverlayVertex { uv: o0, color },
            OverlayVertex { uv: o1, color },
        ]);
    }
}

fn push_disc(
    verts: &mut Vec<OverlayVertex>,
    center: [f32; 2],
    radius: f32,
    aspect: f32,
    segs: usize,
    color: [f32; 4],
) {
    for i in 0..segs {
        let a0 = (i as f32 / segs as f32) * std::f32::consts::TAU;
        let a1 = ((i + 1) as f32 / segs as f32) * std::f32::consts::TAU;
        let p0 = [
            center[0] + a0.cos() * radius / aspect,
            center[1] + a0.sin() * radius,
        ];
        let p1 = [
            center[0] + a1.cos() * radius / aspect,
            center[1] + a1.sin() * radius,
        ];
        verts.extend_from_slice(&[
            OverlayVertex { uv: center, color },
            OverlayVertex { uv: p0, color },
            OverlayVertex { uv: p1, color },
        ]);
    }
}

/// Convert an sRGB byte color `[r, g, b, a]` to linear float `[r, g, b, a]`.
#[inline]
pub fn rgba_u8_to_linear(c: [u8; 4]) -> [f32; 4] {
    let conv = |v: u8| (v as f32 / 255.0).powf(2.2);
    [conv(c[0]), conv(c[1]), conv(c[2]), c[3] as f32 / 255.0]
}

/// Hit-test the eraser cursor `(u, v)` against annotations on a single page in aspect-corrected UV space.
/// Returns the matching annotation `id` (searching topmost/newest first).
pub fn hit_test_eraser(
    annotations: &[AnnotationRecord],
    page_index: usize,
    u: f32,
    v: f32,
    eraser_radius: f32,
    page_aspect: f32,
) -> Option<i64> {
    let aspect = page_aspect.max(0.2);
    let pu = u * aspect;
    let pv = v;

    for ann in annotations.iter().rev() {
        if ann.page_index != page_index {
            continue;
        }
        match &ann.kind {
            AnnotationKind::Stroke { points, width, .. } => {
                let threshold = eraser_radius + *width * 0.5;
                if points.len() == 1 {
                    let dx = points[0][0] * aspect - pu;
                    let dy = points[0][1] - pv;
                    if dx * dx + dy * dy <= threshold * threshold {
                        return Some(ann.id);
                    }
                } else {
                    for pair in points.windows(2) {
                        let a = [pair[0][0] * aspect, pair[0][1]];
                        let b = [pair[1][0] * aspect, pair[1][1]];
                        if point_to_segment_dist(pu, pv, a, b) <= threshold {
                            return Some(ann.id);
                        }
                    }
                }
            }
            AnnotationKind::Highlight { .. } => {
                let pad = eraser_radius * 0.45;
                for r in ann.kind.highlight_rects() {
                    if u >= r.x0 - pad / aspect
                        && u <= r.x1 + pad / aspect
                        && v >= r.y0 - pad
                        && v <= r.y1 + pad
                    {
                        return Some(ann.id);
                    }
                }
            }
        }
    }
    None
}

fn point_to_segment_dist(px: f32, py: f32, a: [f32; 2], b: [f32; 2]) -> f32 {
    let dx = b[0] - a[0];
    let dy = b[1] - a[1];
    let len_sq = dx * dx + dy * dy;
    if len_sq < 1e-8 {
        let ex = px - a[0];
        let ey = py - a[1];
        return (ex * ex + ey * ey).sqrt();
    }
    let t = (((px - a[0]) * dx + (py - a[1]) * dy) / len_sq).clamp(0.0, 1.0);
    let cx = a[0] + t * dx;
    let cy = a[1] + t * dy;
    let ex = px - cx;
    let ey = py - cy;
    (ex * ex + ey * ey).sqrt()
}

/// CPU-prepared vector overlay geometry for a single visible page (`highlight` + `ink` layers).
#[derive(Default, Clone)]
pub struct PageOverlayBatch {
    pub highlight_verts: Vec<OverlayVertex>,
    pub ink_verts: Vec<OverlayVertex>,
}

impl PageOverlayBatch {
    pub fn is_empty(&self) -> bool {
        self.highlight_verts.is_empty() && self.ink_verts.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chaikin_preserves_endpoints_and_smooths() {
        let raw = vec![[0.1, 0.1], [0.2, 0.5], [0.6, 0.5]];
        let s = smooth_chaikin(&raw, 2);
        assert!(s.len() > raw.len());
        assert_eq!(s.first(), raw.first());
        assert_eq!(s.last(), raw.last());
    }

    #[test]
    fn eraser_hits_stroke_and_highlight() {
        let anns = vec![
            AnnotationRecord {
                id: 10,
                sha256: "s".to_string(),
                page_index: 1,
                kind: AnnotationKind::Highlight {
                    rect: NormalizedRect {
                        x0: 0.2,
                        y0: 0.2,
                        x1: 0.5,
                        y1: 0.26,
                    },
                    extra_rects: Vec::new(),
                    color: [255, 224, 96, 150],
                    text: "test".to_string(),
                },
                created_at: String::new(),
            },
            AnnotationRecord {
                id: 20,
                sha256: "s".to_string(),
                page_index: 1,
                kind: AnnotationKind::Stroke {
                    points: vec![[0.1, 0.7], [0.6, 0.7]],
                    color: [255, 100, 100, 255],
                    width: 0.006,
                },
                created_at: String::new(),
            },
        ];

        assert_eq!(hit_test_eraser(&anns, 1, 0.35, 0.705, 0.02, 0.77), Some(20));
        assert_eq!(hit_test_eraser(&anns, 1, 0.30, 0.23, 0.02, 0.77), Some(10));
        assert_eq!(hit_test_eraser(&anns, 1, 0.90, 0.90, 0.02, 0.77), None);
    }
}
